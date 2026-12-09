#![forbid(unsafe_code)]
//! Pump journey (MOCK server, labelled): the production `UploadPump` (runner on
//! the dedicated upload pool, HTTP transport, file source, disk spool, journal
//! store) drives `UploadCommand`s against a local mock Ente API. Covers start,
//! progress, done, a same-collection duplicate, the expired-signed-URL refresh
//! (403 → fresh URL → spooled-ciphertext replay), a transient failure + retry,
//! and `Dismiss` eviction of a retained failed job. No real account; the token
//! is a fixture string the mock never validates beyond presence.
// reason: the shared harness compiles per test crate; items unused in this crate warn as dead code
#[allow(dead_code)]
mod common;

use common::*;
use ente_core::crypto::SecretString;
use ente_sync::{DuplicateEntry, HttpTransport, UploadCommand, UploadReply, UploadSession};
use ente_upload::{Failure, JobId, MediaKind, Outcome, Stage, dedupe_hash};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[test]
fn pump_journey_progress_duplicate_expired_retry_and_dismiss() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let a_bytes = b"alpha-photo-bytes-0123456789".to_vec();
    let b_bytes = b"duplicate-photo-bytes".to_vec();
    let c_bytes = b"gamma-photo-bytes-expire".to_vec();
    let d_bytes = b"delta-photo-bytes-retry".to_vec();
    let e_bytes = b"epsilon-photo-bytes-stuck".to_vec();
    let a = write_file(dir.path(), "a.jpg", &a_bytes);
    let b = write_file(dir.path(), "b.jpg", &b_bytes);
    let c = write_file(dir.path(), "c.jpg", &c_bytes);
    let d = write_file(dir.path(), "d.jpg", &d_bytes);
    let e = write_file(dir.path(), "e.jpg", &e_bytes);

    let mut rig = Rig::new(&mock, dir.path());
    // Same-collection duplicate: title + kind + dedupe hash already present.
    let dup_hash = dedupe_hash(&mut std::io::Cursor::new(b_bytes.clone())).expect("hash fixture");
    rig.pump.store().register_duplicate(DuplicateEntry {
        title: "b.jpg".into(),
        kind: MediaKind::Image,
        hash: dup_hash.as_str().to_owned(),
        file_id: 555,
        collection_id: COLLECTION,
        key: None,
    });

    // Phase 1: start → progress → done.
    rig.command(start(1, &[(1, a.clone())]));
    rig.drive_until(|r| matches!(r, UploadReply::Finished { .. } | UploadReply::Failed { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Finished {
                outcome: Outcome::Uploaded(_),
                ..
            }
        )),
        "phase 1 finished: {replies:?}"
    );
    assert!(progress_count(&replies) >= 1, "phase 1 progress: {replies:?}");
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Progress {
                stage: Stage::Encrypt | Stage::Put,
                ..
            }
        )),
        "phase 1 byte progress: {replies:?}"
    );
    let creates_after_1 = mock.posts("/files").len();
    assert_eq!(creates_after_1, 1);

    // Phase 2: duplicate links nothing, uploads nothing, finishes AlreadyPresent.
    let puts_before = mock.puts().len();
    rig.command(start(2, &[(2, b.clone())]));
    rig.drive_until(|r| matches!(r, UploadReply::Finished { .. } | UploadReply::Failed { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Finished {
                outcome: Outcome::AlreadyPresent(555),
                ..
            }
        )),
        "phase 2 duplicate: {replies:?}"
    );
    assert_eq!(mock.puts().len(), puts_before, "duplicate uploads no bytes");
    assert_eq!(mock.posts("/files").len(), creates_after_1, "duplicate creates nothing");

    // Phase 3: expired signed URL (403) → Failed{Expired} → Retry refreshes the
    // URL and replays the identical spool ciphertext (no re-encryption).
    mock.state.expire_next_put.store(true, Ordering::SeqCst);
    let objects_before = mock.state.objects.load(Ordering::SeqCst);
    rig.command(start(3, &[(3, c.clone())]));
    rig.drive_until(|r| matches!(r, UploadReply::Failed { .. } | UploadReply::Finished { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Failed {
                reason: Failure::Expired,
                ..
            }
        )),
        "phase 3 expiry surfaces: {replies:?}"
    );
    let first_object = format!("obj-{}", objects_before + 1);
    let first_puts = mock.puts_to(&first_object);
    assert_eq!(first_puts.len(), 1, "one expired PUT attempt");
    rig.command(UploadCommand::Retry {
        session: UploadSession::new(3),
        job: Some(JobId::new(3)),
    });
    rig.drive_until(|r| matches!(r, UploadReply::Finished { .. } | UploadReply::Failed { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Finished {
                outcome: Outcome::Uploaded(_),
                ..
            }
        )),
        "phase 3 finishes after refresh: {replies:?}"
    );
    assert!(
        mock.state.objects.load(Ordering::SeqCst) > objects_before + 2,
        "fresh URLs fetched on retry (file+thumb again)"
    );
    let creates = mock.posts("/files");
    let last_create: serde_json::Value =
        serde_json::from_slice(&creates.last().expect("create").body).expect("create json");
    let replayed_object = last_create["file"]["objectKey"]
        .as_str()
        .expect("object key")
        .to_owned();
    assert_ne!(
        replayed_object, first_object,
        "create uses the refreshed object, not the expired one"
    );
    let replayed = mock.puts_to(&replayed_object);
    assert_eq!(replayed.len(), 1, "one replayed PUT");
    assert_eq!(
        replayed[0].body, first_puts[0].body,
        "replayed PUT carries the identical spool ciphertext (no re-encryption)"
    );

    // Phase 4: transient PUT failure → Failed{Transient} → Retry → done.
    mock.state.fail_next_put.store(true, Ordering::SeqCst);
    rig.command(start(4, &[(4, d.clone())]));
    rig.drive_until(|r| matches!(r, UploadReply::Failed { .. } | UploadReply::Finished { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Failed {
                reason: Failure::Transient,
                ..
            }
        )),
        "phase 4 transient failure: {replies:?}"
    );
    rig.command(UploadCommand::Retry {
        session: UploadSession::new(4),
        job: None,
    });
    rig.drive_until(|r| matches!(r, UploadReply::Finished { .. } | UploadReply::Failed { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Finished {
                outcome: Outcome::Uploaded(_),
                ..
            }
        )),
        "phase 4 finishes on retry: {replies:?}"
    );

    // Phase 5: a retained failed job is evicted by Dismiss; its JobId is then
    // reusable by a later session instead of refused as a duplicate.
    mock.state.always_fail_puts.store(true, Ordering::SeqCst);
    rig.command(start(5, &[(5, e.clone())]));
    rig.drive_until(|r| matches!(r, UploadReply::Failed { .. } | UploadReply::Finished { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(r, UploadReply::Failed { .. })),
        "phase 5 job retained failed: {replies:?}"
    );
    rig.command(UploadCommand::Dismiss {
        session: UploadSession::new(5),
    });
    // Let the eviction settle (cancel → terminal), then reuse the job id.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !rig.pump.quiescent() {
        rig.pump.drain(&mut rig.replies);
        assert!(Instant::now() < deadline, "eviction never quiesced");
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = rig.take();
    mock.state.always_fail_puts.store(false, Ordering::SeqCst);
    rig.command(start(6, &[(5, e.clone())]));
    rig.drive_until(|r| {
        matches!(
            r,
            UploadReply::Finished { .. } | UploadReply::Failed { .. } | UploadReply::Refused { .. }
        )
    });
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Finished {
                outcome: Outcome::Uploaded(_),
                ..
            }
        )),
        "phase 5 job id reusable after Dismiss eviction: {replies:?}"
    );
    rig.command(UploadCommand::Dismiss {
        session: UploadSession::new(6),
    });
    let mut out = Vec::new();
    rig.pump.shutdown(&mut out);
}

#[test]
fn committed_file_reads_the_server_diff() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let transport = HttpTransport::new(&mock.base, SecretString::new("mock-token".into())).expect("transport");
    let evidence = |object_key: Option<&str>, file_id: Option<i64>| ente_upload::CommitEvidenceRecord {
        collection_id: COLLECTION,
        title: SecretString::new("x.jpg".into()),
        kind: MediaKind::Image,
        hash: dedupe_hash(&mut std::io::Cursor::new(b"x")).expect("hash"),
        object_key: object_key.map(|key| SecretString::new(key.to_owned())),
        file_id,
    };
    assert_eq!(
        transport.committed_file(&evidence(Some("obj-9"), None)),
        Ok(None),
        "empty diff certifies absence"
    );
    mock.state.diff_entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(
        "{\"id\":777,\"collectionID\":7,\"file\":{\"objectKey\":\"obj-9\",\"decryptionHeader\":\"h\",\"size\":3},\"metadata\":{\"encryptedData\":\"e\",\"decryptionHeader\":\"h\"},\"isDeleted\":false,\"updationTime\":5}"
            .into(),
    );
    assert_eq!(
        transport.committed_file(&evidence(Some("obj-9"), None)),
        Ok(Some(777)),
        "diff entry matches by object key"
    );
    assert_eq!(
        transport.committed_file(&evidence(None, Some(777))),
        Ok(Some(777)),
        "diff entry matches by file id (link evidence)"
    );
    assert_eq!(
        transport.committed_file(&evidence(None, Some(778))),
        Ok(None),
        "other file id absent from the same diff"
    );
}

#[test]
fn upload_workers_do_not_block_caller_threads_under_put_saturation() {
    let mock = MockServer::start();
    // Gate closed: PUT handlers wait until released below.
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let f1 = write_file(dir.path(), "g1.jpg", b"gated-one-bytes");
    let f2 = write_file(dir.path(), "g2.jpg", b"gated-two-bytes");
    let mut rig = Rig::new(&mock, dir.path());
    rig.command(start(1, &[(11, f1), (12, f2)]));
    // Wait until both upload workers are inside gated PUTs.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        // The engine loop drains worker answers; the test must too or the
        // runner never dispatches past the first stage.
        rig.pump.drain(&mut rig.replies);
        if mock.puts().len() >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "PUTs never gated; requests: {:?}",
            mock.requests()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    // Caller-side blocking work (the engine pool's proxy) completes promptly
    // while both upload workers are saturated.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("caller-probe".into())
        .spawn(move || {
            let _ = tx.send(());
        })
        .unwrap_or_else(|_| panic!("spawn caller probe"));
    rx.recv_timeout(Duration::from_secs(2))
        .expect("caller thread not blocked by saturated upload workers");
    mock.state.release_gate();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        rig.pump.drain(&mut rig.replies);
        let done = rig
            .replies
            .iter()
            .filter(|r| matches!(r, UploadReply::Finished { .. }))
            .count();
        if done >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "gated uploads never finished: {:?}",
            rig.replies
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let replies = rig.take();
    let finished: Vec<&UploadReply> = replies
        .iter()
        .filter(|r| matches!(r, UploadReply::Finished { .. }))
        .collect();
    assert_eq!(
        finished.len(),
        2,
        "both gated uploads finish after release: {replies:?}"
    );
    let mut shut = Vec::new();
    rig.pump.shutdown(&mut shut);
}

#[test]
fn unknown_sessions_and_oversized_starts_are_refused() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let mut rig = Rig::new(&mock, dir.path());
    rig.command(UploadCommand::Cancel {
        session: UploadSession::new(99),
    });
    rig.command(UploadCommand::Retry {
        session: UploadSession::new(99),
        job: None,
    });
    rig.command(UploadCommand::Dismiss {
        session: UploadSession::new(99),
    });
    let many: Vec<(u64, PathBuf)> = (0..65).map(|i| (i + 1, dir.path().join(format!("f{i}.jpg")))).collect();
    rig.command(start(50, &many));
    let replies = rig.take();
    let refused: Vec<&UploadReply> = replies
        .iter()
        .filter(|r| matches!(r, UploadReply::Refused { .. }))
        .collect();
    assert_eq!(
        refused.len(),
        4,
        "three unknown-session + one oversized refusal: {replies:?}"
    );
    assert!(replies.iter().any(|r| matches!(
        r,
        UploadReply::Refused {
            reason: ente_sync::UploadRefusal::TooManyFiles { count: 65 },
            ..
        }
    )));
    let mut shut = Vec::new();
    rig.pump.shutdown(&mut shut);
}

/// Regression: the runner constructs the pump lazily inside its async loop
/// (`runner_upload.rs`), where building the reqwest blocking client used to
/// panic (blocking-pool handle dropped in async context). Constructing and
/// driving the pump inside a current-thread runtime — the runner's own
/// context — must build, upload, and drop without panicking. Off-runtime
/// construction (every other journey here) cannot see this.
#[test]
fn pump_constructs_and_runs_inside_the_async_loop() {
    let mock = MockServer::start();
    mock.state.release_gate();
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let file = write_file(dir.path(), "a.jpg", b"alpha-photo-bytes-0123456789");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|_| panic!("runtime"));
    let replies = runtime.block_on(async move {
        let mut rig = Rig::new(&mock, dir.path());
        rig.command(start(1, &[(1, file)]));
        rig.drive_until(|reply| matches!(reply, UploadReply::Finished { .. }));
        rig.take()
    });
    assert!(
        replies.iter().any(|reply| matches!(
            reply,
            UploadReply::Finished { job, outcome: Outcome::Uploaded(_), .. } if *job == JobId::new(1)
        )),
        "uploaded reply expected, got {replies:?}"
    );
}
