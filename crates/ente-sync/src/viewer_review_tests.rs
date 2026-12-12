//! Offline review regressions through the production runner and blocking backend.
use super::*;

fn client() -> Arc<Client> {
    Arc::new(Client {
        session: ente_core::Session::new(
            ente_core::http::ApiConfig::new("https://test.invalid".into()),
            7,
            ente_core::crypto::Key::generate(),
            ente_core::crypto::Key::generate(),
            ente_core::crypto::SecretKey::try_from_slice(&[4; 32]).unwrap(),
        )
        .unwrap(),
        thumbnails: ente_core::http::Api::new(
            ente_core::http::Http::new().unwrap(),
            ente_core::http::ApiConfig::new("https://test.invalid".into()),
        ),
        production: false,
        verifier: Default::default(),
        token: ente_core::crypto::SecretString::new("test-token".into()),
    })
}
async fn finished(task: &tokio::task::AbortHandle) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !task.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn duplicate_live_fetch_and_decode_have_one_terminal_answer() {
    let mut h = Harness::new();
    let fake = h.fake(0);
    h.fetch(1, fake.clone());
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .unwrap();
    for _ in 0..1000 {
        h.fetch(1, fake.clone());
    }
    assert!(
        !lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::Viewer(_)))
    );
    fake.release.notify_one();
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Fetched(_))));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    h.decode(2);
    let reply = h.reply().await; // Handoff is still a live ticket.
    for _ in 0..1000 {
        h.decode(2);
    }
    assert!(
        !lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::Viewer(_)))
    );
    assert!(matches!(reply.take(), Some(ViewerAnswer::Decoded(_))));
    h.settled().await;
}

#[tokio::test]
async fn identity_admission_rejects_zero_replay_foreign_and_minimum_floor() {
    let mut h = Harness::new();
    let fake = h.fake(0);
    fake.release.notify_one();
    for attempt in [0, 0] {
        h.fetch(attempt, fake.clone());
        assert!(matches!(
            h.reply().await.take(),
            Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
        ));
    }
    let mut wrong = h.ticket(100);
    wrong.generation = 99;
    h.runner.execute(
        ViewerCommand::Fetch {
            ticket: wrong,
            deadline: h.deadline(),
            reservation: None,
        },
        Some(Arc::new(fake.clone())),
        1,
    );
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    h.fetch(1, fake.clone());
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .unwrap();
    fake.release.notify_one();
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Fetched(_))));
    h.fetch(1, fake.clone()); // Delivered identities cannot be replayed.
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    h.command(ViewerCommand::DecodeGeneration(5));
    h.command(ViewerCommand::DecodeGeneration(1)); // The floor cannot move backwards.
    h.fetch(4, fake.clone());
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    h.decode(4);
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    h.decode(5);
    let live = h.reply().await;
    h.command(ViewerCommand::DecodeGeneration(6));
    assert!(live.take().is_none());
    assert_eq!(h.runner.lane().state(), LaneState::Ready);
    h.decode(5);
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    h.decode(6);
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Decoded(_))));
    h.settled().await;
}

#[test]
fn retired_fetches_bound_queued_blocking_captures() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(2)
        .build()
        .unwrap();
    rt.block_on(async {
        let mut h = Harness::new();
        let session = client();
        let store = Arc::new(Mutex::new(ente_store::Store::memory().unwrap()));
        let mut releases = vec![];
        let mut blockers = vec![];
        for _ in 0..2 {
            let (release, blocked) = mpsc::channel();
            let (entered, during) = oneshot::channel();
            blockers.push(tokio::task::spawn_blocking(move || {
                entered.send(()).unwrap();
                blocked.recv().unwrap();
            }));
            tokio::time::timeout(Duration::from_secs(10), during)
                .await
                .unwrap()
                .unwrap();
            releases.push(release);
        }
        for attempt in 1..=1000 {
            h.runner.command(
                ViewerCommand::Fetch {
                    ticket: h.ticket(attempt),
                    deadline: h.deadline(),
                    reservation: None,
                },
                Some(session.clone()),
                store.clone(),
                h.dir.path().into(),
                "https://test.invalid",
                1,
            );
            let fence = h.runner.fetch.as_ref().unwrap().fence.clone();
            let original = h.runner.fetch.as_ref().unwrap().task.abort_handle();
            if attempt == 1 {
                tokio::time::timeout(Duration::from_secs(10), fence.fetch_queued.notified())
                    .await
                    .unwrap();
            } else {
                tokio::time::timeout(Duration::from_secs(10), fence.fetch_waiting.notified())
                    .await
                    .unwrap();
            }
            h.command(ViewerCommand::CancelFetch { attempt });
            finished(&original).await;
            assert_eq!(h.runner.fetch_blocking.available_permits(), 0);
            assert!(
                Arc::strong_count(&session) <= 2,
                "queued closures retained extra sessions"
            );
        }
        // A waiter still answers its own deadline without adding another closure.
        h.runner.command(
            ViewerCommand::Fetch {
                ticket: h.ticket(1001),
                deadline: h.deadline(),
                reservation: None,
            },
            Some(session.clone()),
            store,
            h.dir.path().into(),
            "https://test.invalid",
            1,
        );
        let fence = h.runner.fetch.as_ref().unwrap().fence.clone();
        tokio::time::timeout(Duration::from_secs(10), fence.fetch_waiting.notified())
            .await
            .unwrap();
        h.clock.advance();
        assert!(matches!(
            h.reply().await.take(),
            Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
        ));
        h.settled().await;
        for release in releases {
            release.send(()).unwrap();
        }
        for blocker in blockers {
            blocker.await.unwrap();
        }
        // Wait for the retired fetch closure to release the permit it carried:
        // a trailing no-op is not a barrier when two workers share the pool.
        tokio::time::timeout(Duration::from_secs(10), async {
            while h.runner.fetch_blocking.available_permits() != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("retired fetch did not release its permit");
        assert_eq!(h.runner.fetch_blocking.available_permits(), 1);
    });
}

struct EarlyClock {
    clock: Arc<FakeClock>,
    calls: AtomicUsize,
    waiting: Notify,
}
impl Clock for EarlyClock {
    fn now(&self) -> Instant {
        self.clock.now()
    }
    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Box::pin(async {});
        }
        self.waiting.notify_one();
        self.clock.sleep_until(deadline)
    }
}
#[tokio::test]
async fn early_clock_completion_keeps_the_wake_armed() {
    let mut h = Harness::new();
    let early = Arc::new(EarlyClock {
        clock: h.clock.clone(),
        calls: AtomicUsize::new(0),
        waiting: Notify::new(),
    });
    h.runner.clock = early.clone();
    h.command(ViewerCommand::WakeAt {
        deadline: h.deadline(),
        timer: 9,
    });
    tokio::time::timeout(Duration::from_secs(10), early.waiting.notified())
        .await
        .unwrap();
    assert!(matches!(*lock(&h.runner.timer), TimerState::Armed { timer: 9, .. }));
    assert!(lock(&h.runner.events.queue).is_empty());
    h.clock.advance();
    let original = h.runner.timer_task.as_ref().unwrap().abort_handle();
    finished(&original).await;
    assert!(matches!(
        lock(&h.runner.events.queue).pop_front(),
        Some(Event::ViewerWake { timer: 9, .. })
    ));
    for _ in 0..1000 {
        h.command(ViewerCommand::CancelWake { timer: 9 });
    }
    assert!(matches!(*lock(&h.runner.timer), TimerState::Idle));
}

#[tokio::test]
async fn early_clock_expiry_keeps_fetch_armed() {
    let mut h = Harness::new();
    let early = Arc::new(EarlyClock {
        clock: h.clock.clone(),
        calls: AtomicUsize::new(0),
        waiting: Notify::new(),
    });
    h.runner.clock = early;
    let fake = h.fake(0);
    h.fetch(1, fake.clone());
    // The supervisor entered the backend even though its first clock wake
    // resolved early; a one-shot wait would already have queued Deadline.
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .expect("fetch never entered");
    assert!(
        !lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::Viewer(_))),
        "early clock wake expired the fetch before its release"
    );
    fake.release.notify_one();
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Fetched(_))));
    h.settled().await;
}

#[tokio::test]
async fn early_clock_expiry_keeps_decode_armed() {
    let mut h = Harness::new();
    let early = Arc::new(EarlyClock {
        clock: h.clock.clone(),
        calls: AtomicUsize::new(0),
        waiting: Notify::new(),
    });
    h.runner.clock = early;
    // A one-shot wait resolves on the first early wake and retires the lane
    // with a Deadline failure instead of decoding.
    h.decode(3);
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Decoded(_))));
    h.settled().await;
}

#[tokio::test]
async fn early_clock_advance_expires_blocked_fetch() {
    let mut h = Harness::new();
    let early = Arc::new(EarlyClock {
        clock: h.clock.clone(),
        calls: AtomicUsize::new(0),
        waiting: Notify::new(),
    });
    h.runner.clock = early.clone();
    let fake = h.fake(0);
    h.fetch(1, fake.clone());
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .expect("fetch never entered");
    // The supervisor re-armed after the early wake; keep the backend blocked.
    tokio::time::timeout(Duration::from_secs(10), early.waiting.notified())
        .await
        .expect("fetch did not re-arm its deadline wait");
    h.clock.advance();
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
    ));
    drop(fake);
    h.settled().await;
}

#[tokio::test]
async fn early_clock_advance_expires_blocked_decode() {
    let mut h = Harness::new();
    let early = Arc::new(EarlyClock {
        clock: h.clock.clone(),
        calls: AtomicUsize::new(0),
        waiting: Notify::new(),
    });
    h.runner.clock = early.clone();
    let (release, blocked) = mpsc::sync_channel(0);
    let (entered, mut during) = tokio::sync::mpsc::unbounded_channel();
    let a = h.runner.available().clone();
    h.install_lane(Arc::new(
        FullDecodeLane::with_decoder(Arc::new(move || a.notify_waiters()), move |_, _| {
            entered.send(()).unwrap();
            blocked.recv().unwrap();
            Ok(Rgba {
                width: 1,
                height: 1,
                pixels: vec![0; 4],
            })
        })
        .unwrap(),
    ));
    h.decode(1);
    tokio::time::timeout(Duration::from_secs(10), during.recv())
        .await
        .expect("decoder never blocked")
        .unwrap();
    // The supervisor re-armed after the early wake; keep the decoder blocked.
    tokio::time::timeout(Duration::from_secs(10), early.waiting.notified())
        .await
        .expect("decode did not re-arm its deadline wait");
    h.clock.advance();
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
    ));
    let notification = h.runner.available().clone();
    let notified = notification.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), notified)
        .await
        .expect("decoder never released capacity");
    assert_eq!(h.runner.lane().state(), LaneState::Ready);
}

// Run global ownership probes alone: unrelated unit fixtures initialize the same static.
#[test]
fn process_decode_lane_survives_engine_replacement() {
    let output = crate::tests::isolated_case("viewer::tests::review::process_decode_lane_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
#[test]
#[ignore = "isolated child invoked by process_decode_lane_survives_engine_replacement"]
fn process_decode_lane_child() {
    // Setup is runtime-independent: channels, tempdirs, events and the fake
    // clock outlive any single runtime below.
    let wake = Arc::new(Notify::new());
    let w = wake.clone();
    let events = Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(move || w.notify_one()),
        drained: Arc::new(Notify::new()),
    };
    let clock = FakeClock::new();
    let source = tempfile::tempdir().unwrap();
    let path = source.path().join("live.viewer");
    std::fs::write(&path, b"fixture").unwrap();
    let (release, blocked) = mpsc::channel();
    let (entered, mut during) = tokio::sync::mpsc::unbounded_channel();
    // Runtime 1 owns the first engine: decode, then close while the decoder
    // thread still holds the lease open.
    let rt1 = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let old_lane = rt1.block_on(async {
        let first = ViewerRunner::with_lane(events.clone(), clock.clone(), move |lane_wake| {
            FullDecodeLane::with_decoder(lane_wake, move |input, _| {
                let FullSource::Path(path) = input else {
                    panic!("expected path")
                };
                let input = std::fs::File::open(path).unwrap();
                entered.send(()).unwrap();
                blocked.recv().unwrap();
                drop(input);
                Ok(Rgba {
                    width: 1,
                    height: 1,
                    pixels: vec![0; 4],
                })
            })
        });
        let mut h = Harness {
            runner: first,
            clock: clock.clone(),
            wake: wake.clone(),
            dir: tempfile::tempdir().unwrap(),
            next_plaintext: AtomicU64::new(0),
        };
        let old_lane = Arc::downgrade(h.runner.lane());
        h.command(ViewerCommand::Decode {
            ticket: h.ticket(1),
            deadline: h.deadline(),
            max_bytes: 4,
            source: DecodeSource::Fetched(FetchedFile::new(&path).unwrap()),
        });
        tokio::time::timeout(Duration::from_secs(10), during.recv())
            .await
            .unwrap()
            .unwrap();
        h.command(ViewerCommand::Close);
        drop(h);
        old_lane
    });
    // The first runtime is gone while the decoder is still blocked: this is
    // the real teardown the single-runtime version never reproduced.
    drop(rt1);
    // A weak probe proves the process registry still owns the lane after the
    // first runtime and engine are gone; drop the upgraded Arc before building
    // the replacement runner so this test does not keep it alive itself.
    let lane_identity = old_lane.upgrade().expect("process lane dropped with first runtime");
    let lane_ptr = Arc::as_ptr(&lane_identity);
    drop(lane_identity);
    let rt2 = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt2.block_on(async {
        let second = ViewerRunner::new(events, clock.clone());
        assert_eq!(
            Arc::as_ptr(second.lane()),
            lane_ptr,
            "engine restart replaced process lane"
        );
        assert!(matches!(second.lane().state(), LaneState::Wedged { .. }));
        let mut h = Harness {
            runner: second,
            clock,
            wake,
            dir: tempfile::tempdir().unwrap(),
            next_plaintext: AtomicU64::new(0),
        };
        h.decode(2);
        assert!(matches!(
            h.reply().await.take(),
            Some(ViewerAnswer::Failed(ViewerFailure::Decoder(FullBusy::Wedged)))
        ));
        crate::media::clear_full_staging(source.path()).unwrap();
        assert!(path.exists(), "new startup deleted old worker's lease");
        let notification = h.runner.available().clone();
        let available = notification.notified();
        tokio::pin!(available);
        available.as_mut().enable();
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), available).await.unwrap();
        assert_eq!(h.runner.lane().state(), LaneState::Ready);
    });
}

#[tokio::test]
async fn progress_is_coalesced_per_ticket_and_reply_cap_refuses_only_new_work() {
    let h = Harness::new();
    for loaded in 0..1000 {
        for attempt in [1, 2] {
            h.runner.events.push(Event::ViewerProgress {
                ticket: h.ticket(attempt),
                progress: FetchProgress::Downloading { loaded, total: None },
            });
        }
    }
    assert_eq!(lock(&h.runner.events.queue).len(), 2);
    assert!(lock(&h.runner.events.queue).iter().all(|e| matches!(
        e,
        Event::ViewerProgress {
            progress: FetchProgress::Downloading { loaded: 999, .. },
            ..
        }
    )));
    lock(&h.runner.events.queue).clear();
    let (commands, mut receiver) = tokio::sync::mpsc::channel(32);
    let engine = crate::Engine::fixture_with_bound(commands, h.runner.events.clone(), 1, usize::MAX);
    for attempt in 1..=3 {
        h.runner
            .fence(h.ticket(attempt), h.deadline())
            .complete(ViewerAnswer::Failed(ViewerFailure::Permanent));
    }
    // Three undrained replies still admit new work: a gate that refuses at one
    // queued reply would fail here.
    engine
        .send(crate::Command::Viewer(ViewerCommand::Fetch {
            ticket: h.ticket(5),
            deadline: h.deadline(),
            reservation: None,
        }))
        .expect("fetch refused with only three undrained replies");
    assert!(receiver.try_recv().is_ok());
    engine
        .send(crate::Command::Viewer(ViewerCommand::Decode {
            ticket: h.ticket(6),
            deadline: h.deadline(),
            max_bytes: 4,
            source: DecodeSource::Synthetic { seed: 1 },
        }))
        .expect("decode refused with only three undrained replies");
    assert!(receiver.try_recv().is_ok());
    h.runner
        .fence(h.ticket(4), h.deadline())
        .complete(ViewerAnswer::Failed(ViewerFailure::Permanent));
    // The fourth undrained reply closes the gate for new work only.
    assert_eq!(
        engine
            .send(crate::Command::Viewer(ViewerCommand::Fetch {
                ticket: h.ticket(5),
                deadline: h.deadline(),
                reservation: None,
            }))
            .unwrap_err()
            .reason,
        crate::SendRefusal::ViewerRepliesUndrained
    );
    assert_eq!(
        engine
            .send(crate::Command::Viewer(ViewerCommand::Decode {
                ticket: h.ticket(5),
                deadline: h.deadline(),
                max_bytes: 4,
                source: DecodeSource::Synthetic { seed: 1 }
            }))
            .unwrap_err()
            .reason,
        crate::SendRefusal::ViewerRepliesUndrained
    );
    assert!(
        engine
            .send(crate::Command::Viewer(ViewerCommand::CancelFetch { attempt: 4 }))
            .is_ok()
    );
    assert!(receiver.try_recv().is_ok());
    engine.drain_events();
    assert!(
        engine
            .send(crate::Command::Viewer(ViewerCommand::Fetch {
                ticket: h.ticket(5),
                deadline: h.deadline(),
                reservation: None,
            }))
            .is_ok()
    );
}

#[tokio::test]
async fn envelope_lookup_failure_is_retryable() {
    let mut h = Harness::new();
    let db = h.dir.path().join("broken.sqlite3");
    let mut store = ente_store::Store::open(&db).unwrap();
    store
        .apply_collections(
            &[(
                1,
                Some(ente_store::Collection {
                    id: 1,
                    name: "Album".into(),
                    kind: "album".into(),
                    visibility: "visible".into(),
                    remote_json: "{}".into(),
                }),
            )],
            &[],
            1,
        )
        .unwrap();
    store
        .apply_files(
            1,
            &[ente_store::FileChange {
                id: 9,
                file: Some(ente_store::File {
                    owner_id: 0,
                    id: 9,
                    title: "fixture".into(),
                    creation_time: 1,
                    kind: "image".into(),
                    width: None,
                    height: None,
                    visibility: "visible".into(),
                }),
                remote_json: "{}".into(),
            }],
            &[],
            2,
        )
        .unwrap();
    // Visibility remains readable; only the envelope SELECT now raises SQLite's
    // no-such-column error, before any network request or plaintext creation.
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("ALTER TABLE memberships RENAME COLUMN remote_json TO inaccessible_json")
        .unwrap();
    assert!(store.is_visible(9).unwrap());
    assert!(store.file_envelope(9).is_err());
    let store = Arc::new(Mutex::new(store));
    h.runner.command(
        ViewerCommand::Fetch {
            ticket: h.ticket(1),
            deadline: h.deadline(),
            reservation: None,
        },
        Some(client()),
        store,
        h.dir.path().into(),
        "https://test.invalid",
        1,
    );
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Transient))
    ));
    h.settled().await;
}

#[tokio::test]
async fn decode_admission_rejects_zero_foreign_and_delivered_replay() {
    let mut h = Harness::new();
    h.decode(0);
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    let mut ticket = h.ticket(100);
    ticket.generation = 99;
    h.command(ViewerCommand::Decode {
        ticket,
        deadline: h.deadline(),
        max_bytes: 4,
        source: DecodeSource::Synthetic { seed: 1 },
    });
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    h.decode(1);
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Decoded(_))));
    h.decode(1);
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    h.decode(2);
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Decoded(_))));
    h.settled().await;
}
