#![forbid(unsafe_code)]
//! Journal behaviour for the upload store (slice U1): attempt-bound `Settled`
//! records, authoritative-lookup override, compaction of settled pairs on
//! reopen before job-id reuse, fail-closed parsing, and private file modes.
use ente_core::crypto::SecretString;
use ente_sync::{CommitLookup, UploadStore};
use ente_upload::{
    Attempt, CommitEvidenceRecord, DedupeClaim, DuplicateKey, JobId, JournalEntry, MediaKind, Store, StoreError,
    dedupe_hash,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn evidence(file_id: i64, title: &str, hash_bytes: &[u8]) -> CommitEvidenceRecord {
    CommitEvidenceRecord {
        collection_id: 7,
        title: SecretString::new(title.into()),
        kind: MediaKind::Image,
        hash: dedupe_hash(&mut std::io::Cursor::new(hash_bytes)).unwrap_or_else(|_| panic!("hash fixture")),
        object_key: None,
        file_id: Some(file_id),
    }
}

fn journal_link(store: &UploadStore, job: u64, attempt: u64, evidence: &CommitEvidenceRecord) {
    store
        .journal(JournalEntry::Committing {
            job: JobId::new(job),
            attempt: Attempt::new(attempt),
            evidence,
        })
        .unwrap_or_else(|_| panic!("journal committing"));
}

fn journal_settled(store: &UploadStore, job: u64, attempt: u64) {
    store
        .journal(JournalEntry::Settled {
            job: JobId::new(job),
            attempt: Attempt::new(attempt),
        })
        .unwrap_or_else(|_| panic!("journal settled"));
}

#[test]
fn settled_must_match_the_committing_attempt_to_certify_a_link() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = UploadStore::new(dir.path().join("journal.jsonl")).expect("store");
    let evidence = evidence(555, "b.jpg", b"link-bytes");
    journal_link(&store, 1, 1, &evidence);
    // A later attempt's settlement must not certify this attempt's commit.
    journal_settled(&store, 1, 2);
    assert_eq!(
        store.find_commit(&evidence),
        Err(StoreError::Transient),
        "settled attempt 2 does not certify committing attempt 1"
    );
    // The matching settlement does.
    journal_settled(&store, 1, 1);
    assert_eq!(
        store.find_commit(&evidence),
        Ok(Some(555)),
        "attempt-bound pair certifies"
    );
}

#[test]
fn authoritative_lookup_overrides_a_settled_journal_pair() {
    let dir = tempfile::tempdir().expect("tempdir");
    let evidence = evidence(555, "b.jpg", b"link-bytes");
    let path = dir.path().join("journal.jsonl");
    let plain = UploadStore::new(&path).expect("plain store");
    journal_link(&plain, 1, 1, &evidence);
    journal_settled(&plain, 1, 1);
    assert_eq!(
        plain.find_commit(&evidence),
        Ok(Some(555)),
        "journal alone certifies the settled link"
    );

    let absent: CommitLookup = Arc::new(|_| Ok(None));
    let path2 = dir.path().join("journal2.jsonl");
    let routed = UploadStore::with_lookup(&path2, Some(absent)).expect("lookup store");
    journal_link(&routed, 1, 1, &evidence);
    journal_settled(&routed, 1, 1);
    assert_eq!(
        routed.find_commit(&evidence),
        Ok(None),
        "the authoritative lookup overrides the journal pair"
    );
}

fn committing_line(job: u64, attempt: u64, title: &str, hash: &str, file_id: i64) -> String {
    format!(
        "{{\"kind\":\"committing\",\"job\":{job},\"attempt\":{attempt},\"collectionID\":7,\"title\":\"{title}\",\"media\":\"image\",\"hash\":\"{hash}\",\"objectKey\":null,\"fileID\":{file_id}}}"
    )
}

#[test]
fn reopen_compacts_settled_pairs_before_job_ids_are_reused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("journal.jsonl");
    let hash1 = dedupe_hash(&mut std::io::Cursor::new(b"one")).expect("hash");
    let hash2 = dedupe_hash(&mut std::io::Cursor::new(b"two")).expect("hash");
    let settled_pair = committing_line(1, 1, "one.jpg", hash1.as_str(), 555);
    let lone = committing_line(2, 3, "two.jpg", hash2.as_str(), 777);
    std::fs::write(
        &path,
        format!("{settled_pair}\n{{\"kind\":\"settled\",\"job\":1,\"attempt\":1}}\n{lone}\n"),
    )
    .expect("seed journal");

    let store = UploadStore::new(&path).expect("reopen");
    let rewritten = std::fs::read_to_string(&path).expect("read journal");
    assert_eq!(
        rewritten.lines().count(),
        1,
        "only the unsettled committing record survives: {rewritten:?}"
    );
    assert!(rewritten.contains("\"job\":2"), "lone committing record kept");

    // The compacted pair no longer certifies (its job id is free for reuse), and
    // the lone committing record still refuses to guess absence.
    let pair_evidence = evidence(555, "one.jpg", b"one");
    assert_eq!(
        store.find_commit(&pair_evidence),
        Ok(None),
        "compacted pair yields no certification"
    );
    let lone_evidence = evidence(777, "two.jpg", b"two");
    assert_eq!(store.find_commit(&lone_evidence), Err(StoreError::Transient));
}

#[test]
fn reopen_preserves_unsettled_committing_records() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("journal.jsonl");
    let evidence = evidence(555, "b.jpg", b"link-bytes");
    {
        let store = UploadStore::new(&path).expect("store");
        journal_link(&store, 1, 1, &evidence);
    }
    let reopened = UploadStore::new(&path).expect("reopen");
    assert_eq!(
        reopened.find_commit(&evidence),
        Err(StoreError::Transient),
        "an unsettled committing record survives reopen and stays inconclusive"
    );
}

#[test]
fn journal_records_without_attempt_fail_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let settled_no_attempt = dir.path().join("a.jsonl");
    std::fs::write(&settled_no_attempt, "{\"kind\":\"settled\",\"job\":1}\n").expect("seed");
    assert!(
        matches!(UploadStore::new(&settled_no_attempt), Err(StoreError::Corrupt)),
        "settled without attempt is corrupt, never certifiable"
    );
    let garbage = dir.path().join("b.jsonl");
    std::fs::write(&garbage, "not json\n").expect("seed");
    assert!(matches!(UploadStore::new(&garbage), Err(StoreError::Corrupt)));
}

#[cfg(unix)]
#[test]
fn journal_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("journal.jsonl");
    let store = UploadStore::new(&path).expect("store");
    let evidence = evidence(555, "b.jpg", b"link-bytes");
    journal_link(&store, 1, 1, &evidence);
    journal_settled(&store, 1, 1);
    let mode = std::fs::metadata(&path).expect("metadata").permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "journal is owner-only");
    // Compaction rewrite keeps the private mode.
    let _reopened = UploadStore::new(&path).expect("reopen");
    let mode = std::fs::metadata(&path).expect("metadata").permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "compacted journal stays owner-only");
}

#[test]
fn repoll_never_consults_the_seeder() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = UploadStore::new(dir.path().join("journal.jsonl")).expect("store");
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    store.set_duplicate_seeder(Some(Arc::new(move |_key: &DuplicateKey<'_>| {
        counted.fetch_add(1, Ordering::SeqCst);
        None
    })));
    let hash = dedupe_hash(&mut std::io::Cursor::new(b"wait-bytes")).expect("hash fixture");
    let key = DuplicateKey {
        title: "wait.jpg",
        kind: MediaKind::Image,
        hash: &hash,
    };
    assert!(
        matches!(store.find_duplicate(&key), Ok(None)),
        "first check consults the seeder once"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Another job holds the claim: the waiter's re-polls are memory-only.
    assert!(
        matches!(store.claim_duplicate(JobId::new(1), &key), DedupeClaim::Fresh),
        "first job claims"
    );
    for _ in 0..50 {
        assert!(matches!(
            store.claim_duplicate(JobId::new(2), &key),
            DedupeClaim::Waiting
        ));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1, "re-polls never rescan the replica");
    // The winner's commit becomes visible to the same atomic claim.
    store.note_committed("wait.jpg", MediaKind::Image, &hash, 555, 7, None);
    match store.claim_duplicate(JobId::new(2), &key) {
        DedupeClaim::Duplicate(found) => assert_eq!(found.file_id, 555),
        other => panic!("expected Duplicate after commit, got {other:?}"),
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1, "still no seeder consultation");
}
