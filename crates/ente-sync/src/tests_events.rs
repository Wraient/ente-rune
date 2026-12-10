use super::*;

#[test]
fn undrained_removal_and_restore_run_collapses_to_one_overflow_notice() {
    let events = test_events();
    events.push(Event::Timeline(vec![]));
    let mut pushes = 0;
    for id in 0..crate::removal::MAX_SYNC_NOTIFICATIONS as i64 + 8 {
        if id % 2 == 0 {
            events.push(Event::FilesRemoved {
                generation: 5,
                files: RemovedFiles::Ids(vec![id]),
            });
        } else {
            events.push(Event::FilesRestored {
                generation: 5,
                ids: vec![id],
            });
        }
        pushes += 1;
    }
    assert!(pushes > crate::removal::MAX_SYNC_NOTIFICATIONS as i64);
    let queue = lock(&events.queue);
    assert!(
        queue.len() <= crate::removal::MAX_SYNC_NOTIFICATIONS + 1,
        "notification backlog grew past its bound: {}",
        queue.len()
    );
    assert_eq!(queue.iter().filter(|e| matches!(e, Event::Timeline(_))).count(), 1);
    let marker = queue
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::FilesRemoved {
                    files: RemovedFiles::Overflowed,
                    ..
                }
            )
        })
        .expect("over-long run must degrade to an explicit overflow notice");
    assert!(
        queue.iter().skip(marker + 1).all(|e| !matches!(
            e,
            Event::FilesRemoved {
                files: RemovedFiles::Overflowed,
                ..
            }
        )),
        "one overflow notice is enough"
    );
}

#[test]
fn repeated_undrained_timeline_requests_keep_one_owed_answer() {
    let events = test_events();
    for id in 0..200 {
        events.push(Event::Timeline(vec![File {
            owner_id: 0,
            id,
            title: format!("{id}.jpg"),
            creation_time: id,
            kind: "image".into(),
            width: None,
            height: None,
            visibility: "visible".into(),
        }]));
    }
    let queue = lock(&events.queue);
    assert_eq!(queue.len(), 1, "undrained timeline answers must coalesce");
    let Event::Timeline(files) = &queue[0] else {
        panic!("expected one owed timeline answer: {queue:?}");
    };
    assert_eq!(files.last().map(|file| file.id), Some(199), "the newest request wins");
}

#[test]
fn undrained_sync_completions_coalesce_and_reopen_media_admission() {
    let events = test_events();
    for files in 0..200 {
        events.push(Event::SyncDone(Counts {
            collections: 1,
            files,
            trash: 0,
        }));
    }
    {
        let queue = lock(&events.queue);
        assert_eq!(queue.len(), 1, "undrained sync completions must coalesce");
        let Event::SyncDone(counts) = &queue[0] else {
            panic!("expected one sync completion: {queue:?}");
        };
        assert_eq!(counts.files, 199, "the latest completion wins");
        assert!(
            queue.len() < crate::engine::MAX_BACKLOG,
            "one completion keeps media admission open"
        );
    }
    events.push(Event::Error {
        operation: Operation::Sync,
        message: "stage failed".into(),
    });
    events.push(Event::SyncDone(Counts {
        collections: 1,
        files: 7,
        trash: 0,
    }));
    let queue = lock(&events.queue);
    assert_eq!(
        queue.iter().filter(|e| matches!(e, Event::SyncDone(_))).count(),
        1,
        "only the latest completion is queued"
    );
    assert!(
        queue.iter().any(|e| matches!(
            e,
            Event::Error {
                operation: Operation::Sync,
                ..
            }
        )),
        "a later success must not mask the earlier error event"
    );
}

#[test]
fn full_event_queue_never_evicts_the_owed_timeline_page() {
    let events = test_events();
    for id in 0..40 {
        events.push(Event::ThumbnailReady {
            id,
            generation: 1,
            token: id as u64,
            jpeg: vec![],
            owner: ThumbOwner::test(1),
        });
    }
    events.push(Event::Timeline(vec![]));
    for id in 0..23 {
        if id % 2 == 0 {
            events.push(Event::FilesRemoved {
                generation: 2,
                files: RemovedFiles::Ids(vec![id]),
            });
        } else {
            events.push(Event::FilesRestored {
                generation: 2,
                ids: vec![id],
            });
        }
    }
    // The queue is full and every notification is protected; without protecting the page,
    // this push evicts the only Timeline answer and the gallery waits in Loading forever.
    events.push(Event::FilesRestored {
        generation: 2,
        ids: vec![99],
    });
    let queue = lock(&events.queue);
    assert!(
        queue.iter().any(|e| matches!(e, Event::Timeline(_))),
        "the owed timeline page was evicted"
    );
    assert!(
        queue.len() <= 65,
        "queue grew past its protected bound: {}",
        queue.len()
    );
}

#[test]
fn full_event_queue_never_evicts_sync_done() {
    let events = test_events();
    for id in 0..40 {
        events.push(Event::ThumbnailReady {
            id,
            generation: 1,
            token: id as u64,
            jpeg: vec![],
            owner: ThumbOwner::test(1),
        });
    }
    events.push(Event::Timeline(vec![]));
    for id in 0..23 {
        if id % 2 == 0 {
            events.push(Event::FilesRemoved {
                generation: 2,
                files: RemovedFiles::Ids(vec![id]),
            });
        } else {
            events.push(Event::FilesRestored {
                generation: 2,
                ids: vec![id],
            });
        }
    }
    events.push(Event::SyncDone(Counts {
        collections: 1,
        files: 1,
        trash: 0,
    }));
    events.push(Event::FilesRestored {
        generation: 2,
        ids: vec![99],
    });
    let queue = lock(&events.queue);
    assert!(
        queue.iter().any(|e| matches!(e, Event::SyncDone(_))),
        "the sync completion was evicted"
    );
    assert!(
        queue.len() <= 66,
        "queue grew past its protected bound: {}",
        queue.len()
    );
}

#[test]
fn full_event_queue_never_evicts_the_latest_auth_state() {
    let events = test_events();
    events.push(Event::AuthChanged(AuthState::SignedIn {
        user_id: 7,
        resumed: true,
    }));
    for _ in 0..64 {
        events.push(Event::Timeline(vec![]));
    }
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    assert!(
        queued
            .iter()
            .any(|e| matches!(e, Event::AuthChanged(AuthState::SignedIn { user_id: 7, .. }))),
        "signed-in auth state was evicted by timeline responses: {queued:?}"
    );
    assert!(queued.len() <= 65);
    // An auth backlog stays bounded too, keeping the latest state.
    for user_id in 0..65 {
        events.push(Event::AuthChanged(AuthState::SignedIn {
            user_id,
            resumed: false,
        }));
    }
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    assert_eq!(queued.len(), 64);
    assert!(
        matches!(
            queued.last(),
            Some(Event::AuthChanged(AuthState::SignedIn { user_id: 64, .. }))
        ),
        "latest auth state was not kept: {queued:?}"
    );
    // Terminal answers are never evicted, so a full queue of them plus one auth state
    // has nothing evictable for an ordinary response: the auth state still survives.
    for id in 0..63 {
        events.push(Event::ThumbnailReady {
            id,
            generation: 1,
            token: id as u64,
            jpeg: vec![],
            owner: ThumbOwner::test(1),
        });
    }
    events.push(Event::AuthChanged(AuthState::SignedIn {
        user_id: 7,
        resumed: true,
    }));
    events.push(Event::Timeline(vec![]));
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    assert!(
        queued
            .iter()
            .any(|e| matches!(e, Event::AuthChanged(AuthState::SignedIn { user_id: 7, .. }))),
        "latest auth state was evicted although nothing else was evictable: {queued:?}"
    );
    assert!(queued.len() <= 65);
}

#[test]
fn full_event_queue_never_evicts_the_session_storage_report() {
    // reason: the report belongs to the latest authentication state; evicting it
    // would leave the new session with `storage: None` forever.
    let events = test_events();
    events.push(Event::SessionStorage(CredentialStorage::MemoryOnly));
    for _ in 0..64 {
        events.push(Event::Timeline(vec![]));
    }
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    assert!(
        queued.iter().any(|e| matches!(e, Event::SessionStorage(_))),
        "session storage report was evicted: {queued:?}"
    );
    // A newer report replaces the older one instead of accumulating.
    events.push(Event::SessionStorage(CredentialStorage::MemoryOnly));
    events.push(Event::SessionStorage(CredentialStorage::Keyring));
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    assert_eq!(
        queued.iter().filter(|e| matches!(e, Event::SessionStorage(_))).count(),
        1
    );
    assert!(matches!(
        queued.last(),
        Some(Event::SessionStorage(CredentialStorage::Keyring))
    ));
}

#[test]
fn full_event_queue_never_evicts_an_answer_to_an_admitted_request() {
    let events = test_events();
    let ready = |id| Event::ThumbnailReady {
        id,
        generation: 1,
        token: id as u64,
        jpeg: vec![],
        owner: ThumbOwner::test(1),
    };
    events.push(Event::Error {
        operation: Operation::Sync,
        message: "old".into(),
    });
    for id in 0..40 {
        events.push(ready(id));
    }
    // Overload notices of one generation merge instead of filling the queue.
    for id in 100..140 {
        events.push(Event::ThumbnailsOverloaded {
            generation: 1,
            requests: vec![ThumbRequest { id, token: id as u64 }],
            overflowed: false,
            watermark: id as u64,
            owner: ThumbOwner::test(1),
        });
    }
    for id in 40..63 {
        events.push(ready(id));
    }
    events.push(Event::ThumbnailFailed {
        id: 63,
        generation: 1,
        token: 63,
        message: "x".into(),
        owner: ThumbOwner::test(1),
    });
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    let answered = queued
        .iter()
        .filter(|e| matches!(e, Event::ThumbnailReady { .. } | Event::ThumbnailFailed { .. }))
        .count();
    assert_eq!(answered, 64, "a terminal thumbnail answer was evicted");
    let overloaded: Vec<_> = queued
        .iter()
        .filter_map(|e| match e {
            Event::ThumbnailsOverloaded { requests, .. } => Some(requests.len()),
            _ => None,
        })
        .collect();
    assert_eq!(overloaded, [40]);
    assert!(queued.len() <= 65);
}
