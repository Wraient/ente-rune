use super::*;

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
pub(super) const WATCHDOG: Duration = Duration::from_secs(10);
pub(super) fn ticket(attempt: u64) -> FullTicket {
    FullTicket {
        generation: 1,
        attempt,
        file_id: 7,
    }
}
fn source() -> FullSource {
    FullSource::Synthetic { seed: 3 }
}
fn pixels() -> Rgba {
    Rgba {
        width: 1,
        height: 1,
        pixels: vec![1, 2, 3, 255],
    }
}
pub(super) fn answer() -> (Answer, mpsc::Receiver<Result<FullImage, FullError>>) {
    let (tx, rx) = mpsc::channel();
    (
        Box::new(move |answer| {
            let _ = tx.send(answer);
        }),
        rx,
    )
}
/// Release on assertion failure too; no stranded test workers.
pub(super) struct Release(pub(super) mpsc::Sender<()>);
impl Drop for Release {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

#[test]
fn hung_worker_retains_reservation_and_refuses_1000_replacements_until_exit() {
    let (entered, during) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let release = Release(release);
    let (wake, released) = mpsc::channel();
    let lane = FullDecodeLane::with_decoder(
        Arc::new(move || {
            let _ = wake.send(());
        }),
        move |_, _| {
            entered.send(()).unwrap();
            blocked.recv_timeout(WATCHDOG).unwrap();
            Ok(pixels())
        },
    )
    .unwrap();
    let (done, result) = answer();
    lane.submit(ticket(1), source(), 64, done, Box::new(|| true)).unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    lane.retire(ticket(1)); // DURING decode; the allocation remains owned by this worker
    assert_eq!(
        lane.state(),
        LaneState::Wedged {
            ticket: ticket(1),
            bytes: 64
        }
    );
    for n in 2..1002 {
        assert_eq!(
            lane.submit(ticket(n), source(), 64, answer().0, Box::new(|| true)),
            Err(FullBusy::Wedged)
        );
        lane.retire(ticket(n));
    }
    assert_eq!(
        lane.state(),
        LaneState::Wedged {
            ticket: ticket(1),
            bytes: 64
        }
    );
    assert!(result.try_recv().is_err(), "retirement is silent");
    release.0.send(()).unwrap();
    released.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(lane.state(), LaneState::Ready);
    assert!(
        matches!(result.recv_timeout(WATCHDOG), Err(mpsc::RecvTimeoutError::Disconnected)),
        "late pixels were discarded"
    );
    let (done, result) = answer();
    lane.submit(ticket(1002), source(), 64, done, Box::new(|| true))
        .unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    release.0.send(()).unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    lane.retire(ticket(1));
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(1002),
            bytes: 64
        }
    );
    assert_eq!(image.into_rgba(), pixels());
    assert_eq!(lane.state(), LaneState::Ready);
}

#[test]
fn permit_covers_handoff_and_old_retirement_never_releases_a_new_image() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let lane = FullDecodeLane::with_decoder(
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
        |_, _| Ok(pixels()),
    )
    .unwrap();
    let (done, result) = answer();
    lane.submit(ticket(1), source(), 16, done, Box::new(|| true)).unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    assert_eq!(
        lane.submit(ticket(2), source(), 16, answer().0, Box::new(|| true)),
        Err(FullBusy::Busy)
    );
    lane.retire(ticket(1));
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(1),
            bytes: 16
        }
    );
    drop(image);
    let (done, result) = answer();
    lane.submit(ticket(2), source(), 16, done, Box::new(|| true)).unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    lane.retire(ticket(1));
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(2),
            bytes: 16
        }
    );
    // Simulate a stale worker at the actual release call site used by worker
    // completion and FullImage::drop: it must neither free nor wake attempt 2.
    lane.shared.release(ticket(1));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(2),
            bytes: 16
        }
    );
    drop(image);
    assert_eq!(lane.state(), LaneState::Ready);
    let next = FullTicket {
        generation: 2,
        ..ticket(1)
    };
    let (done, result) = answer();
    lane.submit(next, source(), 16, done, Box::new(|| true)).unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    lane.retire(ticket(1));
    lane.shared.release(ticket(1));
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: next,
            bytes: 16
        }
    );
    drop(image);
}

#[test]
fn retire_during_worker_admission_discards_queued_job_without_allocating() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let (wake, released) = mpsc::channel();
    let lane = FullDecodeLane::with_decoder(
        Arc::new(move || {
            let _ = wake.send(());
        }),
        move |_, _| {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(pixels())
        },
    )
    .unwrap();
    let (entered, during) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let release = Release(release);
    let (done, result) = answer();
    lane.submit(
        ticket(1),
        source(),
        16,
        done,
        Box::new(move || {
            entered.send(()).unwrap();
            blocked.recv_timeout(WATCHDOG).unwrap();
            true
        }),
    )
    .unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    lane.retire(ticket(1));
    release.0.send(()).unwrap();
    released.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(lane.state(), LaneState::Ready);
    assert!(matches!(
        result.recv_timeout(WATCHDOG),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
}

#[test]
fn expired_admission_never_calls_decoder_and_clamps_the_issued_reservation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let issued = Arc::new(AtomicUsize::new(0));
    let cap = issued.clone();
    let (wake, released) = mpsc::channel();
    let lane = FullDecodeLane::with_decoder(
        Arc::new(move || {
            let _ = wake.send(());
        }),
        move |_, bytes| {
            cap.store(bytes, Ordering::SeqCst);
            c.fetch_add(1, Ordering::SeqCst);
            Ok(pixels())
        },
    )
    .unwrap();
    let (done, result) = answer();
    lane.submit(ticket(1), source(), usize::MAX, done, Box::new(|| false))
        .unwrap();
    released.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(lane.state(), LaneState::Ready);
    assert!(matches!(
        result.recv_timeout(WATCHDOG),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    let (done, result) = answer();
    lane.submit(ticket(2), source(), usize::MAX, done, Box::new(|| true))
        .unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(2),
            bytes: 134_217_728
        }
    );
    assert_eq!(issued.load(Ordering::SeqCst), 134_217_728);
    drop(image);
}

#[test]
fn codec_error_and_panic_answer_once_and_worker_accepts_next_job() {
    let calls = AtomicUsize::new(0);
    let lane = FullDecodeLane::with_decoder(Arc::new(|| {}), move |_, _| {
        match calls.fetch_add(1, Ordering::SeqCst) {
            0 => Err(DecodeError::TooLarge.into()),
            1 => panic!("fixture decode panic"),
            _ => Ok(pixels()),
        }
    })
    .unwrap();
    for attempt in 1..=3 {
        let (done, result) = answer();
        lane.submit(ticket(attempt), source(), 16, done, Box::new(|| true))
            .unwrap();
        let out = result.recv_timeout(WATCHDOG).unwrap();
        match attempt {
            1 => assert!(matches!(out, Err(FullError::Decode(DecodeError::TooLarge)))),
            2 => assert!(matches!(out, Err(FullError::Worker))),
            _ => {
                drop(out.unwrap());
            }
        }
        assert!(
            matches!(result.recv_timeout(WATCHDOG), Err(mpsc::RecvTimeoutError::Disconnected)),
            "exactly one answer"
        );
        assert_eq!(lane.state(), LaneState::Ready);
    }
}

#[test]
fn shutdown_during_decode_keeps_worker_owned_until_exit_and_drops_answer() {
    let (entered, during) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let release = Release(release);
    let (wake, released) = mpsc::channel();
    let lane = FullDecodeLane::with_decoder(
        Arc::new(move || {
            let _ = wake.send(());
        }),
        move |_, _| {
            entered.send(()).unwrap();
            blocked.recv_timeout(WATCHDOG).unwrap();
            Ok(pixels())
        },
    )
    .unwrap();
    let shared = lane.shared.clone();
    let (done, result) = answer();
    lane.submit(ticket(1), source(), 16, done, Box::new(|| true)).unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    drop(lane);
    assert_eq!(
        *shared.state.lock().unwrap(),
        LaneState::Closing {
            ticket: ticket(1),
            bytes: 16
        }
    );
    release.0.send(()).unwrap();
    assert!(matches!(
        result.recv_timeout(WATCHDOG),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    // Discarding the answer disconnects its receiver BEFORE releasing the permit.
    // The production wake runs after the Release transition, so it is the barrier
    // for asserting Closed; channel disconnect alone cannot establish that.
    released.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(*shared.state.lock().unwrap(), LaneState::Closed);
}

#[test]
fn completion_owns_the_permit_while_retirement_contends_under_its_lock() {
    let lane = Arc::new(FullDecodeLane::with_decoder(Arc::new(|| {}), |_, _| Ok(pixels())).unwrap());
    let (entered, during) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let release = Release(release);
    *lane.shared.during.lock().unwrap() = Some((entered, blocked));
    let (done, result) = answer();
    lane.submit(ticket(1), source(), 16, done, Box::new(|| true)).unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    assert!(
        lane.shared.state.try_lock().is_err(),
        "gate is inside the actual completion step"
    );
    let other = lane.clone();
    let (entered, contending) = mpsc::channel();
    let retire = std::thread::Builder::new()
        .name("retire-during-completion".into())
        .spawn(move || {
            assert!(
                matches!(other.shared.state.try_lock(), Err(std::sync::TryLockError::WouldBlock)),
                "retirement thread observed the held completion lock"
            );
            entered.send(()).unwrap();
            other.retire(ticket(1));
        })
        .unwrap();
    contending.recv_timeout(WATCHDOG).unwrap();
    release.0.send(()).unwrap();
    retire.join().unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(1),
            bytes: 16
        }
    );
    drop(image);
    assert_eq!(lane.state(), LaneState::Ready);
}
