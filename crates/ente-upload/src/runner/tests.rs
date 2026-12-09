use super::fixture::*;
use super::*;
use crate::{Key, Outcome};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

#[test]
fn single_object_upload_finishes_after_discard_and_matches_reference_layout() {
    let mut harness = Harness::new(b"original bytes for the upload runner");
    let events = harness.start_and_drive(1);
    assert_eq!(finished(&events), vec![Outcome::Uploaded(701)]);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Progress { stage: Stage::Hash, .. }))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Progress {
            stage: Stage::Encrypt,
            ..
        }
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Progress { stage: Stage::Put, .. }))
    );

    let state = harness.transport.state();
    assert_eq!(state.creates.len(), 1);
    assert_eq!(state.uploads.len(), 2);
    assert!(state.links.is_empty());
    let create = &state.creates[0];
    assert_eq!(create.collection_id, 10);
    assert_eq!(
        create.thumbnail.size,
        THUMB_JPEG.len() as u64 + ente_core::crypto::stream::ABYTES as u64
    );
    let key = unwrap_file_key(create, &Key::from_bytes([0x42; 32]));
    assert_eq!(
        decode(&create.file.header, &state.uploads[0].2, &key),
        b"original bytes for the upload runner"
    );
    assert_eq!(decode(&create.thumbnail.header, &state.uploads[1].2, &key), THUMB_JPEG);
    assert_eq!(
        decode(&create.metadata.header, &create.metadata.data, &key),
        METADATA_JSON
    );
    let public = create.public_metadata.as_ref().expect("public metadata");
    assert_eq!(public.version, 1);
    assert_eq!(public.count, 1);
    assert_eq!(decode(&public.header, &public.data, &key), PUBLIC_JSON);
    drop(state);

    assert_eq!(harness.store.journal(), vec![true, false]);
    let log = harness.log.lock().unwrap();
    let create_at = log.iter().position(|entry| *entry == "create").expect("create");
    assert_eq!(
        log[..create_at].iter().filter(|entry| **entry == "put-end").count(),
        2,
        "create follows both acknowledged PUTs"
    );
    let discard_at = log.iter().position(|entry| *entry == "spool-discard").expect("discard");
    drop(log);
    assert!(create_at < discard_at, "cleanup is ordered after the terminal commit");
    assert_eq!(harness.spool.body_count(), 0);
    assert!(harness.runner.jobs.is_empty());
    assert!(harness.runner.quiescent());
}

#[test]
fn put_retry_replays_only_the_unfinished_object() {
    let mut harness = Harness::new(b"retry only the thumbnail object");
    harness.transport.configure(|state| {
        state.put_results = std::collections::VecDeque::from([Ok(()), Err(TransportError::Transient)]);
    });
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::Transient]);
    assert_eq!(harness.spool.writes(), 1);
    assert_eq!(harness.spool.body_count(), 1);

    let mut events = harness.command(Command::Retry(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(701)]);
    let state = harness.transport.state();
    assert_eq!(state.upload_url_calls, 2, "URLs are reused at Put");
    assert_eq!(state.uploads.len(), 3, "the file object is not re-sent");
    assert_ne!(state.uploads[0].0, state.uploads[1].0);
    assert_eq!(
        state.uploads[1].0, state.uploads[2].0,
        "the retry resends the thumbnail"
    );
    assert_eq!(state.creates.len(), 1);
    drop(state);
    assert_eq!(harness.spool.writes(), 1, "no re-encryption on a Put retry");
    assert_eq!(harness.spool.body_count(), 0);
}

#[test]
fn panic_in_stage_is_caught_and_retry_recovers() {
    let mut harness = Harness::new(b"panicking stage source");
    harness.source.set_panic(true);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::Panic]);
    assert_eq!(harness.spool.writes(), 0);
    assert!(harness.runner.jobs.contains_key(&JobId::new(1)));

    harness.source.set_panic(false);
    let mut events = harness.command(Command::Retry(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(701)]);
}

#[test]
fn panic_in_create_keeps_evidence_and_reconciles_before_retry() {
    let mut harness = Harness::new(b"create panic keeps commit evidence");
    harness.transport.configure(|state| state.panic_on_create = true);
    harness.store.set_commit(Some(55));
    harness.store.expect_commit(10, Some("object-1"), None);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::Panic]);
    assert_eq!(harness.transport.state().creates.len(), 1);
    assert!(
        harness.store.journal().contains(&true),
        "the committing record precedes the request"
    );

    let mut events = harness.command(Command::Retry(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(55)]);
    assert_eq!(harness.transport.state().creates.len(), 1);
}

#[test]
fn cancel_during_put_waits_for_worker_exit_before_discarding() {
    let mut harness = Harness::new(b"cancel during a streaming PUT");
    let mut events = harness.start(1);
    for _ in 0..64 {
        events.extend(harness.drain_inputs());
        match harness.spawn.front_kind() {
            Some(WorkKind::Stage(Stage::Put)) => break,
            Some(_) => {
                assert!(harness.spawn.run_next());
            }
            None => panic!("no work left before Put"),
        }
    }
    let work = harness.spawn.next().expect("Put work");
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    harness.transport.install_gate(Arc::new(PutGate::new(
        started_tx,
        Mutex::new(Some(release_rx)),
        Arc::clone(&harness.log),
    )));
    std::thread::scope(|scope| {
        let release_tx = release_tx;
        let handle = scope.spawn(move || work.run());
        started_rx.recv_timeout(Duration::from_secs(5)).expect("PUT started");
        let cancel = harness.runner.handle(Input::Command(Command::Cancel(JobId::new(1))));
        assert!(
            cancel
                .iter()
                .all(|event| !matches!(event, Event::Cancelled { .. } | Event::Finished { .. })),
            "no result before the worker returns"
        );
        assert_eq!(harness.spool.body_count(), 1, "artifacts survive until exit");
        release_tx.send(()).expect("release PUT");
        handle.join().expect("PUT worker");
    });
    events.extend(harness.drain_inputs());
    assert_eq!(finished(&events), Vec::<Outcome>::new());
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::Cancelled { .. }))
            .count(),
        1
    );
    assert_eq!(harness.spool.body_count(), 0);
    let released = harness.log_pos("put-gate-release").expect("PUT release");
    let discarded = harness.log_pos("spool-discard").expect("discard");
    assert!(
        released < discarded,
        "cleanup cannot race the worker holding the bundle"
    );
    assert!(harness.runner.quiescent());
}

#[test]
fn empty_source_is_refused_before_encryption() {
    let mut harness = Harness::new(b"");
    let events = harness.start_and_drive(1);
    // Zero-sized sources get their own reason so the pump can report
    // `Skipped { ZeroSize }` instead of a generic unsupported failure.
    assert_eq!(failures(&events), vec![Failure::ZeroSize]);
    assert_eq!(harness.spool.writes(), 0);
    assert!(harness.transport.state().creates.is_empty());
}

#[test]
fn stale_attempt_and_progress_answers_change_nothing() {
    let mut harness = Harness::new(b"stale answer source");
    let mut events = harness.start(1);
    assert!(harness.spawn.run_next(), "Read work");
    events.extend(harness.drain_inputs());
    let job = harness.runner.jobs.get(&JobId::new(1)).expect("job");
    assert!(matches!(
        job.work,
        WorkState::Running {
            kind: WorkKind::Stage(Stage::Hash),
            ..
        }
    ));

    let stale = Answer {
        job: JobId::new(1),
        attempt: Attempt::from_number(0),
        kind: WorkKind::Stage(Stage::Hash),
        bundle: None,
        evidence: None,
        result: WorkResult::Succeeded,
    };
    assert!(harness.runner.handle(Input::Answer(Box::new(stale))).is_empty());
    let stale_progress = Input::Progress(WorkProgress {
        job: JobId::new(1),
        attempt: Attempt::from_number(0),
        stage: Stage::Hash,
        done: 1,
        total: 1,
    });
    assert!(harness.runner.handle(stale_progress).is_empty());
    assert!(matches!(
        harness.runner.jobs.get(&JobId::new(1)).expect("job").work,
        WorkState::Running {
            kind: WorkKind::Stage(Stage::Hash),
            ..
        }
    ));

    events.extend(harness.drive());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(701)]);
}

#[test]
fn cancelling_a_cpu_stage_releases_its_cpu_slot() {
    let mut harness = Harness::new(b"cpu cancellation source");
    harness.add_source(2, b"second cpu cancellation source");
    harness.start(1);
    harness.start(2);
    for _ in 0..2 {
        assert!(harness.spawn.run_next(), "Read work");
        harness.drain_inputs();
    }
    assert_eq!(harness.runner.cpu_running, 2);
    let events = harness.command(Command::Cancel(JobId::new(1)));
    assert!(events.iter().all(|event| !matches!(event, Event::Cancelled { .. })));
    let events = harness.drive();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Cancelled { job } if *job == JobId::new(1)))
    );
    assert_eq!(harness.runner.cpu_running, 0, "a cancelled CPU stage frees its slot");
}

#[test]
fn created_answer_during_abort_wins_the_cancellation() {
    let mut harness = Harness::new(b"create wins a race with cancel");
    let mut events = harness.start(1);
    for _ in 0..128 {
        events.extend(harness.drain_inputs());
        match harness.spawn.front_kind() {
            Some(WorkKind::Stage(Stage::Finalize)) => break,
            Some(_) => {
                assert!(harness.spawn.run_next());
            }
            None => panic!("no Finalize work"),
        }
    }
    let work = harness.spawn.next().expect("Finalize work");
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    harness.transport.install_create_gate(Arc::new(PutGate::new(
        started_tx,
        Mutex::new(Some(release_rx)),
        Arc::clone(&harness.log),
    )));
    std::thread::scope(|scope| {
        let release_tx = release_tx;
        let handle = scope.spawn(move || work.run());
        started_rx.recv_timeout(Duration::from_secs(5)).expect("create started");
        let cancel = harness.runner.handle(Input::Command(Command::Cancel(JobId::new(1))));
        release_tx.send(()).expect("release create");
        handle.join().expect("create worker");
        assert!(
            cancel
                .iter()
                .all(|event| !matches!(event, Event::Finished { .. } | Event::Cancelled { .. })),
            "the commit is not known until create returns"
        );
    });
    events.extend(harness.drain_inputs());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(701)]);
    assert!(
        events.iter().all(|event| !matches!(event, Event::Cancelled { .. })),
        "a confirmed create is an upload, not a cancellation"
    );
    assert_eq!(harness.spool.body_count(), 0);
}
