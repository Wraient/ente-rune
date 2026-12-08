//! Lifecycle integration tests for `ente-video`: pause parking, bounded `stop()` over stalled
//! sources, and reader disconnects. FFmpeg-CLI fixtures are skipped when `ffmpeg` is absent.

#![forbid(unsafe_code)]
#![cfg(target_os = "linux")]

mod common;
use common::{TEST_LIMIT, has_ffmpeg_cli, run_ffmpeg, run_with_timeout};
use ente_video::{DecoderState, MAX_VIDEO_FRAMES, QueueReader, QueuedItem, STOP_WAIT, VideoEngine, VideoError};
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Polls until `reader` holds `n` items; false if `max` passes first.
fn wait_len<T: QueuedItem>(reader: &QueueReader<T>, n: usize, max: Duration) -> bool {
    let deadline = Instant::now() + max;
    while reader.len() < n {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

/// A source that records when the worker drops it, which happens only as the worker exits.
struct DropFlag(Cursor<Vec<u8>>, Arc<AtomicBool>);
impl std::io::Read for DropFlag {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}
impl std::io::Seek for DropFlag {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.seek(pos)
    }
}
impl Drop for DropFlag {
    fn drop(&mut self) {
        self.1.store(true, Ordering::Release);
    }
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

            let dropped = Arc::new(AtomicBool::new(false));
            let source = DropFlag(Cursor::new(bytes), Arc::clone(&dropped));
            let opened = VideoEngine::open(Box::new(source)).unwrap();
            let initial_parks = opened.control.wait_parked(0, Duration::from_secs(10));
            assert!(initial_parks >= 1);

            opened.control.play();
            assert!(wait_len(&opened.video, MAX_VIDEO_FRAMES, Duration::from_secs(10)));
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
            assert!(wait_len(&opened.video, MAX_VIDEO_FRAMES, Duration::from_secs(10)));
            assert_eq!(opened.video.len(), MAX_VIDEO_FRAMES);
            opened.control.stop();
            assert_eq!(opened.control.state(), DecoderState::Stopped);
            // The worker drops the source only as it exits, so this pins a real exit, not a detach.
            assert!(
                dropped.load(Ordering::Acquire),
                "stop() returned before the worker exited"
            );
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
            let stop_start = Instant::now();
            opened.control.stop();
            let stop_elapsed = stop_start.elapsed();
            // A stalled worker never exits, so stop() spends its budget, then detaches.
            // Lower bound pins the wait; the ceiling only catches hangs, with room for scheduling delay.
            assert!(
                stop_elapsed >= STOP_WAIT,
                "stop() returned before spending its budget on a blocked Read::read: {stop_elapsed:?}"
            );
            assert!(
                stop_elapsed < Duration::from_secs(5),
                "stop() hung instead of detaching after its budget: {stop_elapsed:?}"
            );
            drop(_release_read);

            // Also verify stop() returns within `STOP_WAIT` when caller's MediaSource::drop() blocks.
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
            // stop() runs on its own thread; the drop gate stays closed until both its entry and stop()'s reply
            // are observed, so the reply can only come from a stop() that gave up on a blocked drop().
            let stopping = std::thread::Builder::new()
                .name("stop-over-blocked-drop".into())
                .spawn(move || {
                    let start = Instant::now();
                    opened_drop.control.stop();
                    start.elapsed()
                })
                .unwrap();
            let entered_drop = {
                let (m, cv) = &*drop_gate;
                let g = m.lock().unwrap();
                let (g, _) = cv.wait_timeout_while(g, Duration::from_secs(5), |g| !g.0).unwrap();
                g.0
            };
            assert!(entered_drop, "worker did not reach MediaSource::drop()");
            let stop_elapsed = run_with_timeout("stop-reply", Duration::from_secs(5), move || stopping.join().unwrap());
            // Same split as the read case: the 5 s watchdog above fails a hang fast; the lower bound
            // pins the wait and the ceiling below allows scheduling delay without hiding a 15 s stall.
            assert!(
                stop_elapsed >= STOP_WAIT,
                "stop() returned before spending its budget on a blocked MediaSource::drop(): {stop_elapsed:?}"
            );
            assert!(
                stop_elapsed < Duration::from_secs(5),
                "stop() hung instead of detaching after its budget: {stop_elapsed:?}"
            );
            drop(_release_drop);
        },
    );
}

/// Panics on every read or seek once `armed`, violating the `MediaSource` contract.
struct PanickingSource(Cursor<Vec<u8>>, Arc<AtomicBool>);
impl std::io::Read for PanickingSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        assert!(!self.1.load(Ordering::Acquire), "injected source read panic");
        self.0.read(buf)
    }
}
impl std::io::Seek for PanickingSource {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        assert!(!self.1.load(Ordering::Acquire), "injected source seek panic");
        self.0.seek(pos)
    }
}

/// Without the guard in `NonEofSource`, the panic unwinds out of FFmpeg's AVIO callback and aborts
/// the whole test process.
#[cfg(target_os = "linux")]
#[test]
fn a_panicking_source_fails_the_session_instead_of_aborting() {
    run_with_timeout(
        "a_panicking_source_fails_the_session_instead_of_aborting",
        TEST_LIMIT,
        || {
            let armed = Arc::new(AtomicBool::new(true));
            let err = VideoEngine::open(Box::new(PanickingSource(
                Cursor::new(vec![0; 4096]),
                Arc::clone(&armed),
            )));
            assert!(
                matches!(err, Err(VideoError::Io { .. })),
                "probe panic must fail open, got {err:?}"
            );

            if !has_ffmpeg_cli() {
                eprintln!("skipping the decode-phase source panic check: ffmpeg absent");
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            // Larger than FFmpeg's AVIO buffer, with `moov` first, so decoding keeps reading the source.
            let bytes = run_ffmpeg(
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
                &dir.path().join("panic.mp4"),
            );
            armed.store(false, Ordering::Release);
            let opened = VideoEngine::open(Box::new(PanickingSource(Cursor::new(bytes), Arc::clone(&armed)))).unwrap();
            armed.store(true, Ordering::Release);
            opened.control.play();
            let frames = run_with_timeout("panic-drain", Duration::from_secs(20), move || {
                let mut n = 0usize;
                while opened.video.pop().is_some() {
                    n += 1;
                }
                (n, opened.control)
            });
            assert!(
                matches!(frames.1.state(), DecoderState::Failed(VideoError::Io { .. })),
                "a decode-phase source panic must settle in Failed(Io), got {:?} after {} frames",
                frames.1.state(),
                frames.0
            );
        },
    );
}

/// Fails every read with `EACCES` once armed. `StreamIo` passes a raw errno through, so without the re-kind in
/// `NonEofSource` the session fails as `Corrupt`, hiding a source access failure.
struct AccessDeniedSource(Cursor<Vec<u8>>, Arc<AtomicBool>);
impl std::io::Read for AccessDeniedSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.1.load(Ordering::Acquire) {
            return Err(std::io::Error::from_raw_os_error(13));
        }
        self.0.read(buf)
    }
}
impl std::io::Seek for AccessDeniedSource {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.seek(pos)
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_source_errno_surfaces_as_io_not_corrupt() {
    run_with_timeout("a_source_errno_surfaces_as_io_not_corrupt", TEST_LIMIT, || {
        let denied = AccessDeniedSource(Cursor::new(vec![0; 4096]), Arc::new(AtomicBool::new(true)));
        let err = VideoEngine::open(Box::new(denied));
        assert!(
            matches!(err, Err(VideoError::Io { .. })),
            "a probe-time EACCES must be Io, got {err:?}"
        );
        if !has_ffmpeg_cli() {
            eprintln!("skipping the decode-phase errno check: ffmpeg absent");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let args = [
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=2.0:size=320x240:rate=25",
            "-c:v",
            "mjpeg",
            "-q:v",
            "2",
        ];
        let bytes = run_ffmpeg(
            &[&args[..], &["-movflags", "+faststart"]].concat(),
            &dir.path().join("errno.mp4"),
        );
        let armed = Arc::new(AtomicBool::new(false));
        let opened = VideoEngine::open(Box::new(AccessDeniedSource(Cursor::new(bytes), Arc::clone(&armed)))).unwrap();
        armed.store(true, Ordering::Release);
        opened.control.play();
        let control = run_with_timeout("errno-drain", Duration::from_secs(20), move || {
            while opened.video.pop().is_some() {}
            opened.control
        });
        let state = control.state();
        assert!(
            matches!(state, DecoderState::Failed(VideoError::Io { .. })),
            "got {state:?}"
        );
    });
}
