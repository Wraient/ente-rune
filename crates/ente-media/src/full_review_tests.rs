//! Lifecycle and foreign-callback boundaries through the actual lane.
use super::tests::{Release, WATCHDOG, answer, ticket};
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn ready_close_is_closed_and_refuses_submission() {
    let lane = FullDecodeLane::new(Arc::new(|| {})).unwrap();
    lane.shared.transition(LaneEvent::Close);
    assert_eq!(lane.state(), LaneState::Closed);
    assert_eq!(
        lane.submit(
            ticket(1),
            FullSource::Synthetic { seed: 1 },
            4,
            answer().0,
            Box::new(|| true)
        ),
        Err(FullBusy::Closed)
    );
}

#[test]
fn handoff_close_keeps_pixels_reserved_until_the_image_drops() {
    let lane = FullDecodeLane::new(Arc::new(|| {})).unwrap();
    let shared = lane.shared.clone();
    let (done, result) = answer();
    lane.submit(ticket(1), FullSource::Synthetic { seed: 1 }, 4, done, Box::new(|| true))
        .unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    drop(lane);
    assert_eq!(
        *shared.state.lock().unwrap(),
        LaneState::Closing {
            ticket: ticket(1),
            bytes: 4
        }
    );
    drop(image);
    assert_eq!(*shared.state.lock().unwrap(), LaneState::Closed);
}

#[test]
fn wedged_close_preserves_the_reservation_and_refuses_work_until_exit() {
    let (entered, during) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let release = Release(release);
    let lane = FullDecodeLane::with_decoder(Arc::new(|| {}), move |_, _| {
        entered.send(()).unwrap();
        blocked.recv_timeout(WATCHDOG).unwrap();
        Ok(Rgba {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
        })
    })
    .unwrap();
    let (done, result) = answer();
    lane.submit(ticket(1), FullSource::Synthetic { seed: 1 }, 4, done, Box::new(|| true))
        .unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    lane.retire(ticket(1));
    assert_eq!(
        lane.state(),
        LaneState::Wedged {
            ticket: ticket(1),
            bytes: 4
        }
    );
    lane.shared.transition(LaneEvent::Close);
    assert_eq!(
        lane.state(),
        LaneState::Closing {
            ticket: ticket(1),
            bytes: 4
        }
    );
    assert_eq!(
        lane.submit(
            ticket(2),
            FullSource::Synthetic { seed: 1 },
            4,
            answer().0,
            Box::new(|| true)
        ),
        Err(FullBusy::Closed)
    );
    release.0.send(()).unwrap();
    assert!(matches!(
        result.recv_timeout(WATCHDOG),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    assert_eq!(lane.state(), LaneState::Closed);
}

#[test]
fn pixels_drop_before_the_release_wakes_another_allocator() {
    let holder = Arc::new(Mutex::new(None::<std::sync::Weak<Shared>>));
    let observed = Arc::new(AtomicUsize::new(0));
    let h = holder.clone();
    let o = observed.clone();
    let lane = FullDecodeLane::new(Arc::new(move || {
        let shared = h.lock().unwrap().as_ref().unwrap().upgrade().unwrap();
        o.store(shared.pixel_drops.load(Ordering::SeqCst), Ordering::SeqCst);
    }))
    .unwrap();
    *holder.lock().unwrap() = Some(Arc::downgrade(&lane.shared));
    let (done, result) = answer();
    lane.submit(ticket(1), FullSource::Synthetic { seed: 1 }, 4, done, Box::new(|| true))
        .unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    drop(image);
    assert_eq!(observed.load(Ordering::SeqCst), 1);
    assert_eq!(lane.state(), LaneState::Ready);
}

#[test]
fn caller_panics_answer_once_or_disconnect_and_do_not_kill_the_lane() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let (wake, released) = mpsc::channel();
    let lane = FullDecodeLane::with_decoder(
        Arc::new(move || {
            wake.send(()).unwrap();
            panic!("fixture wake panic");
        }),
        move |_, _| {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(Rgba {
                width: 1,
                height: 1,
                pixels: vec![0; 4],
            })
        },
    )
    .unwrap();
    let (done, result) = answer();
    lane.submit(
        ticket(1),
        FullSource::Synthetic { seed: 1 },
        4,
        done,
        Box::new(|| panic!("fixture admission panic")),
    )
    .unwrap();
    assert!(matches!(result.recv_timeout(WATCHDOG).unwrap(), Err(FullError::Worker)));
    assert!(matches!(
        result.recv_timeout(WATCHDOG),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    released.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(lane.state(), LaneState::Ready);
    let (sent, disconnected) = mpsc::channel::<()>();
    lane.submit(
        ticket(2),
        FullSource::Synthetic { seed: 1 },
        4,
        Box::new(move |_answer| {
            drop(sent);
            panic!("fixture answer panic");
        }),
        Box::new(|| true),
    )
    .unwrap();
    assert!(matches!(
        disconnected.recv_timeout(WATCHDOG),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    // Disconnect may precede argument drop; the real release wake is the checkpoint.
    released.recv_timeout(WATCHDOG).unwrap();
    let (done, result) = answer();
    lane.submit(ticket(3), FullSource::Synthetic { seed: 1 }, 4, done, Box::new(|| true))
        .unwrap();
    drop(result.recv_timeout(WATCHDOG).unwrap().unwrap());
    assert_eq!(lane.state(), LaneState::Ready);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let (keep, retained) = mpsc::channel();
    let (finished, after_answer) = mpsc::channel();
    *lane.shared.after_answer.lock().unwrap() = Some((ticket(4), finished));
    lane.submit(
        ticket(4),
        FullSource::Synthetic { seed: 1 },
        4,
        Box::new(move |image| {
            keep.send(image.unwrap()).unwrap();
            panic!("fixture panic after retaining the image");
        }),
        Box::new(|| true),
    )
    .unwrap();
    let image = retained.recv_timeout(WATCHDOG).unwrap();
    after_answer.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(4),
            bytes: 4
        }
    );
    assert_eq!(
        lane.submit(
            ticket(5),
            FullSource::Synthetic { seed: 1 },
            4,
            answer().0,
            Box::new(|| true)
        ),
        Err(FullBusy::Busy)
    );
    drop(image);
    assert_eq!(lane.state(), LaneState::Ready);
}
