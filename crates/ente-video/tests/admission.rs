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

/// Opens the gate on drop, so a failing assertion never leaves workers stalled.
struct Release(Gate);
impl Drop for Release {
    fn drop(&mut self) {
        let (m, cv) = &*self.0;
        m.lock().unwrap_or_else(std::sync::PoisonError::into_inner).1 = true;
        cv.notify_all();
    }
}

/// Starts `MAX_LIVE_WORKERS` opens that stall in their probe read, retrying `Busy` (a slot still being freed)
/// until a deadline, and waits until every one holds a slot.
fn stall_every_slot(gate: &Gate) -> Vec<std::thread::JoinHandle<Result<(), VideoError>>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let opens = (0..MAX_LIVE_WORKERS)
        .map(|_| {
            let gate = Arc::clone(gate);
            let open = move || loop {
                let src = StalledSource(Cursor::new(vec![0xA5u8; 4096]), Arc::clone(&gate), false);
                match VideoEngine::open(Box::new(src)).map(drop) {
                    Err(VideoError::Busy) if Instant::now() < deadline => std::thread::yield_now(),
                    res => break res,
                }
            };
            let spawned = std::thread::Builder::new().name("stalled-open".into()).spawn(open);
            spawned.unwrap_or_else(|e| panic!("spawn: {e}"))
        })
        .collect();
    let (m, cv) = &**gate;
    let g = m.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let waited = cv.wait_timeout_while(g, Duration::from_secs(20), |g| g.0 < MAX_LIVE_WORKERS);
    let (g, _) = waited.unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(g.0, MAX_LIVE_WORKERS, "every slot must be taken by a stalled probe");
    opens
}

#[test]
fn released_stalls_free_every_slot_and_busy_clears() {
    run_with_timeout("released_stalls_free_every_slot_and_busy_clears", TEST_LIMIT, || {
        for round in 0..2 {
            // Round 1 fills the pool; round 2 can only fill it again if every released stall freed its slot.
            let release = Release(Arc::new((Mutex::new((0, false)), Condvar::new())));
            let opens = stall_every_slot(&release.0);
            assert_eq!(
                open_garbage(),
                Err(VideoError::Busy),
                "round {round}: stalls hold every slot"
            );
            drop(release);
            for h in opens {
                assert!(matches!(h.join().unwrap(), Err(VideoError::Corrupt { .. })));
            }
        }
    });
}
