use super::test_events;
use crate::*;

fn owner() -> ThumbOwner {
    ThumbOwner::test(1)
}

#[test]
fn stale_thumbnail_queued_before_newer_generation_is_not_drained() {
    let mut queue = VecDeque::from([
        Event::ThumbnailReady {
            id: 1,
            generation: 1,
            token: 10,
            jpeg: vec![1],
            owner: owner(),
        },
        Event::SyncDone(Counts {
            collections: 0,
            files: 0,
            trash: 0,
        }),
        Event::ThumbnailReady {
            id: 2,
            generation: 2,
            token: 20,
            jpeg: vec![2],
            owner: owner(),
        },
        Event::ThumbnailFailed {
            id: 3,
            generation: 1,
            token: 30,
            message: "stale".into(),
            owner: owner(),
        },
        Event::ThumbnailsOverloaded {
            generation: 1,
            requests: vec![ThumbRequest { id: 4, token: 40 }],
            overflowed: false,
            watermark: 40,
            owner: owner(),
        },
    ]);
    // Only this owner's fence applies; another owner's fence is independent.
    let albums = ThumbOwner::test(2);
    let fenced = std::collections::HashMap::from([(owner(), 2), (albums, 1)]);
    queue.push_back(Event::ThumbnailReady {
        id: 5,
        generation: 1,
        token: 50,
        jpeg: vec![5],
        owner: albums,
    });
    let drained = drain_current(&mut queue, &fenced);
    assert!(queue.is_empty());
    assert_eq!(drained.len(), 3);
    assert!(matches!(drained[1], Event::ThumbnailReady { id: 2, .. }));
    assert!(matches!(drained[2], Event::ThumbnailReady { id: 5, .. }));
}

#[test]
fn undrained_overload_notices_stay_bounded_and_say_when_they_overflowed() {
    let events = test_events();
    let overloaded = |generation, ids: Vec<i64>| {
        // Each batch covers its own tokens; the merge extends the range only for
        // truncated batches and tokens the merge cap itself drops.
        let watermark = ids.iter().map(|&id| id as u64).max().unwrap_or(0);
        Event::ThumbnailsOverloaded {
            generation,
            requests: ids
                .into_iter()
                .map(|id| ThumbRequest { id, token: id as u64 })
                .collect(),
            overflowed: false,
            watermark,
            owner: owner(),
        }
    };
    events.push(overloaded(1, vec![1, 2]));
    // A newer generation replaces the stale notice; repeats of one request are listed once.
    events.push(overloaded(2, vec![3, 3, 4]));
    events.push(overloaded(2, vec![4, 5]));
    let notice = |events: &Events| -> Vec<(u64, usize, bool, u64)> {
        lock(&events.queue)
            .iter()
            .filter_map(|e| match e {
                Event::ThumbnailsOverloaded {
                    generation,
                    requests,
                    overflowed,
                    watermark,
                    ..
                } => Some((*generation, requests.len(), *overflowed, *watermark)),
                _ => None,
            })
            .collect()
    };
    assert_eq!(notice(&events), [(2, 3, false, 4)]);
    // The UI does not drain while thousands more are rejected: the list stays capped.
    for chunk in 0..20 {
        events.push(overloaded(2, (chunk * 300..chunk * 300 + 300).collect()));
    }
    assert_eq!(notice(&events), [(2, engine::MAX_PENDING, true, 19 * 300 + 299)]);
    // A later complete batch that fits the cap lists every token it rejects, so merging
    // it extends nothing — but tokens the merge cap itself drops were rejected and are
    // now unlisted, so they join the covered range like a truncated batch's omissions.
    events.push(overloaded(2, vec![7000]));
    assert_eq!(notice(&events), [(2, engine::MAX_PENDING, true, 7000)]);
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
fn newer_generation_cancel_still_fences_stale_answers_when_queue_is_full() {
    // Only the Clear path bumps a consumer's generation; its cancel carries the newer
    // generation and fences via the per-owner entry even when the command itself is
    // dropped. Another consumer's fence is untouched.
    let (commands, _rx) = mpsc::channel(1);
    let events = test_events();
    events.push(Event::ThumbnailReady {
        id: 7,
        generation: 1,
        token: 70,
        jpeg: vec![1],
        owner: owner(),
    });
    let engine = Engine::fixture(commands, events, Arc::new(AtomicU64::new(1)), 1);
    engine
        .send(Command::Sync)
        .expect("first command fills capacity-1 queue");
    assert!(
        engine
            .send(Command::CancelThumbnails {
                requests: vec![crate::ThumbRequest { id: 7, token: 70 }],
                generation: 2,
                owner: owner(),
            })
            .is_err(),
        "queue is full"
    );
    assert_eq!(engine.handle().thumbnail_generation(owner()), 2);
    assert_eq!(engine.handle().thumbnail_generation(ThumbOwner::test(2)), 0);
    assert!(
        engine.drain_events().is_empty(),
        "stale gen-1 answer must be dropped even when the newer-generation CancelThumbnails hit a full queue"
    );
}

#[test]
fn failed_same_generation_cancel_preserves_current_generation() {
    // Window-change cancels carry the current generation, so a dropped one must not move
    // the fence: the orphaned answer still drains (generation matches) and the gallery
    // ignores it by per-attempt token.
    let (commands, _rx) = mpsc::channel(1);
    let events = test_events();
    events.push(Event::ThumbnailReady {
        id: 7,
        generation: 1,
        token: 70,
        jpeg: vec![1],
        owner: owner(),
    });
    let engine = Engine::fixture(commands, events, Arc::new(AtomicU64::new(1)), 1);
    engine
        .send(Command::Sync)
        .expect("first command fills capacity-1 queue");
    assert!(
        engine
            .send(Command::CancelThumbnails {
                requests: vec![crate::ThumbRequest { id: 7, token: 70 }],
                generation: 1,
                owner: owner(),
            })
            .is_err(),
        "queue is full"
    );
    assert_eq!(engine.handle().thumbnail_generation(owner()), 1);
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
        "same-generation orphan must still drain for token-keyed ignoring downstream: {drained:?}"
    );
}

#[test]
fn drain_events_reads_generation_while_holding_event_queue_lock() {
    let (commands, _rx) = mpsc::channel(4);
    let events = test_events();
    events.push(Event::ThumbnailReady {
        id: 1,
        generation: 1,
        token: 10,
        jpeg: vec![1],
        owner: owner(),
    });
    let engine = Engine::fixture(commands, events, Arc::new(AtomicU64::new(1)), 1);
    let drained = engine.drain_events_with(|| {
        // Concurrent fence to generation 2 right as drain_events acquires the queue lock.
        engine
            .handle()
            .send(Command::CancelThumbnails {
                requests: vec![],
                generation: 2,
                owner: owner(),
            })
            .expect("queue has room");
        engine.core().events.push(Event::ThumbnailReady {
            id: 2,
            generation: 2,
            token: 20,
            jpeg: vec![2],
            owner: owner(),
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
        token: 70,
        jpeg: vec![1],
        owner: owner(),
    });
    let engine = Engine::fixture(commands, events, Arc::new(AtomicU64::new(1)), 1);
    // Seed this owner's fence first (an admitted send): the failed newer send below
    // must not move it.
    engine
        .handle()
        .send(Command::CancelThumbnails {
            requests: vec![],
            generation: 1,
            owner: owner(),
        })
        .expect("queue has room");
    assert!(
        engine
            .send(Command::RequestThumbnails {
                requests: vec![crate::ThumbRequest { id: 8, token: 80 }],
                priority: 1,
                generation: 2,
                owner: owner(),
            })
            .is_err(),
        "queue is full"
    );
    assert_eq!(engine.handle().thumbnail_generation(owner()), 1);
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
    let engine = Engine::fixture(commands, events.clone(), Arc::new(AtomicU64::new(0)), 7);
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
    let engine = Engine::fixture(commands, test_events(), Arc::new(AtomicU64::new(0)), 1);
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

#[test]
fn query_owners_are_never_reused_across_handles() {
    // The gallery and the info panel each hold a handle; their owners must never collide,
    // even after either side drops a handle (logout keeps the same engine and counter).
    let (commands, _rx) = mpsc::channel(1);
    let engine = Engine::fixture(commands, test_events(), Arc::new(AtomicU64::new(0)), 1);
    let gallery = engine.handle();
    let mut owners = vec![engine.query_owner(), gallery.query_owner()];
    drop(gallery);
    owners.push(engine.handle().query_owner());
    owners.push(engine.query_owner());
    let distinct = owners.iter().collect::<std::collections::HashSet<_>>();
    assert_eq!(distinct.len(), owners.len(), "owners collided: {owners:?}");
}

#[test]
fn undrained_query_answers_refuse_more_queries() {
    // A consumer that never drains must not grow the event queue with more answers.
    let (commands, _rx) = mpsc::channel(32);
    let events = test_events();
    let engine = Engine::fixture(commands, events.clone(), Arc::new(AtomicU64::new(0)), 1);
    for attempt in 1..=16 {
        events.push(Event::QueryAnswer {
            owner: QueryOwner::test(1),
            ticket: QueryTicket { generation: 1, attempt },
            query: Query::Archive { limit: 1, offset: 0 },
            result: Err(QueryFailure::Busy),
        });
    }
    let refused = engine
        .send(Command::Query(QueryRequest {
            owner: QueryOwner::test(1),
            ticket: QueryTicket {
                generation: 1,
                attempt: 17,
            },
            query: Query::Albums {
                section: AlbumSection::Normal,
                limit: 10,
                offset: 0,
            },
        }))
        .expect_err("undrained query answers must refuse another query");
    assert_eq!(refused.reason, SendRefusal::QueryAnswersUndrained);
    // Other commands are unaffected; the bound protects only the query answer stream.
    engine.send(Command::Sync).expect("sync is not a query");
}
