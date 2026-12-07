use super::*;
use crate::CredentialStorage;
use crate::session::{Fault, FenceReason, test_vault_with_session};
use crate::tests::replica_with_file;
use anyhow::Context;
use ente_core::{
    Session,
    crypto::{Key, SecretKey},
    http::{Api, ApiConfig, Http},
};
use std::time::Duration;

const ORIGIN: &str = "https://test.invalid";

fn client(user_id: i64) -> Result<Arc<Client>> {
    Ok(Arc::new(Client {
        session: Session::new(
            ApiConfig::new(ORIGIN.into()),
            user_id,
            Key::generate(),
            Key::generate(),
            SecretKey::try_from_slice(&[4; 32])?,
        )?,
        thumbnails: Api::new(Http::new()?, ApiConfig::new(ORIGIN.into())),
        production: false,
    }))
}

/// A signed-in runner whose replica holds file 33 and whose vault holds a session.
pub(super) fn signed_in_runner(dir: &std::path::Path) -> Result<Runner> {
    let config = Config {
        endpoint: ORIGIN.into(),
        data_dir: dir.join("data"),
        cache_dir: dir.join("cache"),
        thumbnail_cache_bytes: 1 << 20,
        plaintext_session_fallback: true,
    };
    crate::session::private_dir(&config.data_dir)?;
    crate::session::private_dir(&config.cache_dir)?;
    let vault = Arc::new(test_vault_with_session(&config.data_dir, ORIGIN, 7)?);
    let events = Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| ()),
        drained: Arc::new(tokio::sync::Notify::new()),
    };
    let mut runner = Runner::new(config, vault, events, Arc::new(AtomicU64::new(0)), 1)?;
    runner.store = Arc::new(Mutex::new(replica_with_file(33)?));
    crate::enter_owner_cache(&runner.config.cache_dir, &replica_owner(ORIGIN, 7))?;
    runner.scheduler = Scheduler::new(Some(client(7)?));
    runner.auth = AuthState::SignedIn {
        user_id: 7,
        resumed: true,
    };
    Ok(runner)
}

fn drain(runner: &Runner) -> Vec<Event> {
    lock(&runner.events.queue).drain(..).collect()
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn sign_out_that_cannot_be_recorded_changes_nothing_and_can_be_retried() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let thumb = runner.cache_of(7)?.join("33.jpg");
    crate::session::private_write(&thumb, b"jpeg")?;
    let data = runner.config.data_dir.clone();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o500))?;
    if std::fs::write(data.join("probe"), b"").is_ok() {
        return Ok(()); // Permissions are not enforced (running as root).
    }
    tokio::time::timeout(Duration::from_secs(5), runner.apply(EngineEvent::SignOut))
        .await
        .expect("sign-out apply finished despite unwritable data dir");
    let events = drain(&runner);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700))?;
    assert_eq!(runner.auth, AuthState::SignOutFailed);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::AuthChanged(AuthState::SignedOut))),
        "{events:?}"
    );
    // Nothing was half-cleaned: credentials, replica and cache are intact.
    assert_eq!(runner.vault.load()?.context("credentials removed")?.user_id, 7);
    assert_eq!(lock(&runner.store).counts()?.files, 1);
    assert!(thumb.exists());
    // The session is kept so that the retry can revoke it.
    assert!(matches!(
        runner.scheduler.step(EngineEvent::SignOut)[..],
        [EngineEffect::SignedOut { session: Some(_) }]
    ));
    // The retry (here without revocation, which needs the network) completes the logout.
    tokio::time::timeout(Duration::from_secs(5), runner.sign_out(None))
        .await
        .expect("retry sign-out finished after permissions restored");
    assert_eq!(runner.auth, AuthState::SignedOut);
    assert!(runner.vault.load()?.is_none());
    assert_eq!(lock(&runner.store).counts()?.files, 0);
    assert!(!thumb.exists());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn sign_out_resets_the_removal_ledger() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    lock(&runner.removal_ledger).record(0, (0..crate::removal::MAX_REMOVAL_IDS as i64 + 1).collect());
    assert!(lock(&runner.removal_ledger).overflowed(), "fixture must overflow");
    tokio::time::timeout(Duration::from_secs(5), runner.sign_out(None))
        .await
        .expect("sign-out finished");
    assert!(
        !lock(&runner.removal_ledger).overflowed(),
        "ledger overflow survived sign-out"
    );
    assert!(lock(&runner.removal_ledger).tracked().is_empty());
    Ok(())
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn sign_out_stays_retryable_until_decrypted_cache_is_removed() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let owner = runner.cache_of(7)?;
    crate::session::private_write(&owner.join("33.jpg"), b"jpeg")?;
    std::fs::set_permissions(&owner, std::fs::Permissions::from_mode(0o500))?;
    if std::fs::write(owner.join("probe"), b"").is_ok() {
        return Ok(()); // Permissions are not enforced (running as root).
    }
    tokio::time::timeout(Duration::from_secs(5), runner.sign_out(None))
        .await
        .expect("first sign-out finished despite unwritable cache");
    std::fs::set_permissions(&owner, std::fs::Permissions::from_mode(0o700))?;
    assert_eq!(runner.auth, AuthState::SignOutFailed);
    assert!(
        runner.vault.signed_out(),
        "sign-out record removed before cleanup finished"
    );
    assert!(runner.vault.load()?.is_none());
    tokio::time::timeout(Duration::from_secs(5), runner.sign_out(None))
        .await
        .expect("retry sign-out finished after cache permissions restored");
    assert_eq!(runner.auth, AuthState::SignedOut);
    assert!(!owner.exists());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_thumbnail_write_counts_toward_byte_budget() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    runner.scheduler.step(EngineEvent::Thumbnails {
        requests: vec![
            crate::ThumbRequest { id: 1, token: 10 },
            crate::ThumbRequest { id: 2, token: 20 },
        ],
        priority: 1,
        generation: 1,
        current: 1,
    });
    // The effects are deliberately not performed: no job runs, two stay active so the
    // batch is not idle and only counted bytes can trigger the trim below.
    let ticket = runner
        .scheduler
        .step(EngineEvent::Pump { current: 1, backlog: 0 })
        .into_iter()
        .find_map(|e| match e {
            EngineEffect::StartMedia { ticket, .. } => Some(ticket),
            _ => None,
        })
        .context("no thumbnail started")?;
    // Detached writes from aborted jobs land with no task left to report them. Their
    // completions carry no payload; the gate still saw every byte.
    let cache = runner.cache_of(7)?;
    let epoch = runner.gate.epoch();
    let bytes = vec![7u8; crate::engine::TRIM_EVERY_BYTES];
    runner.gate.write(epoch, &cache.join("9.jpg"), &bytes)?;
    runner.gate.write(epoch, &cache.join("10.jpg"), &[1u8; 1024])?;
    // The tracked total (the gate's accounting) equals the summed on-disk size.
    let on_disk: u64 = std::fs::read_dir(&cache)?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()?.to_str()? == "jpg").then(|| std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0))
        })
        .sum();
    assert_eq!(runner.gate.take_unclaimed() as u64, on_disk);
    assert_eq!(on_disk, bytes.len() as u64 + 1024);
    // A later completion folds newly completed bytes the same way: land another
    // detached write, then prove the trim it triggers through a loud failure.
    runner.gate.write(epoch, &cache.join("11.jpg"), &bytes)?;
    std::fs::remove_dir_all(cache)?;
    runner.generation.store(2, Ordering::Release); // the UI moved on mid-write
    let id = runner.media.spawn(std::future::pending()).id();
    runner
        .media_finished(Ok((
            id,
            Completed {
                ticket,
                result: Ok(None),
            },
        )))
        .await;
    assert!(
        drain(&runner).iter().any(|e| matches!(
            e,
            Event::Error {
                operation: Operation::Cache,
                ..
            }
        )),
        "folded bytes did not reach the trim budget after the generation change"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn failed_thumbnail_reports_its_id_and_generation() -> Result<()> {
    use std::time::Duration;
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    // File 33's stored envelope ("{}") cannot be opened, so the fetch fails offline.
    runner.generation.store(4, Ordering::Release);
    tokio::time::timeout(
        Duration::from_secs(5),
        runner.apply(EngineEvent::Thumbnails {
            requests: vec![crate::ThumbRequest { id: 33, token: 330 }],
            priority: 1,
            generation: 4,
            current: 4,
        }),
    )
    .await
    .expect("thumbnail request applied");
    tokio::time::timeout(
        Duration::from_secs(5),
        runner.apply(EngineEvent::Pump { current: 4, backlog: 0 }),
    )
    .await
    .expect("pump started the thumbnail job");
    let done = tokio::time::timeout(Duration::from_secs(5), runner.media.join_next_with_id())
        .await
        .expect("thumbnail job finished")
        .context("no job started")?;
    tokio::time::timeout(Duration::from_secs(5), runner.media_finished(done))
        .await
        .expect("thumbnail completion published");
    let events = drain(&runner);
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::ThumbnailFailed {
                id: 33,
                generation: 4,
                ..
            }
        )),
        "{events:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn resume_reports_storage_after_sign_in() -> Result<()> {
    // the UI leaves `Booting` on `AuthChanged` and records the storage backend
    // from the event that follows; the reverse order would be dropped on the boot
    // screen, leaving the new session without its storage status.
    let dir = tempfile::tempdir()?;
    let config = Config {
        endpoint: ORIGIN.into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 1 << 20,
        plaintext_session_fallback: true,
    };
    crate::session::private_dir(&config.data_dir)?;
    crate::session::private_dir(&config.cache_dir)?;
    let vault = Arc::new(test_vault_with_session(&config.data_dir, ORIGIN, 7)?);
    let events = Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| ()),
        drained: Arc::new(tokio::sync::Notify::new()),
    };
    let mut runner = Runner::new(config, vault, events, Arc::new(AtomicU64::new(0)), 1)?;
    tokio::time::timeout(std::time::Duration::from_secs(5), runner.resume())
        .await
        .expect("resume finished")?;
    assert!(matches!(
        runner.auth,
        AuthState::SignedIn {
            user_id: 7,
            resumed: true
        }
    ));
    let drained = drain(&runner);
    let kinds: Vec<&str> = drained
        .iter()
        .map(|e| match e {
            Event::AuthChanged(_) => "auth",
            Event::SessionStorage(_) => "storage",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["auth", "storage"]);
    assert!(matches!(
        drained[1],
        Event::SessionStorage(CredentialStorage::PlaintextFile)
    ));
    Ok(())
}

/// A runner whose vault carries `reason`'s fence and whose next cleanup fails.
fn fenced_runner(dir: &std::path::Path, reason: FenceReason) -> Result<Runner> {
    let config = Config {
        endpoint: ORIGIN.into(),
        data_dir: dir.join("data"),
        cache_dir: dir.join("cache"),
        thumbnail_cache_bytes: 1 << 20,
        plaintext_session_fallback: true,
    };
    crate::session::private_dir(&config.data_dir)?;
    crate::session::private_dir(&config.cache_dir)?;
    let vault = Arc::new(test_vault_with_session(&config.data_dir, ORIGIN, 7)?);
    vault.mark_signed_out(reason)?;
    vault.fail_next(Fault::Clear);
    let events = Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| ()),
        drained: Arc::new(tokio::sync::Notify::new()),
    };
    Runner::new(config, vault, events, Arc::new(AtomicU64::new(0)), 1)
}

/// CodeRabbit review 6185893793: a failed save's fence must not make an ordinary login
/// retry depend on finishing the previous cleanup. The fence still blocks resume, and the
/// login's own save repeats the cleanup before writing credentials.
#[tokio::test(flavor = "current_thread")]
async fn restart_with_pending_save_cleanup_presents_sign_in_and_refuses_to_resume() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fenced_runner(dir.path(), FenceReason::UnconfirmedSave)?;
    tokio::time::timeout(Duration::from_secs(5), runner.resume())
        .await
        .expect("resume finished")?;
    assert_eq!(runner.auth, AuthState::SignedOut, "unfinished cleanup blocked sign-in");
    assert!(
        runner.vault.signed_out(),
        "the fence was removed before cleanup finished"
    );
    assert!(runner.vault.load()?.is_none(), "an unconfirmed record resumed");
    let drained = drain(&runner);
    assert!(
        drained.iter().any(|e| matches!(
            e,
            Event::Error {
                operation: Operation::LogoutStorage,
                ..
            }
        )),
        "cleanup failure was not reported: {drained:?}"
    );
    assert!(
        drained
            .iter()
            .any(|e| matches!(e, Event::AuthChanged(AuthState::SignedOut))),
        "{drained:?}"
    );
    // The retry the old `SignOutFailed` state refused is admitted; the vault is untouched
    // until the login's own save runs its cleanup.
    let ticket = AuthTicket {
        generation: 1,
        attempt: 1,
    };
    runner
        .start_auth(
            ticket,
            runner.clock.now() + Duration::from_secs(30),
            AuthCommand::LoginStart {
                email: "user@example.com".into(),
            },
        )
        .await;
    assert_eq!(runner.auth, AuthState::Busy, "a new login was refused");
    runner.teardown().await;
    Ok(())
}

/// An explicit logout whose cleanup failed keeps the logout retry; it is not a failed save.
#[tokio::test(flavor = "current_thread")]
async fn restart_with_an_unfinished_logout_requires_logout_retry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fenced_runner(dir.path(), FenceReason::Logout)?;
    // `Logout` writes an empty fence, the legacy representation.
    tokio::time::timeout(Duration::from_secs(5), runner.resume())
        .await
        .expect("resume finished")?;
    assert_eq!(
        runner.auth,
        AuthState::SignOutFailed,
        "unfinished logout admitted a new login"
    );
    assert_eq!(runner.vault.fence_reason(), FenceReason::Logout);
    assert!(runner.vault.signed_out());
    assert!(runner.vault.load()?.is_none());
    let (next, effect) = auth::step(&runner.auth, AuthEvent::Start);
    assert_eq!(next, AuthState::SignOutFailed);
    assert!(effect.is_none(), "a new login was admitted during an unfinished logout");
    let (next, effect) = auth::step(&runner.auth, AuthEvent::Logout);
    assert_eq!(next, AuthState::SignedOut);
    assert!(effect.is_some(), "the logout retry was not offered");
    Ok(())
}

/// If an unconfirmed save's fence is present and the user logs out, the fence becomes a
/// logout fence so the next start retries the logout, not a login.
#[tokio::test(flavor = "current_thread")]
async fn logout_rewrites_an_unconfirmed_save_fence_as_logout() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    runner.vault.mark_signed_out(FenceReason::UnconfirmedSave)?;
    tokio::time::timeout(Duration::from_secs(5), runner.sign_out(None))
        .await
        .expect("sign-out finished");
    assert_eq!(runner.vault.fence_reason(), FenceReason::Logout);
    Ok(())
}

/// CodeRabbit 6190235109: the durable fence removal does parent fsync work; it must run on
/// the blocking pool, not the async runtime thread.
#[tokio::test(flavor = "current_thread")]
async fn resume_removes_the_fence_on_a_blocking_thread() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        endpoint: ORIGIN.into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 1 << 20,
        plaintext_session_fallback: true,
    };
    crate::session::private_dir(&config.data_dir)?;
    crate::session::private_dir(&config.cache_dir)?;
    let vault = Arc::new(Vault::with_entry(
        Some(keyring::Entry::new_with_credential(Box::new(
            keyring::mock::MockCredential::default(),
        ))),
        &config.data_dir,
        ORIGIN,
        true,
    ));
    vault.mark_signed_out(FenceReason::UnconfirmedSave)?;
    let events = Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| ()),
        drained: Arc::new(tokio::sync::Notify::new()),
    };
    let mut runner = Runner::new(config, vault, events, Arc::new(AtomicU64::new(0)), 1)?;
    let runtime_thread = std::thread::current().id();
    runner.vault.clear_fence_threads();
    tokio::time::timeout(Duration::from_secs(5), runner.resume())
        .await
        .expect("resume finished")?;
    assert!(!runner.vault.signed_out(), "the fence was not removed");
    let threads = runner.vault.fence_read_threads();
    assert!(!threads.is_empty(), "the fence was not touched");
    assert!(
        threads.iter().all(|thread| *thread != runtime_thread),
        "the fence removal ran on the async runtime thread"
    );
    Ok(())
}

/// CodeRabbit 6189309749: the fence reason is `fs::read`; it must not run on the engine's
/// async thread. A current-thread runtime makes the test thread the runtime thread.
#[tokio::test(flavor = "current_thread")]
async fn resume_reads_the_fence_on_a_blocking_thread() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fenced_runner(dir.path(), FenceReason::UnconfirmedSave)?;
    let runtime_thread = std::thread::current().id();
    runner.vault.clear_fence_threads();
    tokio::time::timeout(Duration::from_secs(5), runner.resume())
        .await
        .expect("resume finished")?;
    let reads = runner.vault.fence_read_threads();
    assert!(!reads.is_empty(), "resume did not read the fence reason");
    assert!(
        reads.iter().all(|thread| *thread != runtime_thread),
        "the fence reason was read on the async runtime thread"
    );
    Ok(())
}

#[test]
fn login_reports_storage_after_sign_in_without_network() -> Result<()> {
    // Exercise the actual emitter called by LoginStep::Complete, using a fixture runner.
    for storage in [
        CredentialStorage::Keyring,
        CredentialStorage::PlaintextFile,
        CredentialStorage::MemoryOnly,
    ] {
        let dir = tempfile::tempdir()?;
        let mut runner = signed_in_runner(dir.path())?;
        runner.auth = AuthState::Busy;
        runner.finish_login(7, storage);
        let events = drain(&runner);
        assert!(
            matches!(events.as_slice(), [Event::AuthChanged(AuthState::SignedIn { user_id: 7, resumed: false }), Event::SessionStorage(s)] if *s == storage)
        );
        assert!(matches!(
            runner.auth,
            AuthState::SignedIn {
                user_id: 7,
                resumed: false
            }
        ));
    }
    Ok(())
}

#[test]
fn viewer_init_failure_preserves_pending_sign_out_resume() {
    let output = crate::tests::isolated_case("runner::tests::viewer_initialization_failure_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
#[tokio::test]
#[ignore = "isolated child invoked by viewer_init_failure_preserves_pending_sign_out_resume"]
async fn viewer_initialization_failure_child() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        endpoint: ORIGIN.into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 1 << 20,
        plaintext_session_fallback: true,
    };
    crate::session::private_dir(&config.data_dir)?;
    crate::session::private_dir(&config.cache_dir)?;
    let cached = config.cache_dir.join("old.jpg");
    std::fs::write(&cached, b"fixture")?;
    let vault = Arc::new(test_vault_with_session(&config.data_dir, ORIGIN, 7)?);
    vault.mark_signed_out(FenceReason::Logout)?;
    // `load()` returns None from the sign-out marker alone, so pin the durable
    // side effect directly: exactly one plaintext fallback exists now.
    let data_dir = config.data_dir.clone();
    let fallbacks = move || -> Result<Vec<std::path::PathBuf>> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&data_dir)? {
            let path = entry?.path();
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            if name.starts_with("session-") && path.extension().and_then(|extension| extension.to_str()) == Some("json")
            {
                found.push(path);
            }
        }
        Ok(found)
    };
    assert_eq!(fallbacks()?.len(), 1, "fixture did not write its fallback session");
    let events = Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| {}),
        drained: Arc::new(tokio::sync::Notify::new()),
    };
    let mut runner = Runner::new_with_viewer(
        config,
        vault.clone(),
        events,
        Arc::new(AtomicU64::new(0)),
        1,
        |events, clock| {
            crate::viewer::ViewerRunner::with_lane(events, clock, |_| {
                Err(std::io::Error::other("fixture worker initialization failure"))
            })
        },
    )?;
    runner.store = Arc::new(Mutex::new(replica_with_file(33)?));
    runner.resume().await?;
    assert_eq!(runner.auth, AuthState::SignedOut);
    // The startup drain below only looks for `Timeline`: without this assertion
    // a resume that stops publishing `AuthChanged(SignedOut)` still passes.
    assert!(
        lock(&runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::AuthChanged(AuthState::SignedOut))),
        "startup did not publish its signed-out event"
    );
    lock(&runner.events.queue).clear();
    assert_eq!(lock(&runner.store).counts()?.files, 0);
    assert!(!cached.exists());
    assert!(vault.load()?.is_none());
    assert!(
        fallbacks()?.is_empty(),
        "sign-out cleanup reported success without removing its fallback file"
    );
    runner.scheduler = Scheduler::new(Some(client(7)?));
    runner.auth = AuthState::SignedIn {
        user_id: 7,
        resumed: false,
    };
    runner.command(Command::LoadTimeline { limit: 1, offset: 0 }).await?;
    assert!(
        drain(&runner)
            .iter()
            .any(|e| matches!(e, Event::Timeline(files) if files.is_empty()))
    );
    runner
        .command(Command::Viewer(crate::viewer::ViewerCommand::Decode {
            ticket: crate::ViewerTicket {
                generation: 1,
                attempt: 1,
                file_id: 33,
            },
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            max_bytes: 4,
            source: crate::viewer::DecodeSource::Synthetic { seed: 1 },
        }))
        .await?;
    assert!(drain(&runner).into_iter().any(|e| match e {
        Event::Viewer(reply) => matches!(
            reply.take(),
            Some(crate::ViewerAnswer::Failed(crate::ViewerFailure::Unavailable))
        ),
        _ => false,
    }));
    runner.teardown().await;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn review_probe_two_pages_of_one_album_both_answered() -> Result<()> {
    use crate::{Query, QueryRequest, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let generation = runner.worker_generation;
    let page0 = Query::AlbumFiles {
        collection: 1,
        limit: 100,
        offset: 0,
    };
    let page1 = Query::AlbumFiles {
        collection: 1,
        limit: 100,
        offset: 100,
    };
    runner.start_query(QueryRequest {
        ticket: QueryTicket { generation, attempt: 1 },
        query: page0,
    });
    runner.start_query(QueryRequest {
        ticket: QueryTicket { generation, attempt: 2 },
        query: page1,
    });
    while let Some(done) = runner.queries.join_next_with_id().await {
        runner.query_finished(done).await;
    }
    let answers = drain(&runner)
        .into_iter()
        .filter_map(|event| match event {
            Event::QueryAnswer { ticket, query, .. } => Some((ticket.attempt, query)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 2, "both pages are owed an answer: {answers:?}");
    assert!(answers.contains(&(1, page0)));
    assert!(answers.contains(&(2, page1)));

    // Another worker generation and attempt zero are stale and change nothing.
    runner.start_query(QueryRequest {
        ticket: QueryTicket {
            generation: generation + 1,
            attempt: 3,
        },
        query: page0,
    });
    runner.start_query(QueryRequest {
        ticket: QueryTicket { generation, attempt: 0 },
        query: page0,
    });
    assert!(runner.queries.is_empty(), "stale requests spawn no work");
    assert!(drain(&runner).is_empty());
    runner.teardown().await;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn sign_out_retires_query_work_before_publishing_answers() -> Result<()> {
    use crate::{Query, QueryRequest, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let generation = runner.worker_generation;
    runner.start_query(QueryRequest {
        ticket: QueryTicket { generation, attempt: 1 },
        query: Query::Archive { limit: 10, offset: 0 },
    });
    runner.sign_out(None).await;
    assert!(runner.queries.is_empty(), "sign-out must retire query work");
    // Draining the retired set must publish nothing: the old session owns no answers.
    while let Some(done) = runner.queries.join_next_with_id().await {
        runner.query_finished(done).await;
    }
    assert!(
        !drain(&runner)
            .into_iter()
            .any(|event| matches!(event, Event::QueryAnswer { .. })),
        "no query answer may follow SignedOut"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn query_admission_is_bounded_by_permits() -> Result<()> {
    use crate::{Query, QueryFailure, QueryRequest, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let generation = runner.worker_generation;
    let request = |attempt| QueryRequest {
        ticket: QueryTicket { generation, attempt },
        query: Query::Archive { limit: 1, offset: 0 },
    };
    // Hold the store so every admitted read stays inside its blocking closure and keeps a
    // permit; the 17th request must then receive an explicit Busy answer.
    let store = runner.store.clone();
    let guard = lock(&store);
    for attempt in 1..=16 {
        runner.start_query(request(attempt));
    }
    runner.start_query(request(17));
    let busy = drain(&runner)
        .into_iter()
        .filter(|event| matches!(event, Event::QueryAnswer { ticket, result: Err(QueryFailure::Busy), .. } if ticket.attempt == 17))
        .count();
    assert_eq!(busy, 1, "a request beyond the permit budget gets one Busy answer");
    drop(guard);
    // Every read has finished and released its permit, but none is joined yet: the
    // unpublished results still count, so the next request is Busy, not a 17th entry.
    drop(runner.query_permits.clone().acquire_many_owned(16).await?);
    runner.start_query(request(18));
    assert!(
        matches!(&drain(&runner)[..], [Event::QueryAnswer { ticket, result: Err(QueryFailure::Busy), .. }] if ticket.attempt == 18)
    );
    while let Some(done) = runner.queries.join_next_with_id().await {
        runner.query_finished(done).await;
    }
    let answers = drain(&runner)
        .into_iter()
        .filter(|event| matches!(event, Event::QueryAnswer { .. }))
        .count();
    assert_eq!(answers, 16, "the 16 admitted reads each answer once");
    runner.teardown().await;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn equal_tickets_from_two_callers_echo_their_distinct_queries() -> Result<()> {
    use crate::{Query, QueryRequest, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let shared_ticket = QueryTicket {
        generation: runner.worker_generation,
        attempt: 1,
    };
    let archive = Query::Archive { limit: 1, offset: 0 };
    let hidden = Query::Hidden { limit: 1, offset: 0 };
    runner.start_query(QueryRequest {
        ticket: shared_ticket,
        query: archive,
    });
    runner.start_query(QueryRequest {
        ticket: shared_ticket,
        query: hidden,
    });
    while let Some(done) = runner.queries.join_next_with_id().await {
        runner.query_finished(done).await;
    }
    let answers = drain(&runner)
        .into_iter()
        .filter_map(|event| match event {
            Event::QueryAnswer { ticket, query, .. } => Some((ticket, query)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 2);
    assert!(answers.contains(&(shared_ticket, archive)));
    assert!(answers.contains(&(shared_ticket, hidden)));
    runner.teardown().await;
    Ok(())
}

#[path = "runner_viewer_tests.rs"]
mod viewer;
