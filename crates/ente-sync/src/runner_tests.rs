use super::*;
use crate::CredentialStorage;
use crate::session::test_vault_with_session;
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

/// Real production command -> streaming HTTP/decryption -> lease -> native decode.
/// Both HTTP endpoints are a loopback mock; this never contacts an Ente account.
#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_command_fetches_with_progress_then_decodes_the_leased_file() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::Complete).await
}

#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_refuses_oversized_download_before_streaming() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::DeclaredOversized).await
}

#[tokio::test]
async fn viewer_engine_caps_stream_with_lying_length() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::StreamedOversized).await
}

#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_refuses_fetch_hidden_while_streaming() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::HiddenMidStream).await
}
#[derive(Clone, Copy)]
enum ViewerTransfer {
    Complete,
    DeclaredOversized,
    StreamedOversized,
    HiddenMidStream,
}
async fn viewer_engine_fetch(case: ViewerTransfer) -> Result<()> {
    let oversized = matches!(
        case,
        ViewerTransfer::DeclaredOversized | ViewerTransfer::StreamedOversized
    );
    let streamed = matches!(case, ViewerTransfer::StreamedOversized);
    let hide = matches!(case, ViewerTransfer::HiddenMidStream);
    use crate::{
        ViewerAnswer, ViewerTicket,
        viewer::{DecodeSource, ViewerCommand},
    };
    use ente_core::{
        b64,
        crypto::{blob, secretbox},
    };
    use std::io::{Read, Write};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let origin = format!("http://{}", listener.local_addr()?);
    let master = Key::generate();
    let collection_key = Key::generate();
    let file_key = Key::generate();
    let ck = secretbox::encrypt(collection_key.as_bytes(), &master);
    let fk = secretbox::encrypt(file_key.as_bytes(), &collection_key);
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(8, 6).write_to(&mut png, image::ImageFormat::Png)?;
    let encrypted = blob::encrypt(&png.into_inner(), &file_key)?;
    let collection = serde_json::json!({ "id":1,"owner":{"id":7},"encryptedKey":b64::encode(&ck.encrypted_data),"keyDecryptionNonce":b64::encode(ck.nonce.as_bytes()),"name":"Album","type":"album","updationTime":1 });
    let remote = serde_json::json!({"id":33,"ownerID":7,"collectionID":1,"encryptedKey":b64::encode(&fk.encrypted_data),"keyDecryptionNonce":b64::encode(fk.nonce.as_bytes()),"file":{"decryptionHeader":b64::encode(encrypted.decryption_header.as_bytes()),"objectKey":"full"},"metadata":{"decryptionHeader":"","encryptedData":""},"isDeleted":false,"updationTime":1 });
    let mut store = replica_with_file(33)?;
    store.apply_collections(
        &[(
            1,
            Some(ente_store::Collection {
                id: 1,
                name: "Album".into(),
                kind: "album".into(),
                visibility: "visible".into(),
                remote_json: collection.to_string(),
            }),
        )],
        &[],
        2,
    )?;
    let file = store.timeline(1, 0)?.remove(0);
    store.apply_files(
        1,
        &[ente_store::FileChange {
            id: 33,
            file: Some(file),
            remote_json: remote.to_string(),
        }],
        &[],
        2,
    )?;
    runner.store = Arc::new(Mutex::new(store));
    let client = Arc::new(Client {
        session: Session::new(
            ApiConfig::new(origin.clone()),
            7,
            master,
            Key::generate(),
            SecretKey::try_from_slice(&[4; 32])?,
        )?,
        thumbnails: Api::new(Http::new()?, ApiConfig::new(origin.clone())),
        production: false,
    });
    runner.scheduler = Scheduler::new(Some(client));
    let (release, blocked) = std::sync::mpsc::sync_channel(0);
    let during = Arc::new(tokio::sync::Notify::new());
    let entered = during.clone();
    let server = std::thread::Builder::new()
        .name("viewer-loopback".into())
        .spawn(move || -> Result<()> {
            // Watchdogs bound EOF/read failures; the gate, rather than elapsed time,
            // synchronizes the actual downloading step against the dispatcher.
            for (index, body) in [
                serde_json::json!({"url":format!("{origin}/blob")})
                    .to_string()
                    .into_bytes(),
                encrypted.encrypted_data,
            ].into_iter().enumerate() {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(10)))?;
                let mut request = vec![];
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte)?;
                    request.push(byte[0]);
                }
                let expected = if index == 0 { b"GET /files/download/v3/33 HTTP/1.1\r\n".as_slice() } else { b"GET /blob HTTP/1.1\r\n".as_slice() };
                assert!(request.starts_with(expected), "unexpected mock method/path");
                if streamed && index == 1 {
                    // Chunked framing overrides the deliberately false length. Two
                    // chunks that each fit the one-byte fetch limit still exceed
                    // it together, so only a cumulative byte count rejects this
                    // stream. The test observes the first chunk's progress before
                    // releasing the second.
                    write!(stream, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\nConnection: close\r\n\r\n1\r\n")?;
                    stream.write_all(&body[..1])?;
                    stream.write_all(b"\r\n")?;
                    entered.notify_one(); blocked.recv_timeout(Duration::from_secs(10))?;
                    write!(stream, "1\r\n")?;
                    stream.write_all(&body[1..2])?;
                    stream.write_all(b"\r\n0\r\n\r\n")?;
                    continue;
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    if oversized && request.starts_with(b"GET /blob ") {
                        crate::viewer_fetch::MAX_FETCH_BYTES + 1
                    } else {
                        body.len() as u64
                    }
                )?;
                if oversized && request.starts_with(b"GET /blob ") {
                    entered.notify_one();
                    blocked.recv_timeout(Duration::from_secs(10))?;
                    continue;
                }
                let split = body.len() / 2;
                stream.write_all(&body[..split])?;
                if request.starts_with(b"GET /blob ") {
                    entered.notify_one();
                    blocked.recv_timeout(Duration::from_secs(10))?;
                }
                stream.write_all(&body[split..])?;
            }
            Ok(())
        })?;
    let wake = Arc::new(tokio::sync::Notify::new());
    let w = wake.clone();
    runner.events.waker = Arc::new(move || w.notify_one());
    runner.viewer = crate::viewer::ViewerRunner::new(runner.events.clone(), Arc::new(TokioClock));
    if streamed {
        runner.viewer.fetch_limit = 1;
    }
    let ticket = ViewerTicket {
        generation: 1,
        attempt: 1,
        file_id: 33,
    };
    runner
        .command(Command::Viewer(ViewerCommand::Fetch {
            ticket,
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
        }))
        .await?;
    tokio::time::timeout(Duration::from_secs(10), during.notified()).await?;
    if streamed {
        // The first one-byte chunk is within the fetch limit: the fetch must
        // still be in flight with observed byte progress and no terminal answer.
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let notified = wake.notified();
                if lock(&runner.events.queue).iter().any(|e| {
                    matches!(e, Event::ViewerProgress { progress: crate::FetchProgress::Downloading { loaded, .. }, .. } if *loaded == 1)
                }) {
                    break;
                }
                notified.await;
            }
        })
        .await?;
        assert!(
            !lock(&runner.events.queue).iter().any(|e| matches!(e, Event::Viewer(_))),
            "a single in-limit chunk already produced a terminal answer"
        );
    }
    if !oversized {
        // Wait for observed byte progress while the server holds the second half.
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let notified = wake.notified();
                if lock(&runner.events.queue).iter().any(|e| {
                    matches!(e,
                Event::ViewerProgress { progress: crate::FetchProgress::Downloading { loaded, .. }, .. } if *loaded > 0)
                }) {
                    break;
                }
                notified.await;
            }
        })
        .await?;
        // Dispatcher remains usable DURING the streamed fetch, and progress is real.
        runner.command(Command::LoadTimeline { limit: 1, offset: 0 }).await?;
        let before = drain(&runner);
        assert!(
            before
                .iter()
                .any(|e| matches!(e, Event::Timeline(files) if files.len() == 1))
        );
        assert!(
            before
                .iter()
                .any(|e| matches!(e, Event::ViewerProgress { ticket: t, .. } if *t == ticket))
        );
        if hide {
            // Sync hides the file while the server still holds the second half:
            // streaming already passed its start check, so only the
            // publish-time recheck can refuse this fetch.
            lock(&runner.store).apply_files(
                1,
                &[ente_store::FileChange {
                    id: 33,
                    file: None,
                    remote_json: "{}".into(),
                }],
                &[],
                3,
            )?;
            assert!(!lock(&runner.store).is_visible(33)?, "hiding the fixture did not take");
        }
    }
    let declared = matches!(case, ViewerTransfer::DeclaredOversized);
    if declared {
        // The declared length already exceeds the bound while the server still
        // withholds the body: rejection must not wait for EOF.
        let answer = reply(&runner, &wake).await.take().context("retired")?;
        assert!(
            matches!(answer, ViewerAnswer::Failed(crate::ViewerFailure::Permanent)),
            "declared oversize was not refused up front: {answer:?}"
        );
    }
    release.send(())?;
    if declared {
        // The refusal was already pinned above while the body was withheld;
        // only unblock the mock server before leaving.
        runner.teardown().await;
        server.join().expect("loopback worker panicked")?;
        return Ok(());
    }
    async fn reply(runner: &Runner, wake: &tokio::sync::Notify) -> crate::ViewerReply {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let notified = wake.notified();
                let index = {
                    lock(&runner.events.queue)
                        .iter()
                        .position(|e| matches!(e, Event::Viewer(_)))
                };
                if let Some(i) = index {
                    let Some(Event::Viewer(reply)) = lock(&runner.events.queue).remove(i) else {
                        unreachable!()
                    };
                    return reply;
                }
                notified.await;
            }
        })
        .await
        .unwrap()
    }
    let answer = reply(&runner, &wake).await.take().context("retired")?;
    if oversized || hide {
        assert!(matches!(answer, ViewerAnswer::Failed(crate::ViewerFailure::Permanent)));
        runner.teardown().await;
        server.join().expect("loopback worker panicked")?;
        return Ok(());
    }
    let ViewerAnswer::Fetched(file) = answer else {
        anyhow::bail!("fetch failed: {answer:?}")
    };
    assert!(drain(&runner).iter().any(|e| matches!(e, Event::ViewerProgress {
        ticket: t, progress: crate::FetchProgress::Decrypting,
    } if *t == ticket)));
    let path = file.path().to_owned();
    assert!(path.exists());
    runner
        .command(Command::Viewer(ViewerCommand::Decode {
            ticket,
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            max_bytes: 192,
            source: DecodeSource::Fetched(file),
        }))
        .await?;
    let ViewerAnswer::Decoded(image) = reply(&runner, &wake).await.take().context("retired")? else {
        anyhow::bail!("decode failed")
    };
    let rgba = image.into_rgba();
    assert_eq!((rgba.width, rgba.height, rgba.bytes()), (8, 6, 192));
    runner.command(Command::Viewer(ViewerCommand::Close)).await?;
    runner.teardown().await;
    server.join().expect("loopback worker panicked")?;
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
    vault.mark_signed_out()?;
    // `load()` returns None from the sign-out marker alone, so pin the durable
    // side effect directly: exactly one plaintext fallback exists now.
    let data_dir = config.data_dir.clone();
    let fallbacks = move || {
        std::fs::read_dir(&data_dir)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                (path.file_name()?.to_str()?.starts_with("session-") && path.extension()?.to_str()? == "json")
                    .then_some(path)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(fallbacks().len(), 1, "fixture did not write its fallback session");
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
    assert_eq!(lock(&runner.store).counts()?.files, 0);
    assert!(!cached.exists());
    assert!(vault.load()?.is_none());
    assert!(
        fallbacks().is_empty(),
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
