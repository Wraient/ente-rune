use super::fixture::*;
use super::*;
use crate::{Key, Outcome};
use ente_core::{b64, crypto::Nonce};

#[test]
fn duplicate_in_same_collection_finishes_without_object_work() {
    let mut harness = Harness::new(b"same collection duplicate");
    harness.store.set_duplicate(DuplicateMatch {
        file_id: 44,
        collection_id: 10,
        key: None,
    });
    let events = harness.start_and_drive(1);
    assert_eq!(finished(&events), vec![Outcome::AlreadyPresent(44)]);
    assert_eq!(harness.spool.writes(), 0);
    assert_eq!(harness.transport.state().upload_url_calls, 0);
    assert!(harness.transport.state().creates.is_empty());
}

#[test]
fn other_collection_duplicate_links_with_a_rewrapped_existing_key() {
    let mut harness = Harness::new(b"other collection duplicate");
    harness.store.set_duplicate(DuplicateMatch {
        file_id: 44,
        collection_id: 99,
        key: Some(Key::from_bytes([9; 32])),
    });
    let events = harness.start_and_drive(1);
    assert_eq!(finished(&events), vec![Outcome::AddedToCollection(44)]);
    assert_eq!(harness.spool.writes(), 0);
    assert!(harness.transport.state().creates.is_empty());
    let links = &harness.transport.state().links;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].file_id, 44);
    assert_eq!(links[0].collection_id, 10);
    let encrypted = b64::decode(&links[0].encrypted_key).expect("link key base64");
    let nonce =
        Nonce::try_from_slice(&b64::decode(&links[0].key_nonce).expect("link nonce")).expect("link nonce length");
    let raw = ente_core::crypto::secretbox::decrypt(&encrypted, &nonce, &Key::from_bytes([0x42; 32]))
        .expect("existing key unwraps for the destination collection");
    assert_eq!(raw, [9; 32]);
    assert_eq!(harness.store.journal(), vec![true, false]);
}

#[test]
fn finalize_uncertainty_reconciles_before_success_or_cancel() {
    let mut harness = Harness::new(b"uncertain create reconciled");
    harness.transport.configure(|state| {
        state.create_results = std::collections::VecDeque::from([Err(TransportError::Uncertain)]);
    });
    harness.store.set_commit(Some(800));
    harness.store.expect_commit(10, Some("object-1"), None);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::Transient]);
    let mut events = harness.command(Command::Retry(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(800)]);
    assert_eq!(harness.transport.state().creates.len(), 1);
    assert_eq!(harness.spool.body_count(), 0);
}

#[test]
fn absent_commit_restarts_finalize_and_cancel_never_claims_success() {
    let mut harness = Harness::new(b"uncertain create absent");
    harness.transport.configure(|state| {
        state.create_results = std::collections::VecDeque::from([Err(TransportError::Uncertain), Ok(801)]);
    });
    harness.store.set_commit(None);
    harness.store.expect_commit(10, Some("object-1"), None);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::Transient]);
    let mut events = harness.command(Command::Retry(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(801)]);
    assert_eq!(harness.transport.state().creates.len(), 2);

    let mut harness = Harness::new(b"uncertain create cancelled");
    harness.transport.configure(|state| {
        state.create_results = std::collections::VecDeque::from([Err(TransportError::Uncertain)]);
    });
    harness.store.set_commit(None);
    harness.store.expect_commit(10, Some("object-1"), None);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::Transient]);
    let mut events = harness.command(Command::Cancel(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(finished(&events), Vec::<Outcome>::new());
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::Cancelled { .. }))
            .count(),
        1
    );
    assert_eq!(harness.transport.state().creates.len(), 1);
    assert_eq!(harness.spool.body_count(), 0);
}

#[test]
fn confirmed_commit_wins_a_cancel_that_follows_an_uncertain_create() {
    let mut harness = Harness::new(b"uncertain create then committed");
    harness.transport.configure(|state| {
        state.create_results = std::collections::VecDeque::from([Err(TransportError::Uncertain)]);
    });
    harness.store.set_commit(Some(802));
    harness.store.expect_commit(10, Some("object-1"), None);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::Transient]);
    let mut events = harness.command(Command::Cancel(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(802)]);
    assert!(events.iter().all(|event| !matches!(event, Event::Cancelled { .. })));
}

#[test]
fn journal_failure_blocks_create_until_a_reconciled_retry() {
    let mut harness = Harness::new(b"journal failure blocks create");
    harness.store.fail_journal(true);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::Transient]);
    assert!(harness.transport.state().creates.is_empty());
    harness.store.fail_journal(false);
    harness.store.expect_commit(10, Some("object-1"), None);
    let mut events = harness.command(Command::Retry(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(701)]);
    assert_eq!(harness.transport.state().creates.len(), 1);
}

#[test]
fn pre_commit_source_failure_restarts_and_cancels_without_a_query() {
    let mut harness = Harness::new(b"source changes before finalize");
    // Opens: Read, Hash twice, Encrypt, Put, then Finalize sees a new stamp.
    harness.source.change_at(5);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::SourceChanged]);
    assert!(harness.transport.state().creates.is_empty());
    harness.source.change_at(usize::MAX);
    let mut events = harness.command(Command::Retry(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(
        finished(&events),
        vec![Outcome::Uploaded(701)],
        "a failure before any committing request must stay retryable"
    );
    assert_eq!(harness.spool.writes(), 2, "the restored source is re-encrypted");

    let mut harness = Harness::new(b"source changes before cancel");
    harness.source.change_at(5);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::SourceChanged]);
    let events = harness.command(Command::Cancel(JobId::new(1)));
    assert!(
        events.iter().any(|event| matches!(event, Event::Cancelled { .. })),
        "a pre-commit failure settles cancellation without a remote query"
    );
    assert_eq!(harness.spool.body_count(), 0);
}

#[test]
fn source_change_during_encryption_discards_the_old_generation() {
    let mut harness = Harness::new(b"source changed before encryption");
    harness.source.change_at(3);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::SourceChanged]);
    assert_eq!(harness.spool.writes(), 0);
    harness.source.change_at(usize::MAX);
    let mut events = harness.command(Command::Retry(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(701)]);
    assert!(!harness.spool.discards().is_empty());
}

#[test]
fn admission_bounds_active_jobs_and_cpu_stages() {
    let mut harness = Harness::new(b"admission job one");
    for id in 2..=5 {
        harness.add_source(id, b"admission job data");
    }
    let mut events = Vec::new();
    for id in 1..=5 {
        events.extend(harness.start(id));
    }
    assert_eq!(harness.runner.admitted, 4);
    let waiting = harness.runner.jobs.get(&JobId::new(5)).expect("fifth job");
    assert_eq!(waiting.state, UploadState::Queued);
    assert!(waiting.waiting.is_some());
    events.extend(harness.drive());
    assert_eq!(finished(&events).len(), 5);

    let mut harness = Harness::new(b"cpu job one");
    for id in 2..=3 {
        harness.add_source(id, b"cpu job data");
    }
    for id in 1..=3 {
        harness.start(id);
    }
    for _ in 0..3 {
        assert!(harness.spawn.run_next(), "Read work");
        harness.drain_inputs();
    }
    assert_eq!(harness.runner.cpu_running, 2);
    assert_eq!(
        harness
            .runner
            .jobs
            .values()
            .filter(|job| matches!(job.work, WorkState::Pending { stage: Stage::Hash, .. }))
            .count(),
        1,
        "a third Hash waits for a CPU slot"
    );
    assert!(harness.spawn.run_next(), "first Hash");
    harness.drain_inputs();
    assert_eq!(harness.runner.cpu_running, 2);
    let events = harness.drive();
    assert_eq!(finished(&events).len(), 3);
}

#[test]
fn shutdown_cancels_queued_and_running_jobs_and_refuses_new_work() {
    let mut harness = Harness::new(b"shutdown job one");
    for id in 2..=5 {
        harness.add_source(id, b"shutdown job data");
    }
    let mut events = Vec::new();
    for id in 1..=5 {
        events.extend(harness.start(id));
    }
    assert_eq!(harness.runner.admitted, 4);
    let shutdown = harness.command(Command::Shutdown);
    assert!(harness.runner.closing());
    assert!(
        shutdown
            .iter()
            .any(|event| matches!(event, Event::Cancelled { job } if *job == JobId::new(5))),
        "a waiting job has nothing to wait for"
    );
    assert!(!harness.runner.quiescent(), "four workers are still outstanding");
    events.extend(shutdown);
    events.extend(harness.drive());
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::Cancelled { .. }))
            .count(),
        5
    );
    assert_eq!(finished(&events), Vec::<Outcome>::new());
    assert!(harness.runner.quiescent());
    assert!(harness.runner.jobs.is_empty());
    let refused = harness.start(6);
    assert!(matches!(
        refused.as_slice(),
        [Event::Refused {
            reason: Refusal::Closed,
            ..
        }]
    ));
}

#[test]
fn dedupe_rehashes_before_accepting_a_same_size_replacement() {
    let mut harness = Harness::new(b"duplicate source");
    harness.store.set_duplicate(DuplicateMatch {
        file_id: 44,
        collection_id: 10,
        key: None,
    });
    harness.start(1);
    assert!(harness.spawn.run_next(), "Read work");
    harness.drain_inputs();
    assert!(harness.spawn.run_next(), "Hash work");
    harness.drain_inputs();
    // Dedupe skips Encrypt, so replace the bytes with the same size and stamp.
    harness.source.replace_same_stamp(1, b"duplicate sourcx");
    let events = harness.drive();
    assert_eq!(failures(&events), vec![Failure::SourceChanged]);
    assert_eq!(finished(&events), Vec::<Outcome>::new());
    assert_eq!(harness.transport.state().upload_url_calls, 0);
}

#[test]
fn source_change_between_put_failure_and_retry_restarts_at_read() {
    let mut harness = Harness::new(b"source changes before retry");
    harness.transport.configure(|state| {
        state.put_results = std::collections::VecDeque::from([Ok(()), Err(TransportError::Transient)]);
    });
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::Transient]);
    assert_eq!(harness.spool.writes(), 1);
    harness.source.replace_same_stamp(1, b"source changes before retrx");
    let mut events = harness.command(Command::Retry(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(
        failures(&events),
        vec![Failure::SourceChanged],
        "the stale ciphertext is not replayed after the source changes"
    );
    assert!(harness.transport.state().creates.is_empty());
    let mut events = harness.command(Command::Retry(JobId::new(1)));
    events.extend(harness.drive());
    assert_eq!(finished(&events), vec![Outcome::Uploaded(701)]);
    assert_eq!(harness.spool.writes(), 2, "the replacement is re-encrypted");
    assert_eq!(harness.transport.state().upload_url_calls, 4);
}

#[test]
fn oversized_title_is_refused_before_admission() {
    let mut harness = Harness::new(b"title bound");
    let mut spec = harness.spec(1);
    spec.title = ente_core::crypto::SecretString::new("a".repeat(MAX_TITLE_BYTES + 1));
    let events = harness.runner.handle(Input::Command(Command::Start(spec)));
    assert!(matches!(
        events.as_slice(),
        [Event::Refused {
            reason: Refusal::OversizedJob,
            ..
        }]
    ));
    assert!(harness.runner.jobs.is_empty());
}

#[test]
fn shutdown_during_reconciliation_never_starts_a_restart() {
    let mut harness = Harness::new(b"shutdown during reconciliation");
    harness.transport.configure(|state| {
        state.create_results = std::collections::VecDeque::from([Err(TransportError::Uncertain)]);
    });
    harness.store.set_commit(None);
    harness.store.expect_commit(10, Some("object-1"), None);
    let events = harness.start_and_drive(1);
    assert_eq!(failures(&events), vec![Failure::Transient]);
    // Retry starts the reconciliation query; stop before it answers.
    let _ = harness.command(Command::Retry(JobId::new(1)));
    assert!(matches!(
        harness.runner.jobs.get(&JobId::new(1)).expect("job").state,
        UploadState::Reconciling { .. }
    ));
    let shutdown = harness.command(Command::Shutdown);
    assert!(
        shutdown
            .iter()
            .all(|event| !matches!(event, Event::Finished { .. } | Event::Cancelled { .. }))
    );
    let events = harness.drive();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::Cancelled { .. }))
            .count(),
        1,
        "a confirmed-absent query under shutdown cancels instead of restarting"
    );
    assert_eq!(harness.transport.state().creates.len(), 1);
    assert!(harness.runner.quiescent());
}

/// Checksum-protected upload URLs: each fetch carries the base64 MD5 of the
/// exact ciphertext later PUT to that object (file first, thumbnail second).
#[test]
fn upload_url_requests_carry_ciphertext_md5() {
    let mut harness = Harness::new(b"md5 pinned upload");
    let events = harness.start_and_drive(1);
    assert_eq!(finished(&events).len(), 1);
    let state = harness.transport.state();
    assert_eq!(state.upload_url_md5s.len(), 2, "file and thumbnail URL fetches");
    assert_eq!(state.uploads.len(), 2, "file and thumbnail PUTs");
    for (index, (url, length, bytes)) in state.uploads.iter().enumerate() {
        let expected_object = index + 1;
        assert_eq!(
            url,
            &format!("https://upload.invalid/{expected_object}"),
            "PUT {index} targets the object its URL fetch minted"
        );
        assert_eq!(*length as usize, bytes.len());
        assert_eq!(
            state.upload_url_md5s[index].as_deref(),
            Some(crate::content_md5_base64(bytes).as_str()),
            "fetch {index} MD5 matches the PUT bytes"
        );
    }
}
