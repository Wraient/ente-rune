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

/// A fetch backend whose file creation runs in a real blocking closure, gated
/// after the supervisor's `fence.begin()`. Retiring the job aborts the future
/// but not the started closure, exactly like production's `spawn_blocking`.
struct GatedBlockingFetch {
    dir: PathBuf,
    name: &'static str,
    create: bool,
    began: tokio::sync::mpsc::UnboundedSender<()>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
    done: tokio::sync::mpsc::UnboundedSender<()>,
    timeout: Duration,
}
impl FetchBackend for Arc<GatedBlockingFetch> {
    fn fetch(
        &self,
        _: Arc<Fence>,
        _: watch::Sender<FetchProgress>,
        reservation: Option<PlaintextReservation>,
    ) -> FetchFuture {
        let this = self.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let _ = this.began.send(());
                let release = this.release.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                // The watchdog is not a release: without the test's signal the
                // closure must not create the file, so a stalled test thread
                // cannot unblock it past the timeout.
                if release.recv_timeout(this.timeout).is_err() {
                    drop(release);
                    drop(reservation);
                    let _ = this.done.send(());
                    return Err(ViewerFailure::Transient);
                }
                drop(release);
                let path = this.dir.join(this.name);
                let result = if this.create {
                    match std::fs::write(&path, b"fixture") {
                        Ok(()) => FetchedFile::install(&path, reservation).map_err(|_| ViewerFailure::Transient),
                        Err(_) => {
                            drop(reservation);
                            Err(ViewerFailure::Transient)
                        }
                    }
                } else {
                    // A job retired before creating a file releases its slot here.
                    drop(reservation);
                    Err(ViewerFailure::Transient)
                };
                let _ = this.done.send(());
                result
            })
            .await
            .unwrap_or(Err(ViewerFailure::Transient))
        })
    }
}

fn bound_engine(events: Events, bound: usize) -> (crate::Engine, tokio::sync::mpsc::Receiver<crate::Command>) {
    let (commands, receiver) = tokio::sync::mpsc::channel(8);
    let engine = crate::Engine::fixture_with_bound(
        commands,
        events,
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        1,
        bound,
    );
    (engine, receiver)
}

fn bound_fetch(attempt: u64, deadline: Instant) -> crate::Command {
    crate::Command::Viewer(ViewerCommand::Fetch {
        ticket: ViewerTicket {
            generation: 1,
            attempt,
            file_id: 9,
        },
        deadline,
        reservation: None,
    })
}

fn dispatch_fetch(runner: &mut ViewerRunner, command: crate::Command, backend: Arc<GatedBlockingFetch>) {
    let crate::Command::Viewer(command) = command else {
        panic!("not a viewer command")
    };
    runner.execute(command, Some(Arc::new(backend)), 1);
}

fn plaintext_fixtures(dir: &std::path::Path, count: usize) -> anyhow::Result<Vec<FetchedFile>> {
    let mut leases = Vec::new();
    for i in 0..count {
        let path = dir.join(format!("fixture-{i}.viewer"));
        std::fs::write(&path, b"fixture")?;
        leases.push(FetchedFile::new(&path)?);
    }
    Ok(leases)
}

fn viewer_file_count(dir: &std::path::Path) -> std::io::Result<usize> {
    let mut count = 0;
    for entry in std::fs::read_dir(dir)? {
        if entry?.path().extension().is_some_and(|ext| ext == "viewer") {
            count += 1;
        }
    }
    Ok(count)
}

#[test]
fn retired_fetch_past_begin_cannot_exceed_the_plaintext_bound() {
    let output = crate::tests::isolated_case("viewer::tests::close::retired_fetch_past_begin_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "isolated child invoked by retired_fetch_past_begin_cannot_exceed_the_plaintext_bound"]
async fn retired_fetch_past_begin_child() -> anyhow::Result<()> {
    let mut h = Harness::new();
    let dir = h.dir.path().to_owned();
    let _fixtures = plaintext_fixtures(&dir, 3)?;
    let (engine, mut receiver) = bound_engine(h.runner.events.clone(), crate::send_refused::MAX_VIEWER_PLAINTEXT_FILES);
    // Park the cleanup worker: a retired fetch's file stays on disk while its
    // deletion is queued, so the count below sees the fifth file.
    let (release_cleanup, hold) = std::sync::mpsc::channel();
    let (entered, ready) = std::sync::mpsc::sync_channel(0);
    crate::viewer_execution::cleanup_hold(hold, entered);
    ready.recv_timeout(Duration::from_secs(5))?;

    let (began, mut began_rx) = tokio::sync::mpsc::unbounded_channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let (done, mut done_rx) = tokio::sync::mpsc::unbounded_channel();
    let first = Arc::new(GatedBlockingFetch {
        dir: dir.clone(),
        name: "first.viewer",
        create: true,
        began,
        release: Mutex::new(release_rx),
        done,
        timeout: Duration::from_secs(10),
    });
    engine.send(bound_fetch(1, h.deadline()))?;
    dispatch_fetch(&mut h.runner, receiver.try_recv()?, first);
    began_rx.recv().await.expect("fetch closure did not begin");

    // Retiring the job must not release its slot while the gated closure can
    // still create the file; only the closure exiting without install does.
    engine.send(crate::Command::Viewer(ViewerCommand::CancelFetch { attempt: 1 }))?;
    let crate::Command::Viewer(cancel) = receiver.try_recv()? else {
        panic!("not a viewer command")
    };
    h.runner.execute(cancel, None, 1);

    // The replacement arrives while the first closure is past `begin` but has
    // not created its file. Admission must already count the first fetch's
    // reservation, or both closures write a file.
    let (replacement_began, _) = tokio::sync::mpsc::unbounded_channel();
    let (replacement_release, replacement_release_rx) = std::sync::mpsc::channel();
    let (replacement_done, mut replacement_done_rx) = tokio::sync::mpsc::unbounded_channel();
    let replacement = Arc::new(GatedBlockingFetch {
        dir: dir.clone(),
        name: "replacement.viewer",
        create: true,
        began: replacement_began,
        release: Mutex::new(replacement_release_rx),
        done: replacement_done,
        timeout: Duration::from_secs(10),
    });
    let mut admitted = None;
    match engine.send(bound_fetch(2, h.deadline())) {
        Err(refused) => assert_eq!(refused.reason, crate::SendRefusal::ViewerPlaintextBound),
        Ok(()) => {
            // Without admission's reservation this replacement is admitted.
            // Drive it so the file count below observes the fifth file instead
            // of stopping at an earlier assertion.
            admitted = Some(receiver.try_recv()?);
        }
    }
    if let Some(command) = admitted {
        dispatch_fetch(&mut h.runner, command, replacement);
        replacement_release.send(())?;
        replacement_done_rx
            .recv()
            .await
            .expect("replacement closure did not finish");
    }

    release.send(())?;
    done_rx.recv().await.expect("fetch closure did not finish");
    let files = viewer_file_count(&dir)?;
    drop(release_cleanup);
    crate::viewer_execution::cleanup_checkpoint()?;
    assert_eq!(files, 4, "the plaintext bound admitted a fifth .viewer file");
    Ok(())
}

#[test]
fn retired_fetch_releases_its_plaintext_slot() {
    let output = crate::tests::isolated_case("viewer::tests::close::retired_fetch_releases_its_slot_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "isolated child invoked by retired_fetch_releases_its_plaintext_slot"]
async fn retired_fetch_releases_its_slot_child() -> anyhow::Result<()> {
    let mut h = Harness::new();
    let dir = h.dir.path().to_owned();
    let _fixtures = plaintext_fixtures(&dir, 3)?;
    let (engine, mut receiver) = bound_engine(h.runner.events.clone(), crate::send_refused::MAX_VIEWER_PLAINTEXT_FILES);
    let (began, mut began_rx) = tokio::sync::mpsc::unbounded_channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let (done, mut done_rx) = tokio::sync::mpsc::unbounded_channel();
    let backend = Arc::new(GatedBlockingFetch {
        dir,
        name: "retired.viewer",
        create: false,
        began,
        release: Mutex::new(release_rx),
        done,
        timeout: Duration::from_secs(10),
    });
    engine.send(bound_fetch(1, h.deadline()))?;
    dispatch_fetch(&mut h.runner, receiver.try_recv()?, backend);
    began_rx.recv().await.expect("fetch closure did not begin");

    engine.send(crate::Command::Viewer(ViewerCommand::CancelFetch { attempt: 1 }))?;
    let crate::Command::Viewer(cancel) = receiver.try_recv()? else {
        panic!("not a viewer command")
    };
    h.runner.execute(cancel, None, 1);
    release.send(())?;
    done_rx.recv().await.expect("fetch closure did not finish");
    assert_eq!(crate::viewer_execution::plaintext_files(), 3);
    engine
        .send(bound_fetch(2, h.deadline()))
        .expect("retired fetch retained its plaintext slot");
    Ok(())
}

#[test]
fn watchdog_timeout_does_not_release_the_fetch_fixture() {
    let output = crate::tests::isolated_case("viewer::tests::close::watchdog_timeout_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "isolated child invoked by watchdog_timeout_does_not_release_the_fetch_fixture"]
async fn watchdog_timeout_child() -> anyhow::Result<()> {
    // No release is ever sent: when the watchdog fires, the closure must exit
    // without creating its file instead of continuing past the gate.
    let dir = tempfile::tempdir()?;
    let (began, mut began_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_release, release_rx) = std::sync::mpsc::channel::<()>();
    let (done, mut done_rx) = tokio::sync::mpsc::unbounded_channel();
    let backend = Arc::new(GatedBlockingFetch {
        dir: dir.path().to_owned(),
        name: "watchdog.viewer",
        create: true,
        began,
        release: Mutex::new(release_rx),
        done,
        timeout: Duration::from_millis(100),
    });
    let clock = FakeClock::new();
    let fence = Fence::new(
        ViewerTicket {
            generation: 1,
            attempt: 1,
            file_id: 9,
        },
        clock.now() + Duration::from_secs(60),
        clock,
        Arc::new(|_| {}),
    );
    let (progress, _) = watch::channel(FetchProgress::Preparing);
    let pending = tokio::spawn(backend.fetch(fence, progress, None));
    began_rx.recv().await.expect("fetch closure did not begin");
    let result = tokio::time::timeout(Duration::from_secs(10), pending)
        .await
        .expect("watchdog fetch never answered")
        .expect("fetch task panicked");
    assert!(
        matches!(result, Err(ViewerFailure::Transient)),
        "watchdog timeout must fail the fetch, not create the file"
    );
    done_rx.recv().await.expect("fetch closure did not finish");
    assert!(
        !dir.path().join("watchdog.viewer").exists(),
        "watchdog timeout released the fetch fixture and created the file"
    );
    Ok(())
}

#[tokio::test]
async fn replaced_and_cancelled_timer_tasks_exit() {
    async fn exited(handle: tokio::task::AbortHandle) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !handle.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("obsolete timer task did not exit");
    }
    let mut h = Harness::new();
    // Re-arm while the first arm is still pending: the obsolete task must exit,
    // not linger until the (fake) deadline. Without the abort the old task
    // stays parked in `sleep_until` and this handle never finishes.
    h.command(ViewerCommand::WakeAt {
        deadline: h.deadline(),
        timer: 1,
    });
    let obsolete = h.runner.timer_task.as_ref().unwrap().abort_handle();
    assert!(!obsolete.is_finished(), "re-armed task already exited");
    h.command(ViewerCommand::WakeAt {
        deadline: h.deadline(),
        timer: 1,
    });
    exited(obsolete).await;
    // Cancelling a pending timer exits its task without queueing a wake.
    let pending = h.runner.timer_task.as_ref().unwrap().abort_handle();
    h.command(ViewerCommand::CancelWake { timer: 1 });
    exited(pending).await;
    assert!(lock(&h.runner.events.queue).is_empty());
    assert!(matches!(*lock(&h.runner.timer), TimerState::Idle));
    // Closing with a pending timer exits its task and drops queued wakes.
    h.command(ViewerCommand::WakeAt {
        deadline: h.deadline(),
        timer: 2,
    });
    let closing = h.runner.timer_task.as_ref().unwrap().abort_handle();
    h.command(ViewerCommand::Close);
    exited(closing).await;
    assert!(matches!(*lock(&h.runner.timer), TimerState::Idle));
    assert!(lock(&h.runner.events.queue).is_empty());
}

#[tokio::test]
async fn hung_fetch_progress_does_not_extend_absolute_deadline_and_silence() {
    let mut h = Harness::new();
    let fake = h.fake_holding_progress(0);
    h.fetch(1, fake.clone());
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .expect("fetch never entered");
    // Byte progress arrives at t+9, after most of the original deadline. A
    // supervisor that restarted its deadline on progress would now wait until
    // t+19, so the advance to t+10 below must still expire the original one.
    h.clock.advance_by(Duration::from_secs(9));
    fake.progress.notify_one();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let notified = h.wake.notified();
            if lock(&h.runner.events.queue).iter().any(|e| {
                matches!(
                    e,
                    Event::ViewerProgress {
                        progress: crate::FetchProgress::Downloading { .. },
                        ..
                    }
                )
            }) {
                break;
            }
            notified.await;
        }
    })
    .await
    .expect("late progress was not queued before the original deadline");
    h.clock.advance_by(Duration::from_secs(1));
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
    ));
    fake.release.notify_one();
    h.settled().await;
    for _ in 0..1000 {
        h.runner.fetch.as_ref().unwrap().fence.expire();
        h.command(ViewerCommand::CancelWake { timer: 88 });
    }
    assert!(
        !lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::Viewer(_)))
    );
    assert!(matches!(*lock(&h.runner.timer), TimerState::Idle));
}
