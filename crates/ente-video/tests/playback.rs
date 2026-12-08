//! End-to-end integration tests for `ente-video`.
//!
//! When the `ffmpeg` CLI is present on `PATH`, tests generate tiny ephemeral fixtures in a temp
//! directory (H.264/AAC MP4 with `moov` at the end, 10-bit HEVC MOV, VP9/Opus WebM, rotated MP4,
//! unknown-codec AVI, truncated and garbage files). When `ffmpeg` is absent, FFmpeg-CLI-dependent
//! tests print a clean skip message instead of failing.

#![forbid(unsafe_code)]

use ente_video::{AUDIO_OUTPUT_CHANNELS, AUDIO_OUTPUT_SAMPLE_RATE, DecoderState, VideoEngine, VideoError};
use std::io::Cursor;
use std::time::Duration;

mod common;
use common::{TEST_LIMIT, ffmpeg_supports, has_ffmpeg_cli, run_ffmpeg, run_with_timeout};

/// FFmpeg's `AVERROR_INVALIDDATA` text: no demuxer accepted the input. Unnamed custom-IO input never
/// probes as HLS, and `format_whitelist` excludes playlists as a second guard. Matched by substring so
/// a reworded FFmpeg message still distinguishes a probe rejection from a connection error.
const PROBE_REJECTED: &str = "Invalid data found";

fn is_probe_rejection(err: &VideoError) -> bool {
    matches!(err, VideoError::Corrupt { reason } if reason.contains(PROBE_REJECTED))
}

#[cfg(target_os = "linux")]
#[test]
fn h264_aac_mp4_moov_at_end_opens_and_drains_every_frame() {
    run_with_timeout(
        "h264_aac_mp4_moov_at_end_opens_and_drains_every_frame",
        TEST_LIMIT,
        || {
            if !has_ffmpeg_cli() {
                eprintln!("skipping h264_aac_mp4_moov_at_end_opens_and_drains_every_frame: ffmpeg absent");
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("h264_aac.mp4");
            // Default MP4 muxer places `moov` at the end (no faststart), exercising random-access seek.
            // 1.5s @ 20 fps = 30 frames (> H.264 frame-thread buffer so draining is strictly exercised).
            let bytes = run_ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=1.5:size=64x48:rate=20",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1.5",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:a",
                    "aac",
                ],
                &path,
            );

            let opened = VideoEngine::open(Box::new(Cursor::new(bytes))).expect("open H.264/AAC MP4");
            assert_eq!(opened.info.video.width, 64);
            assert_eq!(opened.info.video.height, 48);
            assert_eq!(opened.info.video.rotation_deg, 0);
            assert_eq!(opened.info.video.codec_name, "h264");
            let fps = opened.info.video.fps.expect("fps");
            assert!((fps - 20.0).abs() < 0.5, "unexpected fps {fps}");
            let dur = opened.info.duration.expect("duration");
            assert!(
                dur >= Duration::from_millis(1400) && dur <= Duration::from_millis(1650),
                "unexpected duration {dur:?}"
            );
            let audio = opened.info.audio.as_ref().expect("audio stream");
            assert_eq!(audio.codec_name, "aac");
            assert!(audio.sample_rate > 0);
            assert!(audio.channels >= 1);

            // Starts parked in Paused until play() is called.
            assert_eq!(opened.control.state(), DecoderState::Paused);
            assert!(opened.video.try_pop().is_none());

            opened.control.play();
            let v_reader = opened.video;
            let a_reader = opened.audio;

            let (a_tx, a_rx) = std::sync::mpsc::channel();
            let audio_thread = std::thread::Builder::new()
                .name("test-audio-drain".into())
                .spawn(move || {
                    let mut out = Vec::new();
                    while let Some(chunk) = a_reader.pop() {
                        out.push(chunk);
                    }
                    let _ = a_tx.send(out);
                })
                .unwrap();

            let video_frames = run_with_timeout("test-video-drain", Duration::from_secs(20), move || {
                let mut out = Vec::new();
                while let Some(frame) = v_reader.pop() {
                    assert_eq!(frame.width, 64);
                    assert_eq!(frame.height, 48);
                    assert_eq!(frame.strides, [64, 64]);
                    assert_eq!(frame.planes[0].len(), 64 * 48);
                    assert_eq!(frame.planes[1].len(), 64 * 24);
                    out.push(frame);
                }
                out
            });
            let audio_chunks = a_rx
                .recv_timeout(Duration::from_secs(20))
                .expect("test-audio-drain timed out");
            audio_thread.join().unwrap();

            assert_eq!(
                video_frames.len(),
                30,
                "must drain all 30 frames without dropping tail frames (state={:?})",
                opened.control.state()
            );
            // The whole 1.5 s tone arrives, not just its first chunks (one AAC frame of slack).
            let pcm_frames: usize = audio_chunks.iter().map(|c| c.samples.len() / 2).sum();
            assert!(
                pcm_frames >= 48_000 * 148 / 100,
                "only {pcm_frames} PCM frames of 1.5 s"
            );
            for chunk in &audio_chunks {
                assert_eq!(chunk.sample_rate, AUDIO_OUTPUT_SAMPLE_RATE);
                assert_eq!(chunk.channels, AUDIO_OUTPUT_CHANNELS);
                assert_eq!(chunk.samples.len() % 2, 0);
            }
            // The 44.1 kHz tone is continuous, so each chunk starts exactly where the previous one's PCM ends,
            // even though swresample holds samples back across AAC frames.
            assert!(
                audio.sample_rate != AUDIO_OUTPUT_SAMPLE_RATE,
                "the fixture must exercise resampling"
            );
            for pair in audio_chunks.windows(2) {
                let frames = (pair[0].samples.len() / 2) as u64;
                let end = pair[0].pts + Duration::from_nanos(frames * 1_000_000_000 / 48_000);
                assert_eq!(pair[1].pts, end, "a timestamp gap or overlap in continuous PCM");
            }
            assert_eq!(opened.control.state(), DecoderState::Ended);
            opened.control.stop();
            assert_eq!(opened.control.state(), DecoderState::Stopped);
        },
    );
}

#[cfg(target_os = "linux")]
#[test]
fn hevc_10bit_mov_and_vp9_opus_webm_open_and_decode() {
    run_with_timeout("hevc_10bit_mov_and_vp9_opus_webm_open_and_decode", TEST_LIMIT, || {
        if !has_ffmpeg_cli() {
            eprintln!("skipping hevc_10bit_mov_and_vp9_opus_webm_open_and_decode: ffmpeg absent");
            return;
        }
        let dir = tempfile::tempdir().unwrap();

        // 10-bit HEVC MOV -> converted to 8-bit NV12 via swscale.
        let mov_path = dir.path().join("hevc10.mov");
        let mov_bytes = run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=0.6:size=64x48:rate=10",
                "-c:v",
                "libx265",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p10le",
            ],
            &mov_path,
        );
        let opened_mov = VideoEngine::open(Box::new(Cursor::new(mov_bytes))).expect("open HEVC MOV");
        assert_eq!(opened_mov.info.video.codec_name, "hevc");
        opened_mov.control.play();
        let mov_video = opened_mov.video;
        let mov_count = run_with_timeout("test-hevc-drain", Duration::from_secs(20), move || {
            let mut count = 0usize;
            while let Some(frame) = mov_video.pop() {
                assert_eq!(frame.planes[0].len(), 64 * 48);
                assert_eq!(frame.planes[1].len(), 64 * 24);
                count += 1;
            }
            count
        });
        assert_eq!(mov_count, 6);
        opened_mov.control.stop();

        // VP9 + Opus WebM.
        let webm_path = dir.path().join("vp9_opus.webm");
        let webm_bytes = run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=0.5:size=64x48:rate=10",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=0.5",
                "-c:v",
                "libvpx-vp9",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8",
                "-c:a",
                "libopus",
            ],
            &webm_path,
        );
        let opened_webm = VideoEngine::open(Box::new(Cursor::new(webm_bytes))).expect("open VP9/Opus WebM");
        assert_eq!(opened_webm.info.video.codec_name, "vp9");
        let audio_info = opened_webm.info.audio.as_ref().expect("opus audio");
        assert_eq!(audio_info.codec_name, "opus");
        opened_webm.control.play();
        let a_reader = opened_webm.audio;
        let (a_tx, a_rx) = std::sync::mpsc::channel();
        let a_thread = std::thread::Builder::new()
            .name("test-webm-audio".into())
            .spawn(move || {
                let mut n = 0usize;
                while let Some(chunk) = a_reader.pop() {
                    assert_eq!(chunk.sample_rate, AUDIO_OUTPUT_SAMPLE_RATE);
                    assert_eq!(chunk.channels, AUDIO_OUTPUT_CHANNELS);
                    n += chunk.samples.len();
                }
                let _ = a_tx.send(n);
            })
            .unwrap();
        let v_reader = opened_webm.video;
        let webm_frames = run_with_timeout("test-webm-video", Duration::from_secs(20), move || {
            let mut count = 0usize;
            while v_reader.pop().is_some() {
                count += 1;
            }
            count
        });
        assert_eq!(webm_frames, 5, "state={:?}", opened_webm.control.state());
        assert!(
            a_rx.recv_timeout(Duration::from_secs(20))
                .expect("webm audio timed out")
                >= 2 * 48_000 * 48 / 100,
            "the whole 0.5 s Opus tone must arrive"
        );
        a_thread.join().unwrap();
        assert_eq!(opened_webm.control.state(), DecoderState::Ended);
        opened_webm.control.stop();
    });
}

#[cfg(target_os = "linux")]
#[test]
fn display_matrix_rotation_is_reported() {
    run_with_timeout("display_matrix_rotation_is_reported", TEST_LIMIT, || {
        if ffmpeg_supports("display_rotation") != Some(true) {
            eprintln!(
                "skipping display_matrix_rotation_is_reported: needs an ffmpeg CLI with -display_rotation (6.0+)"
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let base_path = dir.path().join("base.mp4");
        let _ = run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=0.2:size=64x48:rate=10",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
            ],
            &base_path,
        );

        // `-display_rotation 270` sets CCW 270° in display matrix -> 90° clockwise upright rotation.
        let rot90_path = dir.path().join("rot90.mp4");
        let rot90_bytes = run_ffmpeg(
            &[
                "-noautorotate",
                "-display_rotation",
                "270",
                "-i",
                base_path.to_str().unwrap(),
                "-c",
                "copy",
            ],
            &rot90_path,
        );
        let opened90 = VideoEngine::open(Box::new(Cursor::new(rot90_bytes))).unwrap();
        assert_eq!(opened90.info.video.rotation_deg, 90);
        opened90.control.stop();

        // `-display_rotation 90` sets CCW 90° -> 270° clockwise upright rotation.
        let rot270_path = dir.path().join("rot270.mp4");
        let rot270_bytes = run_ffmpeg(
            &[
                "-noautorotate",
                "-display_rotation",
                "90",
                "-i",
                base_path.to_str().unwrap(),
                "-c",
                "copy",
            ],
            &rot270_path,
        );
        let opened270 = VideoEngine::open(Box::new(Cursor::new(rot270_bytes))).unwrap();
        assert_eq!(opened270.info.video.rotation_deg, 270);
        opened270.control.stop();
    });
}

#[cfg(target_os = "linux")]
#[test]
fn corrupt_truncated_garbage_and_missing_codec_return_typed_errors() {
    run_with_timeout(
        "corrupt_truncated_garbage_and_missing_codec_return_typed_errors",
        TEST_LIMIT,
        || {
            // Garbage bytes -> Corrupt.
            let garbage = vec![0xA5u8; 4096];
            let err = VideoEngine::open(Box::new(Cursor::new(garbage))).unwrap_err();
            assert!(
                matches!(err, VideoError::Corrupt { .. }),
                "expected Corrupt on garbage, got {err:?}"
            );

            // An HLS playlist must fail at probe without contacting its segment URL.
            // A refused or attempted connection would report a different reason, and the listener sees it.
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let hls = format!(
                "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXTINF:1.0,\nhttp://127.0.0.1:{port}/seg.ts\n#EXT-X-ENDLIST\n"
            );
            let err = VideoEngine::open(Box::new(Cursor::new(hls.into_bytes()))).unwrap_err();
            assert!(is_probe_rejection(&err), "HLS playlist must fail at probe, got {err:?}");
            assert!(
                matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
                "the engine connected to the playlist's segment URL"
            );
            // Control: a real connection is observable, so the check above can fail.
            let _probe = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while listener.accept().is_err() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "control connection never observed"
                );
                std::thread::sleep(Duration::from_millis(5));
            }

            if !has_ffmpeg_cli() {
                eprintln!("skipping truncated/unsupported codec checks: ffmpeg absent");
                return;
            }
            let dir = tempfile::tempdir().unwrap();

            // Truncated MP4 -> Corrupt.
            let mp4_path = dir.path().join("trunc.mp4");
            let full_mp4 = run_ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=0.4:size=64x48:rate=10",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-pix_fmt",
                    "yuv420p",
                ],
                &mp4_path,
            );
            let truncated = full_mp4[..full_mp4.len().min(256)].to_vec();
            let err = VideoEngine::open(Box::new(Cursor::new(truncated))).unwrap_err();
            assert!(
                matches!(err, VideoError::Corrupt { .. }),
                "expected Corrupt on truncated mp4, got {err:?}"
            );

            // HLS and ffconcat playlists referencing a valid local file must be rejected before any sub-open.
            let local_hls = format!(
                "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXTINF:1.0,\nfile://{}\n#EXT-X-ENDLIST\n",
                mp4_path.display()
            );
            let err = VideoEngine::open(Box::new(Cursor::new(local_hls.into_bytes()))).unwrap_err();
            // The segment is a valid MP4, so a sub-open would have produced a playable stream instead.
            assert!(
                is_probe_rejection(&err),
                "local HLS playlist must fail at probe, got {err:?}"
            );
            let ffconcat = b"ffconcat version 1.0\nfile nonexistent_local_seg.mp4\n";
            let err = VideoEngine::open(Box::new(Cursor::new(ffconcat.to_vec()))).unwrap_err();
            assert!(
                matches!(&err, VideoError::Corrupt { reason } if reason.contains("Invalid argument")),
                "expected format_whitelist EINVAL rejection before sub-open on ffconcat script, got {err:?}"
            );

            // Unknown FourCC in AVI -> UnsupportedCodec (never a panic).
            let avi_path = dir.path().join("raw.avi");
            let mut avi = run_ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=0.2:size=64x48:rate=10",
                    "-c:v",
                    "rawvideo",
                    "-pix_fmt",
                    "yuv420p",
                ],
                &avi_path,
            );
            let mut replaced = 0usize;
            for i in 0..avi.len().saturating_sub(3) {
                if &avi[i..i + 4] == b"I420" {
                    avi[i..i + 4].copy_from_slice(b"ZZZZ");
                    replaced += 1;
                }
            }
            assert!(replaced > 0, "expected I420 FourCC in generated AVI");
            let err = VideoEngine::open(Box::new(Cursor::new(avi))).unwrap_err();
            assert!(
                matches!(err, VideoError::UnsupportedCodec { .. }),
                "expected UnsupportedCodec on unknown FourCC, got {err:?}"
            );

            // Dimensions exceeding MAX_FRAME_BYTES (9600x4800 NV12 = 69.1 MB > 64 MiB) fail at open before allocation.
            let huge_path = dir.path().join("huge.mp4");
            let huge = run_ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "color=black:size=9600x4800:rate=1",
                    "-frames:v",
                    "1",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-pix_fmt",
                    "yuv420p",
                ],
                &huge_path,
            );
            let err = VideoEngine::open(Box::new(Cursor::new(huge))).unwrap_err();
            assert_eq!(
                err,
                VideoError::Corrupt {
                    reason: "invalid or oversized frame dimensions".into()
                },
                "the dimension preflight, not a later decode failure, must reject it"
            );

            // MediaSource returning UnexpectedEof mid-stream after complete packets must report Io, never Ended.
            struct FailAfterBytes {
                data: Vec<u8>,
                pos: usize,
                fail_after: usize,
                reads_after_open: std::sync::Arc<std::sync::atomic::AtomicBool>,
                injected: std::sync::Arc<std::sync::atomic::AtomicBool>,
            }
            impl std::io::Read for FailAfterBytes {
                fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                    if self.reads_after_open.load(std::sync::atomic::Ordering::Acquire) && self.pos >= self.fail_after {
                        self.injected.store(true, std::sync::atomic::Ordering::Release);
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "truncated encrypted stream",
                        ));
                    }
                    let n = (&self.data[self.pos..]).read(buf)?;
                    self.pos += n;
                    Ok(n)
                }
            }
            impl std::io::Seek for FailAfterBytes {
                fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
                    let mut cur = Cursor::new(&self.data);
                    cur.set_position(self.pos as u64);
                    let next = cur.seek(pos)?;
                    self.pos = next as usize;
                    Ok(next)
                }
            }
            let eof_path = dir.path().join("mid_eof.mp4");
            let eof_mp4 = run_ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=3.0:size=320x240:rate=25",
                    "-c:v",
                    "mjpeg",
                    "-q:v",
                    "2",
                    "-movflags",
                    "+faststart",
                ],
                &eof_path,
            );
            let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let injected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let fail_after = eof_mp4.len() / 2;
            let src = FailAfterBytes {
                data: eof_mp4,
                pos: 0,
                fail_after,
                reads_after_open: std::sync::Arc::clone(&armed),
                injected: std::sync::Arc::clone(&injected),
            };
            let opened = VideoEngine::open(Box::new(src)).unwrap();
            armed.store(true, std::sync::atomic::Ordering::Release);
            opened.control.play();
            let v_reader = opened.video;
            let decoded = run_with_timeout("test-unexpected-eof-drain", Duration::from_secs(20), move || {
                let mut n = 0usize;
                while v_reader.pop().is_some() {
                    n += 1;
                }
                n
            });
            assert!(
                0 < decoded && decoded < 75,
                "expected frames before the injected failure and fewer than all 75, got {decoded}"
            );
            assert!(
                injected.load(std::sync::atomic::Ordering::Acquire),
                "the source never returned its injected error"
            );
            assert!(
                matches!(opened.control.state(), DecoderState::Failed(VideoError::Io { .. })),
                "expected Failed(Io) on UnexpectedEof mid-stream, got {:?}",
                opened.control.state()
            );
            opened.control.stop();
        },
    );
}

#[cfg(not(target_os = "linux"))]
#[test]
fn non_linux_stub_reports_unsupported_platform() {
    run_with_timeout("non_linux_stub_reports_unsupported_platform", TEST_LIMIT, || {
        let err = VideoEngine::open(Box::new(Cursor::new(vec![0u8; 64]))).unwrap_err();
        assert_eq!(err, VideoError::UnsupportedPlatform);
    });
}

#[cfg(target_os = "linux")]
#[test]
fn raw_h264_with_b_frames_gets_advancing_timestamps() {
    run_with_timeout("raw_h264_with_b_frames_gets_advancing_timestamps", TEST_LIMIT, || {
        if !has_ffmpeg_cli() {
            eprintln!("skipping raw_h264_with_b_frames_gets_advancing_timestamps: ffmpeg absent");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // An Annex B elementary stream carries no container timestamps; B-frames defeat interpolation.
        let bytes = run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1.0:size=64x48:rate=20",
                "-c:v",
                "libx264",
                "-bf",
                "2",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "h264",
            ],
            &dir.path().join("raw.h264"),
        );
        let opened = VideoEngine::open(Box::new(Cursor::new(bytes))).expect("open raw H.264");
        opened.control.play();
        let mut pts = Vec::new();
        while let Some(frame) = opened.video.pop() {
            pts.push(frame.pts);
        }
        assert_eq!(pts.len(), 20, "state={:?}", opened.control.state());
        assert!(
            pts.windows(2).all(|w| w[0] < w[1]),
            "presentation times must advance frame by frame: {pts:?}"
        );
        opened.control.stop();
    });
}

/// An 8K UHD frame (7680x4320 NV12, 49.8 MB) exceeds the 32 MiB queue budget but is admitted alone,
/// so 8K video plays (Electron's `<video>` plays it where Chromium can decode it).
#[cfg(target_os = "linux")]
#[test]
fn an_8k_frame_opens_and_decodes() {
    run_with_timeout("an_8k_frame_opens_and_decodes", TEST_LIMIT, || {
        if !has_ffmpeg_cli() {
            eprintln!("skipping an_8k_frame_opens_and_decodes: ffmpeg absent");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let args = [
            "-f",
            "lavfi",
            "-i",
            "color=black:size=7680x4320:rate=1",
            "-frames:v",
            "2",
        ];
        let enc = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"];
        let bytes = run_ffmpeg(&[&args[..], &enc[..]].concat(), &dir.path().join("8k.mp4"));
        let opened = VideoEngine::open(Box::new(Cursor::new(bytes))).expect("8K must open");
        opened.control.play();
        let video = opened.video;
        let frames = run_with_timeout("8k-drain", Duration::from_secs(30), move || {
            let mut sizes = Vec::new();
            while let Some(f) = video.pop() {
                sizes.push((f.width, f.height, f.planes[0].len() + f.planes[1].len()));
            }
            sizes
        });
        assert_eq!(frames, vec![(7680, 4320, 7680 * 4320 * 3 / 2); 2]);
        assert_eq!(opened.control.state(), DecoderState::Ended);
    });
}

/// Audio that starts 30 ms in (below the 50 ms jump threshold) is stamped from its own first timestamp,
/// not from zero.
#[cfg(target_os = "linux")]
#[test]
fn the_first_pcm_chunk_carries_the_first_audio_timestamp() {
    run_with_timeout(
        "the_first_pcm_chunk_carries_the_first_audio_timestamp",
        TEST_LIMIT,
        || {
            if !has_ffmpeg_cli() {
                eprintln!("skipping the_first_pcm_chunk_carries_the_first_audio_timestamp: ffmpeg absent");
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let video = ["-f", "lavfi", "-i", "testsrc=duration=0.5:size=64x48:rate=10"];
            let audio = [
                "-itsoffset",
                "0.03",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=0.5:sample_rate=44100",
            ];
            let enc = [
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "pcm_s16le",
            ];
            let bytes = run_ffmpeg(
                &[&video[..], &audio[..], &enc[..]].concat(),
                &dir.path().join("offset.mkv"),
            );
            let opened = VideoEngine::open(Box::new(Cursor::new(bytes))).unwrap();
            drop(opened.video);
            opened.control.play();
            let reader = opened.audio;
            let first = run_with_timeout("offset-audio", Duration::from_secs(20), move || reader.pop());
            let first = first.expect("an audio chunk").pts;
            assert!(
                (Duration::from_millis(25)..Duration::from_millis(35)).contains(&first),
                "first PCM chunk at {first:?}, expected the 30 ms audio start"
            );
        },
    );
}
