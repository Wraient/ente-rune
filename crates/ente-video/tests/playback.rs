//! End-to-end integration tests for `ente-video`.
//!
//! When the `ffmpeg` CLI is present on `PATH`, tests generate tiny ephemeral fixtures in a temp
//! directory (H.264/AAC MP4 with `moov` at the end, 10-bit HEVC MOV, VP9/Opus WebM, rotated MP4,
//! unknown-codec AVI, truncated and garbage files). When `ffmpeg` is absent, FFmpeg-CLI-dependent
//! tests print a clean skip message instead of failing.

#![forbid(unsafe_code)]

use ente_video::{
    AUDIO_OUTPUT_CHANNELS, AUDIO_OUTPUT_SAMPLE_RATE, DecoderState, MAX_VIDEO_FRAMES, VideoEngine, VideoError,
};
use std::io::Cursor;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Whole-test budget: every test body runs under it, so a hang anywhere (open, a drain, stop)
/// fails the test instead of wedging CI.
const TEST_LIMIT: Duration = Duration::from_secs(120);

fn run_with_timeout<T: Send + 'static>(
    label: &'static str,
    timeout: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    let h = match std::thread::Builder::new().name(label.into()).spawn(move || {
        let _ = tx.send(f());
    }) {
        Ok(h) => h,
        Err(e) => panic!("{label} spawn failed: {e}"),
    };
    let val = rx
        .recv_timeout(timeout)
        .unwrap_or_else(|e| panic!("{label} timed out after {timeout:?}: {e}"));
    if let Err(e) = h.join() {
        std::panic::resume_unwind(e);
    }
    val
}

fn has_ffmpeg_cli() -> bool {
    match Command::new("ffmpeg").arg("-version").output() {
        Ok(out) => {
            assert!(
                out.status.success(),
                "ffmpeg -version exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => panic!("ffmpeg -version failed to launch: {e}"),
    }
}

fn run_ffmpeg(args: &[&str], out_path: &Path) -> Vec<u8> {
    let output = match Command::new("ffmpeg").arg("-y").args(args).arg(out_path).output() {
        Ok(out) => out,
        Err(e) => panic!("ffmpeg CLI failed to launch: {e}"),
    };
    assert!(
        output.status.success(),
        "ffmpeg {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    match std::fs::read(out_path) {
        Ok(bytes) => bytes,
        Err(e) => panic!("read generated fixture: {e}"),
    }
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
            assert!(!audio_chunks.is_empty());
            for chunk in &audio_chunks {
                assert_eq!(chunk.sample_rate, AUDIO_OUTPUT_SAMPLE_RATE);
                assert_eq!(chunk.channels, AUDIO_OUTPUT_CHANNELS);
                assert_eq!(chunk.samples.len() % 2, 0);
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
                > 0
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
        if !has_ffmpeg_cli() {
            eprintln!("skipping display_matrix_rotation_is_reported: ffmpeg absent");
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
fn pause_parks_worker_and_stop_joins_even_when_queue_full() {
    run_with_timeout(
        "pause_parks_worker_and_stop_joins_even_when_queue_full",
        TEST_LIMIT,
        || {
            if !has_ffmpeg_cli() {
                eprintln!("skipping pause_parks_worker_and_stop_joins_even_when_queue_full: ffmpeg absent");
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("pause_stop.mp4");
            let bytes = run_ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=2.0:size=64x48:rate=20",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-pix_fmt",
                    "yuv420p",
                ],
                &path,
            );

            let opened = VideoEngine::open(Box::new(Cursor::new(bytes))).unwrap();
            let initial_parks = opened.control.wait_parked(0, Duration::from_secs(10));
            assert!(initial_parks >= 1);

            opened.control.play();
            assert!(opened.video.wait_until_full(Duration::from_secs(10)));
            assert_eq!(opened.video.len(), MAX_VIDEO_FRAMES);

            // Pausing while full must transition to Paused and increment parked_count cleanly.
            opened.control.pause();
            let parks_after_pause = opened.control.wait_parked(initial_parks, Duration::from_secs(10));
            assert_eq!(opened.control.state(), DecoderState::Paused);
            assert!(parks_after_pause > initial_parks);

            // Popping one item while paused must not trigger refills or wakeups while parked.
            assert!(opened.video.try_pop().is_some());
            assert_eq!(opened.video.len(), MAX_VIDEO_FRAMES - 1);
            assert_eq!(opened.control.wait_parked(u64::MAX, Duration::ZERO), parks_after_pause);

            // Resume so worker refills to full cap, then stop() must unblock and join immediately.
            opened.control.play();
            assert!(opened.video.wait_until_full(Duration::from_secs(10)));
            assert_eq!(opened.video.len(), MAX_VIDEO_FRAMES);
            opened.control.stop();
            assert_eq!(opened.control.state(), DecoderState::Stopped);
        },
    );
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

            // HLS playlist pointing at an external URL / local file must be rejected by whitelists before sub-open.
            let hls = b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXTINF:1.0,\nhttp://127.0.0.1:9/seg.ts\n#EXT-X-ENDLIST\n";
            let err = VideoEngine::open(Box::new(Cursor::new(hls.to_vec()))).unwrap_err();
            assert!(
                matches!(err, VideoError::Corrupt { .. } | VideoError::UnsupportedCodec { .. }),
                "expected Corrupt or UnsupportedCodec on HLS playlist, got {err:?}"
            );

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

            // HLS and ffconcat playlists referencing a valid local file must be rejected by whitelists.
            let local_hls = format!(
                "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXTINF:1.0,\nfile://{}\n#EXT-X-ENDLIST\n",
                mp4_path.display()
            );
            let err = VideoEngine::open(Box::new(Cursor::new(local_hls.into_bytes()))).unwrap_err();
            assert!(
                matches!(err, VideoError::Corrupt { .. } | VideoError::UnsupportedCodec { .. }),
                "expected whitelist rejection on local HLS playlist, got {err:?}"
            );
            let ffconcat = b"ffconcat version 1.0\nfile nonexistent_local_seg.mp4\n";
            let err = VideoEngine::open(Box::new(Cursor::new(ffconcat.to_vec()))).unwrap_err();
            assert!(
                matches!(&err, VideoError::Corrupt { reason } if reason == "Invalid argument"),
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

            // Dimensions exceeding MAX_VIDEO_BYTES (6400x3600 NV12 > 32 MiB) fail at open before allocation.
            let huge_path = dir.path().join("huge.mp4");
            let huge = run_ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "color=black:size=6400x3600:rate=1",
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
            assert!(
                matches!(err, VideoError::Corrupt { .. }),
                "expected Corrupt on oversized dimensions, got {err:?}"
            );

            // MediaSource returning UnexpectedEof mid-stream after complete packets must report Io, never Ended.
            struct FailAfterBytes {
                data: Vec<u8>,
                pos: usize,
                fail_after: usize,
                reads_after_open: std::sync::Arc<std::sync::atomic::AtomicBool>,
            }
            impl std::io::Read for FailAfterBytes {
                fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                    if self.reads_after_open.load(std::sync::atomic::Ordering::Acquire) && self.pos >= self.fail_after {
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
            let fail_after = eof_mp4.len() / 2;
            let src = FailAfterBytes {
                data: eof_mp4,
                pos: 0,
                fail_after,
                reads_after_open: std::sync::Arc::clone(&armed),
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
                decoded < 75,
                "expected stream to fail before decoding all 75 frames, got {decoded}"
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

#[cfg(target_os = "linux")]
#[test]
fn dropping_audio_reader_never_stalls_video_and_stop_unblocks_stalled_read() {
    run_with_timeout(
        "dropping_audio_reader_never_stalls_video_and_stop_unblocks_stalled_read",
        TEST_LIMIT,
        || {
            if !has_ffmpeg_cli() {
                eprintln!(
                    "skipping dropping_audio_reader_never_stalls_video_and_stop_unblocks_stalled_read: ffmpeg absent"
                );
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let av_path = dir.path().join("long_av.mp4");
            // 4 s * ~47 AAC chunks/s (~188 chunks) > MAX_AUDIO_CHUNKS (128), so audio would fill and stall if not closed.
            let av_bytes = run_ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=4.0:size=32x24:rate=20",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=48000:duration=4.0",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "64k",
                    "-movflags",
                    "+faststart",
                ],
                &av_path,
            );

            let opened = VideoEngine::open(Box::new(Cursor::new(av_bytes.clone()))).unwrap();
            drop(opened.audio);
            opened.control.play();
            let v_reader = opened.video;
            let frames = run_with_timeout("test-drop-audio-video", Duration::from_secs(20), move || {
                let mut count = 0usize;
                while v_reader.pop().is_some() {
                    count += 1;
                }
                count
            });
            assert_eq!(frames, 80, "expected all 80 video frames despite dropped audio reader");
            assert_eq!(opened.control.state(), DecoderState::Ended);
            opened.control.stop();

            // Verify stop() returns promptly even if caller's Read::read or MediaSource::drop blocks indefinitely.
            struct ReleaseGate(std::sync::Arc<(std::sync::Mutex<(bool, bool)>, std::sync::Condvar)>);
            impl Drop for ReleaseGate {
                fn drop(&mut self) {
                    let (m, cv) = &*self.0;
                    if let Ok(mut g) = m.lock() {
                        g.1 = true;
                        cv.notify_all();
                    }
                }
            }
            struct BlockingSource {
                cursor: Cursor<Vec<u8>>,
                armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
                block_on_drop: bool,
                gate: std::sync::Arc<(std::sync::Mutex<(bool, bool)>, std::sync::Condvar)>,
            }
            impl std::io::Read for BlockingSource {
                fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                    if self.armed.load(std::sync::atomic::Ordering::Acquire) {
                        let (m, cv) = &*self.gate;
                        let mut g = m.lock().unwrap();
                        g.0 = true;
                        cv.notify_all();
                        let (g2, _) = cv.wait_timeout_while(g, Duration::from_secs(15), |g| !g.1).unwrap();
                        drop(g2);
                    }
                    self.cursor.read(buf)
                }
            }
            impl std::io::Seek for BlockingSource {
                fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
                    self.cursor.seek(pos)
                }
            }
            impl Drop for BlockingSource {
                fn drop(&mut self) {
                    if self.block_on_drop && self.armed.load(std::sync::atomic::Ordering::Acquire) {
                        let (m, cv) = &*self.gate;
                        let mut g = m.lock().unwrap();
                        g.0 = true;
                        cv.notify_all();
                        let (g2, _) = cv.wait_timeout_while(g, Duration::from_secs(15), |g| !g.1).unwrap();
                        drop(g2);
                    }
                }
            }

            let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let gate = std::sync::Arc::new((std::sync::Mutex::new((false, false)), std::sync::Condvar::new()));
            let _release_read = ReleaseGate(std::sync::Arc::clone(&gate));
            let big_path = dir.path().join("big_mjpeg.mp4");
            let big_bytes = run_ffmpeg(
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=2.0:size=320x240:rate=25",
                    "-c:v",
                    "mjpeg",
                    "-q:v",
                    "2",
                    "-movflags",
                    "+faststart",
                ],
                &big_path,
            );
            let src = BlockingSource {
                cursor: Cursor::new(big_bytes),
                armed: std::sync::Arc::clone(&armed),
                block_on_drop: false,
                gate: std::sync::Arc::clone(&gate),
            };
            let opened = VideoEngine::open(Box::new(src)).unwrap();
            armed.store(true, std::sync::atomic::Ordering::Release);
            opened.control.play();
            let entered = {
                let (m, cv) = &*gate;
                let g = m.lock().unwrap();
                let (g, _) = cv.wait_timeout_while(g, Duration::from_secs(5), |g| !g.0).unwrap();
                g.0
            };
            assert!(entered, "worker did not reach blocking read point");
            let stop_start = std::time::Instant::now();
            opened.control.stop();
            assert!(
                stop_start.elapsed() < Duration::from_secs(2),
                "stop() hung waiting on blocked Read::read"
            );
            drop(_release_read);

            // Also verify stop() returns within the 500 ms bound when caller's MediaSource::drop() blocks.
            let drop_armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let drop_gate = std::sync::Arc::new((std::sync::Mutex::new((false, false)), std::sync::Condvar::new()));
            let _release_drop = ReleaseGate(std::sync::Arc::clone(&drop_gate));
            let drop_src = BlockingSource {
                cursor: Cursor::new(av_bytes),
                armed: std::sync::Arc::clone(&drop_armed),
                block_on_drop: true,
                gate: std::sync::Arc::clone(&drop_gate),
            };
            // Arm drop block only after open() completes.
            drop_armed.store(false, std::sync::atomic::Ordering::Release);
            let opened_drop = VideoEngine::open(Box::new(drop_src)).unwrap();
            drop_armed.store(true, std::sync::atomic::Ordering::Release);
            let stop_drop_start = std::time::Instant::now();
            opened_drop.control.stop();
            assert!(
                stop_drop_start.elapsed() < Duration::from_secs(2),
                "stop() hung waiting on blocked MediaSource::drop()"
            );
            let entered_drop = {
                let (m, cv) = &*drop_gate;
                let g = m.lock().unwrap();
                let (g, _) = cv.wait_timeout_while(g, Duration::from_secs(5), |g| !g.0).unwrap();
                g.0
            };
            assert!(entered_drop, "worker did not reach MediaSource::drop()");
            drop(_release_drop);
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
