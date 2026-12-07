//! Admission recovery for `ente-video`: stalled sources hold every decode slot, `open` returns `Busy`,
//! and releasing the stalls frees the slots. Its own test binary, so no other test shares the slots.

#![forbid(unsafe_code)]
#![cfg(target_os = "linux")]

mod common;
use common::{TEST_LIMIT, run_with_timeout};
use ente_video::{MAX_LIVE_WORKERS, VideoEngine, VideoError};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// (reads blocked so far, released)
type Gate = Arc<(Mutex<(usize, bool)>, Condvar)>;

/// Garbage bytes whose first read blocks until the gate opens, stalling the worker inside the probe.
struct StalledSource(Cursor<Vec<u8>>, Gate, bool);
impl Read for StalledSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.2 {
            self.2 = true;
            let (m, cv) = &*self.1;
            let mut g = m.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            g.0 += 1;
            cv.notify_all();
            drop(cv.wait_timeout_while(g, Duration::from_secs(60), |g| !g.1));
        }
        self.0.read(buf)
    }
}
impl Seek for StalledSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.0.seek(pos)
    }
}

fn open_garbage() -> Result<(), VideoError> {
    VideoEngine::open(Box::new(Cursor::new(vec![0xA5u8; 4096]))).map(drop)
}

#[test]
fn released_stalls_free_their_slots_and_busy_clears() {
    run_with_timeout("released_stalls_free_their_slots_and_busy_clears", TEST_LIMIT, || {
        let gate: Gate = Arc::new((Mutex::new((0, false)), Condvar::new()));
        let opens: Vec<_> = (0..MAX_LIVE_WORKERS)
            .map(|_| {
                let src = StalledSource(Cursor::new(vec![0xA5u8; 4096]), Arc::clone(&gate), false);
                std::thread::Builder::new()
                    .name("stalled-open".into())
                    .spawn(move || VideoEngine::open(Box::new(src)).map(drop))
                    .unwrap()
            })
            .collect();
        {
            let (m, cv) = &*gate;
            let g = m.lock().unwrap();
            let (g, _) = cv
                .wait_timeout_while(g, Duration::from_secs(20), |g| g.0 < MAX_LIVE_WORKERS)
                .unwrap();
            assert_eq!(g.0, MAX_LIVE_WORKERS, "every worker must stall in its probe read");
        }
        assert_eq!(open_garbage(), Err(VideoError::Busy), "stalled workers hold every slot");

        let (m, cv) = &*gate;
        m.lock().unwrap().1 = true;
        cv.notify_all();
        for h in opens {
            assert!(matches!(h.join().unwrap(), Err(VideoError::Corrupt { .. })));
        }
        // A worker frees its slot as it exits, just after it answers `open`; poll briefly for that.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match open_garbage() {
                Err(VideoError::Busy) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                res => {
                    break assert!(
                        matches!(res, Err(VideoError::Corrupt { .. })),
                        "Busy must clear, got {res:?}"
                    );
                }
            }
        }
    });
}
