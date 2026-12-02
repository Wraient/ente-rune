use super::test_events;
use crate::*;

#[test]
fn stale_thumbnail_queued_before_newer_generation_is_not_drained() {
    let mut queue = VecDeque::from([
        Event::ThumbnailReady {
            id: 1,
            generation: 1,
            jpeg: vec![1],
        },
        Event::SyncDone(Counts {
            collections: 0,
            files: 0,
            trash: 0,
        }),
        Event::ThumbnailReady {
            id: 2,
            generation: 2,
            jpeg: vec![2],
        },
        Event::ThumbnailFailed {
            id: 3,
            generation: 1,
            message: "stale".into(),
        },
        Event::ThumbnailsOverloaded {
            generation: 1,
            ids: vec![4],
            overflowed: false,
        },
    ]);
    let drained = drain_current(&mut queue, 2);
    assert!(queue.is_empty());
    assert_eq!(drained.len(), 2);
    assert!(matches!(drained[1], Event::ThumbnailReady { id: 2, .. }));
}

#[test]
fn undrained_overload_notices_stay_bounded_and_say_when_they_overflowed() {
    let events = test_events();
    let overloaded = |generation, ids: Vec<i64>| Event::ThumbnailsOverloaded {
        generation,
        ids,
        overflowed: false,
    };
    events.push(overloaded(1, vec![1, 2]));
    // A newer generation replaces the stale notice; repeats of one id are listed once.
    events.push(overloaded(2, vec![3, 3, 4]));
    events.push(overloaded(2, vec![4, 5]));
    let notice = |events: &Events| -> Vec<(u64, usize, bool)> {
        lock(&events.queue)
            .iter()
            .filter_map(|e| match e {
                Event::ThumbnailsOverloaded {
                    generation,
                    ids,
                    overflowed,
                } => Some((*generation, ids.len(), *overflowed)),
                _ => None,
            })
            .collect()
    };
    assert_eq!(notice(&events), [(2, 3, false)]);
    // The UI does not drain while thousands more are rejected: the list stays capped.
    for chunk in 0..20 {
        events.push(overloaded(2, (chunk * 300..chunk * 300 + 300).collect()));
    }
    assert_eq!(notice(&events), [(2, engine::MAX_PENDING, true)]);
}

#[test]
fn operation_display_preserves_subsystem_names() {
    assert_eq!(Operation::Engine.to_string(), "engine");
    assert_eq!(Operation::ResumeReplica.to_string(), "resume replica");
    assert_eq!(Operation::SyncWorker.to_string(), "sync worker");
    assert_eq!(Operation::Timeline.to_string(), "timeline");
    assert_eq!(Operation::LogoutStorage.to_string(), "logout storage");
}

#[test]
fn cancel_thumbnails_advances_generation_even_when_command_queue_is_full() {
    let (commands, _rx) = mpsc::channel(1);
    let events = test_events();
    events.push(Event::ThumbnailReady {
        id: 7,
        generation: 1,
        jpeg: vec![1],
    });
    let engine = Engine {
        commands,
        events,
        generation: Arc::new(AtomicU64::new(1)),
        worker_generation: 1,
        stop: None,
        thread: None,
    };
    engine
        .send(Command::Sync)
        .expect("first command fills capacity-1 queue");
    assert!(
        engine
            .send(Command::CancelThumbnails {
                ids: vec![7],
                generation: 2
            })
            .is_err(),
        "queue is full"
    );
    assert_eq!(engine.generation.load(Ordering::Acquire), 2);
    assert!(
        engine.drain_events().is_empty(),
        "stale gen-1 answer must be dropped even when CancelThumbnails hit a full queue"
    );
}

#[test]
fn drain_events_reads_generation_while_holding_event_queue_lock() {
    let (commands, _rx) = mpsc::channel(4);
    let events = test_events();
    events.push(Event::ThumbnailReady {
        id: 1,
        generation: 1,
        jpeg: vec![1],
    });
    let engine = Engine {
        commands,
        events,
        generation: Arc::new(AtomicU64::new(1)),
        worker_generation: 1,
        stop: None,
        thread: None,
    };
    let drained = engine.drain_events_with(|| {
        // Concurrent publish of generation 2 right as drain_events acquires the queue lock.
        engine.generation.fetch_max(2, Ordering::AcqRel);
        engine.events.push(Event::ThumbnailReady {
            id: 2,
            generation: 2,
            jpeg: vec![2],
        });
    });
    assert!(
        matches!(
            drained.as_slice(),
            [Event::ThumbnailReady {
                id: 2,
                generation: 2,
                ..
            }]
        ),
        "gen-2 thumbnail pushed before queue lock acquisition must not be dropped as stale: {drained:?}"
    );
}

#[test]
fn failed_request_thumbnails_send_preserves_current_generation() {
    let (commands, _rx) = mpsc::channel(1);
    let events = test_events();
    events.push(Event::ThumbnailReady {
        id: 7,
        generation: 1,
        jpeg: vec![1],
    });
    let engine = Engine {
        commands,
        events,
        generation: Arc::new(AtomicU64::new(1)),
        worker_generation: 1,
        stop: None,
        thread: None,
    };
    engine
        .send(Command::Sync)
        .expect("first command fills capacity-1 queue");
    assert!(
        engine
            .send(Command::RequestThumbnails {
                ids: vec![8],
                priority: 1,
                generation: 2,
            })
            .is_err(),
        "queue is full"
    );
    assert_eq!(engine.generation.load(Ordering::Acquire), 1);
    let drained = engine.drain_events();
    assert!(
        matches!(
            drained.as_slice(),
            [Event::ThumbnailReady {
                id: 7,
                generation: 1,
                ..
            }]
        ),
        "failed RequestThumbnails(2) must not drop gen-1 answers: {drained:?}"
    );
}

#[test]
fn auth_answers_are_protected_bounded_and_filtered_by_worker_generation() {
    let events = Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| ()),
        drained: Arc::new(Notify::new()),
    };
    let (commands, mut receiver) = mpsc::channel(32);
    let engine = Engine {
        commands,
        events: events.clone(),
        generation: Arc::new(AtomicU64::new(0)),
        worker_generation: 7,
        stop: None,
        thread: None,
    };
    for attempt in 1..=16 {
        events.push(Event::AuthResult {
            ticket: AuthTicket { generation: 7, attempt },
            outcome: AuthOutcome::PasskeyPending,
        });
    }
    for _ in 0..100 {
        events.push(Event::Timeline(Vec::new()));
    }
    assert_eq!(
        lock(&events.queue)
            .iter()
            .filter(|e| matches!(e, Event::AuthResult { .. }))
            .count(),
        16
    );
    assert!(
        engine
            .send(Command::Auth {
                ticket: AuthTicket {
                    generation: 7,
                    attempt: 17
                },
                deadline: tokio::time::Instant::now(),
                command: AuthCommand::Resend
            })
            .is_err()
    );
    assert!(receiver.try_recv().is_err());
    events.push(Event::AuthResult {
        ticket: AuthTicket {
            generation: 6,
            attempt: 99,
        },
        outcome: AuthOutcome::PasskeyPending,
    });
    let drained = engine.drain_events();
    assert_eq!(
        drained.iter().filter(|e| matches!(e, Event::AuthResult { .. })).count(),
        16
    );
    assert!(
        engine
            .send(Command::Auth {
                ticket: AuthTicket {
                    generation: 7,
                    attempt: 17
                },
                deadline: tokio::time::Instant::now(),
                command: AuthCommand::Resend
            })
            .is_ok()
    );
}

#[test]
fn oversized_auth_allocations_are_rejected_before_enqueue() {
    let (commands, mut rx) = mpsc::channel(32);
    let engine = Engine {
        commands,
        events: test_events(),
        generation: Arc::new(AtomicU64::new(0)),
        worker_generation: 1,
        stop: None,
        thread: None,
    };
    let large = || zeroize::Zeroizing::new("x".repeat(MAX_AUTH_PAYLOAD_BYTES + 1));
    for command in [
        AuthCommand::LoginStart {
            email: "x".repeat(MAX_AUTH_PAYLOAD_BYTES + 1),
        },
        AuthCommand::Password(large()),
        AuthCommand::Code(large()),
        AuthCommand::PasskeyDeepLink(large()),
        AuthCommand::Recovery(large()),
    ] {
        assert!(
            engine
                .send(Command::Auth {
                    ticket: AuthTicket {
                        generation: 1,
                        attempt: 1
                    },
                    deadline: tokio::time::Instant::now(),
                    command
                })
                .is_err()
        );
        assert!(rx.try_recv().is_err());
    }
    // Retained capacity, not just current length, counts against the byte budget.
    assert!(
        engine
            .send(Command::Auth {
                ticket: AuthTicket {
                    generation: 1,
                    attempt: 1
                },
                deadline: tokio::time::Instant::now(),
                command: AuthCommand::Password(zeroize::Zeroizing::new(String::with_capacity(
                    MAX_AUTH_PAYLOAD_BYTES + 1
                )))
            })
            .is_err()
    );
    assert!(
        engine
            .send(Command::Auth {
                ticket: AuthTicket {
                    generation: 1,
                    attempt: 1
                },
                deadline: tokio::time::Instant::now(),
                command: AuthCommand::Password(zeroize::Zeroizing::new("x".repeat(MAX_AUTH_PAYLOAD_BYTES)))
            })
            .is_ok()
    );
    assert!(rx.try_recv().is_ok());
}
