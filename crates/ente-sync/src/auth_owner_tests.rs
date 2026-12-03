//! Publish-point replica-owner tests: failure coupling and stop/resume.
use super::*;

#[tokio::test]
async fn owner_write_error_still_creates_the_cache_and_publishes() -> Result<()> {
    // `set_owner` and `enter_owner_cache` are independent: a locked replica fails
    // the row write, but the healthy cache must still get its owner directory or
    // every thumbnail and full-file write fails for the session.
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    // The signed-in fixture seeds an in-memory replica; use the file-backed one
    // so a second connection can hold a real SQLite write lock.
    let db = runner.config.data_dir.join("replica.sqlite3");
    runner.store = Arc::new(Mutex::new(Store::open(&db)?));
    let locker: Arc<Mutex<Option<rusqlite::Connection>>> = Arc::new(Mutex::new(None));
    let hold = locker.clone();
    let barrier = Arc::new(Barrier {
        after_hook: Some(Arc::new(move || {
            let conn = rusqlite::Connection::open(&db).expect("fixture locker connection");
            conn.execute_batch("BEGIN EXCLUSIVE").expect("fixture exclusive lock");
            *lock(&hold) = Some(conn);
        })),
        ..Barrier::default()
    });
    start(&mut runner, FakeClock::new(), barrier, async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    finish(&mut runner).await;
    drop(lock(&locker).take());
    let events = drain(&runner);
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::Error {
                operation: Operation::RecordReplicaOwner,
                ..
            }
        )),
        "{events:?}"
    );
    assert!(
        matches!(
            events.iter().find(|e| matches!(e, Event::AuthResult { .. })),
            Some(Event::AuthResult {
                outcome: AuthOutcome::SignedIn { user_id: 9, .. },
                ..
            })
        ),
        "{events:?}"
    );
    assert_eq!(lock(&runner.store).owner()?, None);
    assert!(runner.cache_of(9)?.is_dir());
    Ok(())
}

#[tokio::test]
async fn stop_before_publish_leaves_replica_ownerless_and_resume_claims_it() -> Result<()> {
    // Stop while the worker is gated after the committed save: nothing published
    // the owner, so the replica stays ownerless with no cache dir. Resume must
    // claim the saved account and recreate both.
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let barrier = Arc::new(Barrier {
        after: Some(gate.clone()),
        ..Barrier::default()
    });
    start(&mut runner, FakeClock::new(), barrier.clone(), async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the after-commit gate");
    tokio::time::timeout(Duration::from_secs(5), runner.teardown())
        .await
        .expect("runner tore down before publication");
    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified())
        .await
        .expect("worker finished after teardown");
    assert_eq!(lock(&runner.store).owner()?, None);
    assert!(!runner.cache_of(9)?.is_dir());
    assert_eq!(runner.vault.load()?.unwrap().user_id, 9);

    tokio::time::timeout(Duration::from_secs(5), runner.resume())
        .await
        .expect("resume finished")?;
    assert_eq!(lock(&runner.store).owner()?.as_deref(), Some("https://test.invalid#9"));
    assert!(runner.cache_of(9)?.is_dir());
    Ok(())
}
