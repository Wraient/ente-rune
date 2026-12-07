//! Safe FFmpeg wrapper over `ffmpeg-next` 9.1.0 custom AVIO (`StreamIo`).

use crate::types::{AUDIO_OUTPUT_CHANNELS as CH, AUDIO_OUTPUT_SAMPLE_RATE as HZ, *};
use crate::worker::StepData;
use ff::format::context::StreamIo;
use ff::software::{resampling, scaling};
use ff::{ChannelLayout, Packet, Rational, Rescale, codec, decoder, format, frame, media, packet, rescale, threading};
use ffmpeg_next as ff;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

static FFMPEG_INIT: OnceLock<Result<(), String>> = OnceLock::new();
const PCM: format::Sample = format::Sample::I16(format::sample::Type::Packed);
const FORMAT_WHITELIST: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpegts,flv,ogg,asf,mpeg,h264,hevc";
type SwsSlot = Option<(scaling::Context, frame::Video)>;
type SwrSlot = Option<resampling::Context>;

/// Frame interval for untimed frames; 40 ms (25 fps) when the stream reports no usable rate.
pub(crate) fn frame_interval(fps: Option<f64>) -> Duration {
    let interval = fps.and_then(|f| Duration::try_from_secs_f64(1.0 / f).ok());
    interval.filter(|d| !d.is_zero()).unwrap_or(Duration::from_millis(40))
}
/// Re-kinds every source error but `Interrupted` (which `StreamIo` retries) to `EIO`, so it surfaces as `Io`:
/// `StreamIo` maps `UnexpectedEof` to `AVERROR_EOF` (a truncated stream would end as `Ended`, unlike Electron's
/// failed-load error, `web/packages/gallery/components/viewer/photoswipe-core.ts:1336-1349`) and passes raw errnos
/// such as `EACCES` through as if FFmpeg raised them. It also turns a source panic into an I/O error: unwinding out of
/// the AVIO callback aborts the process.
struct NonEofSource(Box<dyn MediaSource>);
impl Read for NonEofSource {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        no_panic(|| self.0.read(b), || io::Error::other("media source panicked")).map_err(|e| match e.kind() {
            ErrorKind::Interrupted => e,
            _ => io::Error::other(e),
        })
    }
}
impl Seek for NonEofSource {
    fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
        no_panic(|| self.0.seek(p), || io::Error::other("media source panicked")).map_err(io::Error::other)
    }
}

pub(crate) struct Backend {
    input: format::context::Input,
    v: (usize, Rational, decoder::Video, Duration, Duration),
    a: Option<(usize, Rational, decoder::Audio, Duration, Duration)>,
    sws: SwsSlot,
    swr: SwrSlot,
    eof_sent: bool,
}

impl Backend {
    pub(crate) fn open(source: Box<dyn MediaSource>, stop: Arc<AtomicBool>) -> Result<(Self, MediaInfo), VideoError> {
        if let Err(r) = FFMPEG_INIT.get_or_init(|| ff::init().map_err(|e| e.to_string())) {
            return Err(VideoError::corrupt(format!("ffmpeg init failed: {r}")));
        }
        let io = StreamIo::from_read_seek(NonEofSource(source)).map_err(|e| map_err(e, true))?;
        let mut opts = ff::Dictionary::new();
        opts.set("protocol_whitelist", "none");
        opts.set("format_whitelist", FORMAT_WHITELIST);
        let input =
            format::input_from_stream_with_interrupt(io, None, Some(opts), move || stop.load(Ordering::Acquire))
                .map_err(|e| map_err(e, true))?;
        let best_v = input.streams().best(media::Type::Video);
        let vs = best_v.ok_or(VideoError::NoVideoStream)?;
        let (v_idx, v_tb, v_codec, v_opened) = open_codec(&vs, true)?;
        let v_dec = v_opened.video().map_err(|e| map_err(e, true))?;
        let (width, height) = (v_dec.width(), v_dec.height());
        check_dims(width, height)?;
        let fps = [vs.avg_frame_rate(), vs.rate()]
            .into_iter()
            .find(|r| r.numerator() > 0 && r.denominator() > 0)
            .map(|r| f64::from(r.numerator()) / f64::from(r.denominator()));
        let video = VideoStreamInfo {
            width,
            height,
            rotation_deg: extract_rotation(&vs),
            fps,
            codec_name: v_codec,
        };
        let (a, audio) = if let Some(s) = input.streams().best(media::Type::Audio) {
            let (idx, tb, codec_name, opened) = open_codec(&s, false)?;
            let dec = opened.audio().map_err(|e| map_err(e, true))?;
            let info = AudioStreamInfo {
                sample_rate: dec.rate(),
                channels: dec.channels(),
                codec_name,
            };
            (Some((idx, tb, dec, Duration::ZERO, Duration::ZERO)), Some(info))
        } else {
            (None, None)
        };
        let vd = ts_to_dur(Some(vs.duration()), v_tb).filter(|d| !d.is_zero());
        let us = input.duration();
        let duration = (us > 0).then(|| Duration::from_micros(us as u64)).or(vd);
        let me = Self {
            input,
            v: (v_idx, v_tb, v_dec, Duration::ZERO, frame_interval(fps)),
            a,
            sws: None,
            swr: None,
            eof_sent: false,
        };
        Ok((me, MediaInfo { duration, video, audio }))
    }

    pub(crate) fn step_decode(&mut self, draining: bool, abort: &dyn Fn() -> bool) -> Result<StepData, VideoError> {
        if draining && !self.eof_sent {
            self.eof_sent = true;
            for dec in [&mut *self.v.2].into_iter().chain(self.a.as_mut().map(|a| &mut *a.2)) {
                match dec.send_eof() {
                    Ok(()) | Err(ff::Error::Eof) => {}
                    Err(e) => return Err(map_err(e, false)),
                }
            }
        }
        loop {
            if abort() {
                return Ok(StepData::Interrupted);
            }
            let mut dec = frame::Video::empty();
            if recv_one(&mut self.v.2, &mut dec)? {
                // Untimed frames (raw Annex B H.264 with B-frames) advance by one frame interval.
                let pts = ts_to_dur(dec.timestamp(), self.v.1).unwrap_or(self.v.3);
                self.v.3 = pts + self.v.4;
                let vf = convert_video(&mut self.sws, &dec, pts)?;
                return Ok(StepData::More(Some(vf), None));
            }
            if let Some(a) = self.a.as_mut() {
                let mut dec = frame::Audio::empty();
                while recv_one(&mut a.2, &mut dec)? {
                    // Time PCM by emitted samples (swresample holds some back); anchor on frame 1 and >50 ms jumps.
                    let at = ts_to_dur(dec.timestamp(), a.1).unwrap_or(a.3);
                    if a.4.is_zero() || at.abs_diff(a.3) > Duration::from_millis(50) {
                        a.4 = at;
                    }
                    a.3 = at + Duration::from_secs(dec.samples() as u64) / dec.rate().max(1);
                    if let Some(c) = convert_audio(&mut self.swr, &mut dec, a.4)? {
                        a.4 += pcm_dur(c.samples.len() / usize::from(CH));
                        return Ok(StepData::More(None, Some(c)));
                    }
                }
            }
            if draining {
                let Some((a, swr)) = self.a.as_mut().zip(self.swr.as_mut()) else {
                    return Ok(StepData::Eof);
                };
                let mut out = frame::Audio::new(PCM, 0, ChannelLayout::STEREO);
                let delay = swr.flush(&mut out).map_err(|e| map_err(e, false))?;
                let chunk = (out.samples() > 0).then(|| mk_chunk(a.4, &out));
                a.4 += pcm_dur(out.samples());
                if delay.is_none() || chunk.is_none() {
                    self.swr = None;
                }
                return Ok(chunk.map_or(StepData::Eof, |ac| StepData::More(None, Some(ac))));
            }
            let mut pkt = Packet::empty();
            match pkt.read(&mut self.input) {
                Ok(()) => {}
                Err(ff::Error::Eof) => return Ok(StepData::Eof),
                Err(ff::Error::Exit) => return Ok(StepData::Interrupted),
                Err(e) => return Err(map_err(e, false)),
            }
            let si = pkt.stream();
            if si == self.v.0 {
                self.v.2.send_packet(&pkt).map_err(|e| map_err(e, false))?;
            } else if let Some(a) = self.a.as_mut().filter(|a| a.0 == si) {
                a.2.send_packet(&pkt).map_err(|e| map_err(e, false))?;
            }
        }
    }
}

fn check_dims(w: u32, h: u32) -> Result<(usize, usize, usize), VideoError> {
    let (wu, hu, uv_w) = (w as usize, h as usize, (w as usize).div_ceil(2).saturating_mul(2));
    let uv = uv_w.checked_mul(hu.div_ceil(2));
    match wu.checked_mul(hu).and_then(|y| y.checked_add(uv?)) {
        Some(n) if w > 0 && h > 0 && n <= MAX_FRAME_BYTES => Ok((wu, hu, uv_w)),
        _ => Err(VideoError::corrupt("invalid or oversized frame dimensions")),
    }
}

fn convert_video(sws_slot: &mut SwsSlot, dec: &frame::Video, pts: Duration) -> Result<VideoFrame, VideoError> {
    let (w, h, fmt) = (dec.width(), dec.height(), dec.format());
    let (wu, hu, uv_w) = check_dims(w, h)?;
    let (sws, out) = match sws_slot.as_mut() {
        Some(p) if (p.0.input().format, p.0.input().width, p.0.input().height) == (fmt, w, h) => p,
        _ => sws_slot.insert((
            scaling::Context::get(fmt, w, h, format::Pixel::NV12, w, h, scaling::Flags::BILINEAR)
                .map_err(|e| map_err(e, false))?,
            frame::Video::empty(),
        )),
    };
    sws.run(dec, out).map_err(|e| map_err(e, false))?;
    let copy = |idx: usize, rb: usize, rows: usize| -> Result<Vec<u8>, VideoError> {
        if idx >= out.planes() {
            return Err(VideoError::corrupt("missing NV12 plane"));
        }
        let (stride, src, mut dst) = (out.stride(idx), out.data(idx), Vec::with_capacity(rb * rows));
        let err = || VideoError::corrupt("truncated plane");
        for r in 0..rows {
            dst.extend_from_slice(src.get(r * stride..r * stride + rb).ok_or_else(err)?);
        }
        Ok(dst)
    };
    let planes = [copy(0, wu, hu)?, copy(1, uv_w, hu.div_ceil(2))?];
    Ok(VideoFrame {
        pts,
        width: w,
        height: h,
        planes,
        strides: [wu, uv_w],
    })
}

fn convert_audio(slot: &mut SwrSlot, dec: &mut frame::Audio, pts: Duration) -> Result<Option<AudioChunk>, VideoError> {
    if dec.samples() == 0 {
        return Ok(None);
    }
    if dec.channel_layout().is_empty() {
        dec.set_channel_layout(ChannelLayout::default(i32::from(dec.channels().max(1))));
    }
    let (in_fmt, in_rate, in_layout) = (dec.format(), dec.rate().max(1), dec.channel_layout());
    let cap = ((dec.samples() as u64 * u64::from(HZ)) / u64::from(in_rate) + 64) as usize;
    if cap.saturating_mul(usize::from(CH)).saturating_mul(2) > MAX_AUDIO_BYTES {
        return Err(VideoError::corrupt("oversized audio frame"));
    }
    let swr = match slot.as_mut() {
        Some(c) if (c.input().format, c.input().channel_layout, c.input().rate) == (in_fmt, in_layout, in_rate) => c,
        _ => slot.insert(
            resampling::Context::get(in_fmt, in_layout, in_rate, PCM, ChannelLayout::STEREO, HZ)
                .map_err(|e| map_err(e, false))?,
        ),
    };
    let mut out = frame::Audio::new(PCM, cap, ChannelLayout::STEREO);
    swr.run(dec, &mut out).map_err(|e| map_err(e, false))?;
    Ok((out.samples() > 0).then(|| mk_chunk(pts, &out)))
}

fn pcm_dur(samples: usize) -> Duration {
    Duration::from_nanos((samples as u64).saturating_mul(1_000_000_000) / u64::from(HZ))
}
fn mk_chunk(pts: Duration, out: &frame::Audio) -> AudioChunk {
    AudioChunk {
        pts,
        sample_rate: HZ,
        channels: CH,
        samples: out.plane::<i16>(0).to_vec(),
    }
}
fn recv_one(dec: &mut decoder::Opened, out: &mut ff::Frame) -> Result<bool, VideoError> {
    match dec.receive_frame(out) {
        Ok(()) => Ok(true),
        Err(ff::Error::Eof | ff::Error::Other { errno: ff::ffi::EAGAIN }) => Ok(false),
        Err(e) => Err(map_err(e, false)),
    }
}
fn open_codec(s: &ff::Stream<'_>, th: bool) -> Result<(usize, Rational, String, decoder::Opened), VideoError> {
    let params = s.parameters();
    let codec = decoder::find(params.id()).ok_or_else(|| VideoError::UnsupportedCodec {
        codec: format!("{:?}", params.id()),
    })?;
    let mut ctx = codec::Context::from_parameters(params).map_err(|e| map_err(e, true))?;
    if th {
        ctx.set_threading(threading::Config::kind(threading::Type::Frame)); // A literal misses FFmpeg 5's `safe`.
    }
    let opened = ctx.decoder().open_as(codec).map_err(|e| map_err(e, true))?;
    Ok((s.index(), s.time_base(), codec.name().to_owned(), opened))
}
fn ts_to_dur(ts: Option<i64>, tb: Rational) -> Option<Duration> {
    ts.filter(|_| tb.numerator() > 0 && tb.denominator() > 0)
        .map(|t| t.rescale(tb, rescale::TIME_BASE))
        .filter(|&us| us >= 0)
        .map(|us| Duration::from_micros(us as u64))
}
fn extract_rotation(stream: &ff::Stream<'_>) -> i16 {
    if let Some(d) = stream
        .side_data()
        .find(|s| s.kind() == packet::side_data::Type::DisplayMatrix && s.data().len() >= 36)
        .map(|s| s.data())
    {
        let fp = |i: usize| f64::from(i32::from_ne_bytes(d[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4]))) / 65_536.0;
        let ((a, b), (sx, sy)) = ((fp(0), fp(1)), (fp(0).hypot(fp(3)), fp(1).hypot(fp(4))));
        if sx != 0.0 && sy != 0.0 {
            return (b / sy).atan2(a / sx).to_degrees().round().rem_euclid(360.0) as i16;
        }
    }
    let rot = |s: &str| s.trim().parse::<i32>().ok().map(|d| d.rem_euclid(360) as i16);
    stream.metadata().get("rotate").and_then(rot).unwrap_or(0)
}
fn map_err(err: ff::Error, probing: bool) -> VideoError {
    use ff::Error as E;
    match err {
        E::Exit => VideoError::Stopped,
        E::DecoderNotFound | E::DemuxerNotFound => VideoError::UnsupportedCodec { codec: err.to_string() },
        E::Eof if probing => VideoError::corrupt("unexpected EOF while probing"),
        E::Other { errno } if errno == ff::ffi::EIO => VideoError::Io {
            reason: err.to_string(),
        },
        other => VideoError::corrupt(other.to_string()),
    }
}
