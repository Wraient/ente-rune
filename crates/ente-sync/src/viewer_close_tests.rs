//! Viewer close/retire/wake silence: a close must fence late fetch and decode
//! answers and drop queued wakes before the supervisor can publish.
use super::*;

#[tokio::test]
async fn close_reopen_fences_late_fetch_and_decode_answers() {
    let mut h = Harness::new();
    let fake = h.fake(0);
    h.fetch(1, fake.clone());
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .expect("fetch never entered");
    h.decode(1);
    let old = h.reply().await;
    let fetch_task = h.runner.fetch.as_ref().unwrap().task.abort_handle();
    h.command(ViewerCommand::Close);
    assert!(old.take().is_none());
    fake.release.notify_one();
    // The retired fetch must have exited: a Close that left it running lets the
    // released fetch queue Fetched here instead, and take() delivers it.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if fetch_task.is_finished() {
                break;
            }
            if lock(&h.runner.events.queue)
                .iter()
                .any(|e| matches!(e, Event::Viewer(_)))
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("retired fetch neither exited nor answered after reopen");
    let late: Option<ViewerReply> = {
        let queue = lock(&h.runner.events.queue);
        queue.iter().position(|e| matches!(e, Event::Viewer(_)))
    }
    .and_then(|i| match lock(&h.runner.events.queue).remove(i) {
        Some(Event::Viewer(reply)) => Some(reply),
        _ => unreachable!(),
    });
    assert!(
        late.and_then(ViewerReply::take).is_none(),
        "closed fetch published a late answer"
    );
    h.decode(2);
    let reply = h.reply().await;
    assert_eq!(reply.ticket().attempt, 2);
    assert!(matches!(reply.take(), Some(ViewerAnswer::Decoded(_))));
    h.settled().await;
}
#[tokio::test]
async fn rearm_cancel_and_close_drop_superseded_wakes() {
    async fn timer_exited(h: &Harness) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !h.runner.timer_task.as_ref().unwrap().is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("wake timer did not exit");
    }
    let mut h = Harness::new();
    h.command(ViewerCommand::WakeAt {
        deadline: h.deadline(),
        timer: 1,
    });
    h.clock.advance();
    timer_exited(&h).await;
    // The fired wake is queued; re-arming the same id without draining must
    // retire it instead of letting it match the new arm.
    assert!(
        lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::ViewerWake { timer: 1, .. }))
    );
    h.command(ViewerCommand::WakeAt {
        deadline: h.deadline(),
        timer: 1,
    });
    assert!(
        !lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::ViewerWake { .. })),
        "re-arm kept the superseded wake"
    );
    // The new arm still fires on its own deadline.
    h.clock.advance();
    timer_exited(&h).await;
    assert!(
        lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::ViewerWake { timer: 1, .. }))
    );
    // Cancelling drops the queued wake; closing drops them all.
    h.command(ViewerCommand::CancelWake { timer: 1 });
    assert!(
        lock(&h.runner.events.queue)
            .iter()
            .all(|e| !matches!(e, Event::ViewerWake { .. })),
        "cancel kept the retired wake"
    );
    h.command(ViewerCommand::WakeAt {
        deadline: h.deadline(),
        timer: 2,
    });
    h.clock.advance();
    timer_exited(&h).await;
    h.command(ViewerCommand::Close);
    assert!(
        lock(&h.runner.events.queue)
            .iter()
            .all(|e| !matches!(e, Event::ViewerWake { .. })),
        "close kept queued wakes"
    );
    assert!(matches!(*lock(&h.runner.timer), TimerState::Idle));
}
#[tokio::test]
async fn undrained_replies_do_not_retain_the_ended_engine_queue() {
    let mut h = Harness::new();
    let queue = Arc::downgrade(&h.runner.events.queue);
    h.decode(1);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let notified = h.wake.notified();
            if lock(&h.runner.events.queue)
                .iter()
                .any(|e| matches!(e, Event::Viewer(_)))
            {
                break;
            }
            notified.await;
        }
    })
    .await
    .unwrap();
    // Leave the reply undrained, like a consumer ending at window shutdown.
    h.command(ViewerCommand::Close);
    drop(h);
    assert!(
        queue.upgrade().is_none(),
        "reply -> fence -> notifier must not own its queue"
    );
}
#[tokio::test]
async fn close_after_deadline_before_expiry_poll_enqueues_no_terminal_reply() {
    let mut h = Harness::new();
    let fake = h.fake(0);
    h.fetch(1, fake.clone());
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .unwrap();
    h.clock.advance();
    // Current-thread runtime: no supervisor poll between advancing and Close.
    let fetch_task = h.runner.fetch.as_ref().unwrap().task.abort_handle();
    h.command(ViewerCommand::Close);
    // Wait for the retired supervisor to exit before asserting silence: a
    // no-op Close would let it observe the advanced clock and queue Deadline.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !fetch_task.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("retired fetch did not exit after close");
    assert!(
        !lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::Viewer(_)))
    );
}
