#[path = "tests_blocking.rs"]
mod blocking_tests;
#[path = "tests_engine.rs"]
mod engine_tests;
#[path = "tests_events.rs"]
mod event_queue_tests;
#[path = "tests_media.rs"]
mod media_tests;
#[path = "tests_removals.rs"]
mod removal_fixtures;
#[path = "viewer_plaintext_tests.rs"]
mod viewer_plaintext;

use super::*;
use ente_core::{
    Session, b64,
    crypto::{Key, SecretKey, blob, secretbox},
    http::ApiConfig,
};
use serde_json::json;

pub(super) fn test_events() -> Events {
    Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| ()),
        drained: Arc::new(Notify::new()),
    }
}

#[test]
fn published_wake_keeps_the_armed_timer_wake() {
    // A superseded timer task can publish after a newer WakeAt queued its own
    // wake. Per-timer coalescing must retain the live timer's wake; only a
    // same-timer republish replaces.
    let events = test_events();
    let now = tokio::time::Instant::now();
    events.push(Event::ViewerWake { timer: 10, now });
    events.push(Event::ViewerWake { timer: 9, now });
    {
        let queue = lock(&events.queue);
        assert_eq!(queue.len(), 2, "newer wake lost: {queue:?}");
        assert!(queue.iter().any(|e| matches!(e, Event::ViewerWake { timer: 10, .. })));
    }
    events.push(Event::ViewerWake { timer: 9, now });
    assert_eq!(lock(&events.queue).len(), 2, "same-timer wake did not replace");
}

#[test]
fn undrained_viewer_wakes_refuse_new_timers() {
    // Wakes are terminal and never evicted, so arming timers with distinct ids
    // and never draining would grow the queue without limit. The send gate
    // stops new arms once 8 wakes are queued; Cancel/Close stay admittable so
    // timers can always be retired.
    let events = test_events();
    let (commands, receiver) = tokio::sync::mpsc::channel(32);
    let engine = crate::Engine::fixture_with_bound(
        commands,
        events.clone(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        1,
        usize::MAX,
    );
    let _receiver = receiver;
    let mut refused_at = None;
    for id in 0..100u64 {
        let armed = engine.send(crate::Command::Viewer(crate::viewer::ViewerCommand::WakeAt {
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(10),
            timer: id,
        }));
        match armed {
            Ok(()) => events.push(Event::ViewerWake {
                timer: id,
                now: tokio::time::Instant::now(),
            }),
            Err(error) => {
                assert!(
                    error.to_string().contains("drain viewer wakes"),
                    "unexpected refusal: {error:#}"
                );
                refused_at = Some(id);
                break;
            }
        }
    }
    assert_eq!(refused_at, Some(8), "wake admission did not trip at 8 queued wakes");
    assert!(lock(&events.queue).len() <= 8, "wake queue exceeded its bound");
    // Retirement paths stay open under a full wake queue.
    assert!(
        engine
            .send(crate::Command::Viewer(crate::viewer::ViewerCommand::CancelWake {
                timer: 0
            }))
            .is_ok()
    );
    assert!(
        engine
            .send(crate::Command::Viewer(crate::viewer::ViewerCommand::Close))
            .is_ok()
    );
}

#[test]
fn panicking_waker_does_not_abort_event_queue() {
    // A host waker is foreign code: its panic must not abort the engine or demote
    // a saved credential. The event is already queued before the waker runs.
    let panicking = Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| panic!("fixture host waker")),
        drained: Arc::new(Notify::new()),
    };
    panicking.push(Event::Timeline(vec![]));
    assert_eq!(lock(&panicking.queue).len(), 1);
    panicking.error(Operation::Cache, "fixture cache failure");
    assert_eq!(lock(&panicking.queue).len(), 2);
}

#[test]
fn waker_panic_payload_drop_panic_is_contained() {
    // The caught waker payload is dropped after `catch_unwind`; if that Drop
    // panics, `Events::push` must still not unwind (the event is already queued).
    struct PanicOnDrop;
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("fixture payload drop panic");
        }
    }
    let panicking = Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| std::panic::panic_any(PanicOnDrop)),
        drained: Arc::new(Notify::new()),
    };
    panicking.push(Event::Timeline(vec![]));
    assert_eq!(lock(&panicking.queue).len(), 1);
}

#[test]
fn data_dir_inside_cache_dir_is_rejected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = dir.path().join("cache");
    let data = cache.join("data");
    std::fs::create_dir_all(&data)?;
    assert!(ensure_separate_dirs(&data, &cache).is_err());
    assert!(ensure_separate_dirs(&cache, &cache).is_err());
    let separate = dir.path().join("data");
    std::fs::create_dir_all(&separate)?;
    ensure_separate_dirs(&separate, &cache)?;
    // A cache inside the data directory is safe: deleting it leaves the replica intact.
    let nested = separate.join("cache");
    std::fs::create_dir_all(&nested)?;
    ensure_separate_dirs(&separate, &nested)?;
    Ok(())
}

pub(crate) fn replica_with_file(id: i64) -> Result<Store> {
    let mut store = Store::memory()?;
    store.apply_collections(
        &[(
            1,
            Some(ente_store::Collection {
                id: 1,
                name: "Album".into(),
                kind: "album".into(),
                visibility: "visible".into(),
                remote_json: "{}".into(),
            }),
        )],
        &[],
        1,
    )?;
    store.apply_files(
        1,
        &[ente_store::FileChange {
            id,
            file: Some(File {
                id,
                title: "photo.jpg".into(),
                creation_time: 1,
                kind: "image".into(),
                width: None,
                height: None,
                visibility: "visible".into(),
            }),
            remote_json: "{}".into(),
        }],
        &[],
        2,
    )?;
    Ok(store)
}

async fn serve_cached_thumbnail(store: Store) -> Result<Option<Vec<u8>>> {
    let dir = tempfile::tempdir()?;
    session::private_write(&dir.path().join("33.jpg"), b"jpeg")?;
    let client = session::Client {
        session: Session::new(
            ApiConfig::new("https://test.invalid".into()),
            7,
            Key::generate(),
            Key::generate(),
            SecretKey::try_from_slice(&[4; 32])?,
        )?,
        thumbnails: ente_core::http::Api::new(
            ente_core::http::Http::new()?,
            ApiConfig::new("https://test.invalid".into()),
        ),
        production: false,
    };
    media::thumbnail(
        Arc::new(client),
        Arc::new(Mutex::new(store)),
        media::ThumbnailCache {
            dir: dir.path().into(),
            gate: media::CacheGate::default(),
            epoch: 0,
        },
        33,
        1,
        Arc::new(AtomicU64::new(1)),
    )
    .await
}

#[tokio::test(flavor = "current_thread")]
async fn cached_thumbnail_of_file_deleted_by_sync_is_not_served() -> Result<()> {
    assert!(serve_cached_thumbnail(replica_with_file(33)?).await?.is_some());
    let mut store = replica_with_file(33)?;
    store.apply_files(
        1,
        &[ente_store::FileChange {
            id: 33,
            file: None,
            remote_json: "{}".into(),
        }],
        &[],
        3,
    )?;
    assert!(serve_cached_thumbnail(store).await?.is_none());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cached_thumbnail_of_archived_or_hidden_file_serves_its_view() -> Result<()> {
    // Archive and Hidden request these tiles, so the cache must answer for them.
    let mut hidden = replica_with_file(33)?;
    let mut file = hidden.timeline(1, 0)?.remove(0);
    file.visibility = "hidden".into();
    hidden.apply_files(
        1,
        &[ente_store::FileChange {
            id: 33,
            file: Some(file),
            remote_json: "{}".into(),
        }],
        &[],
        3,
    )?;
    assert!(serve_cached_thumbnail(hidden).await?.is_some());
    let mut archived = replica_with_file(33)?;
    let mut album = archived.collections()?.remove(0);
    album.visibility = "archived".into();
    archived.apply_collections(&[(1, Some(album))], &[], 3)?;
    assert!(serve_cached_thumbnail(archived).await?.is_some());
    Ok(())
}

#[test]
fn replica_of_another_endpoint_or_account_is_wiped_before_use() -> Result<()> {
    let cache = tempfile::tempdir()?;
    let thumb = enter_owner_cache(cache.path(), "https://a.invalid#7")?.join("33.jpg");
    session::private_write(&thumb, b"jpeg")?;
    let store = Mutex::new(replica_with_file(33)?);
    store.lock().unwrap().set_owner("https://a.invalid#7")?;
    // Same owner: the replica and cache are reused.
    assert!(!claim_replica(&store, cache.path(), "https://a.invalid#7")?);
    assert_eq!(store.lock().unwrap().counts()?.files, 1);
    assert!(thumb.exists());
    // Another endpoint with the same user id must not see the old replica or cache.
    assert!(claim_replica(&store, cache.path(), "https://b.invalid#7")?);
    assert_eq!(store.lock().unwrap().counts()?.files, 0);
    assert!(!thumb.exists());
    assert_eq!(store.lock().unwrap().owner()?.as_deref(), Some("https://b.invalid#7"));
    // A legacy replica without a recorded owner is wiped too.
    let legacy = Mutex::new(replica_with_file(33)?);
    assert!(claim_replica(&legacy, cache.path(), "https://b.invalid#7")?);
    assert_eq!(legacy.lock().unwrap().counts()?.files, 0);
    Ok(())
}

#[test]
fn thumbnail_of_file_deleted_during_fetch_is_not_published() -> Result<()> {
    let store = Mutex::new(replica_with_file(33)?);
    let events = test_events();
    publish_thumbnail(&events, &store, 33, 1, 330, vec![1, 2]);
    // Sync deletes the file while a second fetch of its thumbnail is in flight.
    lock(&store).apply_files(
        1,
        &[ente_store::FileChange {
            id: 33,
            file: None,
            remote_json: "{}".into(),
        }],
        &[],
        3,
    )?;
    publish_thumbnail(&events, &store, 33, 1, 330, vec![1, 2]);
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    assert!(
        matches!(
            queued[..],
            [
                Event::ThumbnailReady { id: 33, .. },
                Event::ThumbnailFailed {
                    id: 33,
                    generation: 1,
                    ..
                }
            ]
        ),
        "only the thumbnail published while available is delivered; the second gets a terminal failure: {queued:?}"
    );
    Ok(())
}

#[test]
fn full_file_of_photo_hidden_during_download_fails_terminally() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("33.full");
    std::fs::write(&path, b"plaintext")?;
    let store = Mutex::new(replica_with_file(33)?);
    let events = test_events();
    // Sync hides the file while its full download is in flight.
    let mut file = lock(&store).timeline(1, 0)?.remove(0);
    file.visibility = "hidden".into();
    lock(&store).apply_files(
        1,
        &[ente_store::FileChange {
            id: 33,
            file: Some(file),
            remote_json: "{}".into(),
        }],
        &[],
        3,
    )?;
    publish_full(&events, &store, 33, 1, path.clone());
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    assert!(
        matches!(
            queued[..],
            [Event::FullFileFailed {
                id: 33,
                token: 1,
                retryable: false
            }]
        ),
        "the hidden file's plaintext is not published, but the live request is answered: {queued:?}"
    );
    assert!(!path.exists(), "the decrypted copy of a hidden file is deleted");
    Ok(())
}

#[test]
fn repeated_full_request_never_loses_queued_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (first, _) = media::full_paths(dir.path(), 33, 1);
    let (second, _) = media::full_paths(dir.path(), 33, 2);
    assert_ne!(first, second, "each request for the same file writes its own path");
    let store = Mutex::new(replica_with_file(33)?);
    let events = test_events();
    std::fs::write(&first, b"first")?;
    publish_full(&events, &store, 33, 1, first.clone());
    // The first result is still queued when sync hides the file during a second download.
    let mut file = lock(&store).timeline(1, 0)?.remove(0);
    file.visibility = "hidden".into();
    lock(&store).apply_files(
        1,
        &[ente_store::FileChange {
            id: 33,
            file: Some(file),
            remote_json: "{}".into(),
        }],
        &[],
        3,
    )?;
    std::fs::write(&second, b"second")?;
    publish_full(&events, &store, 33, 2, second.clone());
    assert!(!second.exists());
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    // The first result is still deliverable: the hidden second download only answers its
    // own request after it. The host shows the first and ignores the failure for a file it
    // already shows, so the already-downloaded plaintext is not wasted.
    assert_eq!(queued.len(), 2, "{queued:?}");
    let Event::FullFileReady { path, .. } = &queued[0] else {
        panic!("unexpected event {:?}", queued[0])
    };
    assert_eq!((path, std::fs::read(path)?), (&first, b"first".to_vec()));
    assert!(
        matches!(
            queued[1],
            Event::FullFileFailed {
                id: 33,
                token: 2,
                retryable: false
            }
        ),
        "the hidden second download answers its request terminally: {:?}",
        queued[1]
    );
    Ok(())
}

#[test]
fn second_engine_on_the_same_data_or_cache_dir_is_refused_until_the_first_stops() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = |data: &str, cache: &str| Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join(data),
        cache_dir: dir.path().join(cache),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    for (data, cache) in [("a", "cache-b"), ("data-b", "cache-a")] {
        session::private_dir(&dir.path().join(data))?;
        session::private_dir(&dir.path().join(cache))?;
    }
    let owner = (lock_dir(&dir.path().join("a"))?, lock_dir(&dir.path().join("cache-a"))?);
    for (data, cache) in [("a", "cache-b"), ("data-b", "cache-a")] {
        let refused = Engine::start(config(data, cache), Arc::new(|| ()))
            .err()
            .context("second engine started")?;
        assert!(refused.downcast_ref::<AlreadyRunning>().is_some(), "{refused:#}");
    }
    // Emptying the cache keeps its lock file, so the lock still excludes a second engine.
    clear_cache(&dir.path().join("cache-a"))?;
    assert!(lock_dir(&dir.path().join("cache-a")).is_err());
    drop(owner);
    drop(lock_dir(&dir.path().join("cache-a"))?);
    Ok(())
}

#[test]
fn engine_start_keeps_a_live_converter_session() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    session::private_dir(&config.cache_dir)?;
    let root = ente_media::scratch::ScratchRoot::open(&config.cache_dir)?;
    let live = root.session("live")?;
    let live_path = live.path().to_path_buf();
    let engine = Engine::start(config, Arc::new(|| ()))?;
    assert!(live_path.exists(), "engine start must not remove a locked live session");
    drop(live);
    engine.shutdown()?;
    Ok(())
}

#[test]
fn engine_start_survives_an_unusable_converter_scratch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    session::private_dir(&config.cache_dir)?;
    let root = ente_media::scratch::ScratchRoot::open(&config.cache_dir)?;
    let leaf = root.path().to_path_buf();
    drop(root);
    std::fs::remove_dir_all(&leaf)?;
    std::fs::write(&leaf, b"not a directory")?;
    let engine = Engine::start(config, Arc::new(|| ()))?;
    engine.shutdown()
}

#[test]
fn engine_start_sweeps_stale_converter_scratch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    session::private_dir(&config.cache_dir)?;
    let root = ente_media::scratch::ScratchRoot::prepare(&config.cache_dir)?;
    let stale = root.path().join("stale-input.heic");
    std::fs::write(&stale, b"plaintext")?;
    drop(root);
    let engine = Engine::start(config, Arc::new(|| ()))?;
    assert!(!stale.exists(), "startup must sweep converter scratch");
    engine.shutdown()
}

#[test]
fn undecryptable_file_is_skipped_and_the_rest_of_its_page_commits() -> Result<()> {
    let collection_key = Key::generate();
    let file = |id: i64, readable: bool, deleted: bool| -> Result<ente_collections::client::File> {
        let file_key = Key::generate();
        let encrypted_key = secretbox::encrypt(file_key.as_bytes(), &collection_key);
        // Metadata sealed with a foreign key stands in for a corrupt envelope.
        let metadata_key = if readable { file_key } else { Key::generate() };
        let metadata = blob::encrypt(br#"{"title":"photo.jpg","fileType":0,"creationTime":1}"#, &metadata_key)?;
        let header = b64::encode(blob::encrypt(b"x", &metadata_key)?.decryption_header.as_bytes());
        Ok(serde_json::from_value(json!({
            "id":id,"ownerID":7,"collectionID":11,"encryptedKey":b64::encode(&encrypted_key.encrypted_data),
            "keyDecryptionNonce":b64::encode(encrypted_key.nonce.as_bytes()),
            "file":{"decryptionHeader":header,"objectKey":"o"},"thumbnail":{"decryptionHeader":header,"objectKey":"t"},
            "metadata":{"decryptionHeader":b64::encode(metadata.decryption_header.as_bytes()),
                "encryptedData":b64::encode(&metadata.encrypted_data)},
            "isDeleted":deleted,"updationTime":id
        }))?)
    };
    let page = vec![
        file(1, true, false)?,
        file(2, false, false)?,
        file(3, true, false)?,
        file(4, false, true)?,
    ];
    let mut skipped = Vec::new();
    let changes = replica::file_changes(page, &collection_key, 7, &mut skipped)?;
    assert_eq!(skipped, vec![2]);
    assert_eq!(
        changes.iter().map(|c| (c.id, c.file.is_some())).collect::<Vec<_>>(),
        [(1, true), (3, true), (4, false)]
    );
    // The page, minus the skipped item, applies and its cursor advances past it. The skipped
    // update could have hidden the earlier, readable version of file 2: it is not served.
    let mut store = replica_with_file(2)?;
    assert!(store.is_visible(2)?);
    store.apply_files(1, &changes, &skipped, 50)?;
    assert_eq!(store.cursor("files:1")?, 50);
    assert_eq!(store.counts()?.files, 3);
    assert!(!store.is_visible(2)?, "stale version of a skipped file stayed visible");
    assert!(store.is_visible(1)? && store.is_visible(3)?);
    Ok(())
}

#[test]
fn thumbnail_write_from_before_a_cache_wipe_is_dropped() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("33.jpg");
    let gate = media::CacheGate::default();
    let started = gate.epoch();
    // Logout wipes the cache while an aborted job's blocking write is still queued.
    gate.wipe(|| clear_cache(dir.path()))?;
    assert!(!gate.write(started, &path, b"old account")?);
    assert!(!path.exists(), "a pre-wipe write reached the new cache");
    assert!(gate.write(gate.epoch(), &path, b"jpeg")?);
    Ok(())
}

#[test]
fn profiles_sharing_a_cache_root_never_see_each_others_thumbnails() -> Result<()> {
    let cache = tempfile::tempdir()?;
    let lock_file = cache.path().join(LOCK_FILE);
    std::fs::write(&lock_file, b"")?;
    // A thumbnail from the older flat layout, whose owner is unknown.
    let legacy = cache.path().join("33.jpg");
    session::private_write(&legacy, b"unknown owner")?;
    let (owner_a, owner_b) = ("https://a.invalid#7", "https://a.invalid#8");
    let a = Mutex::new(replica_with_file(33)?);
    lock(&a).set_owner(owner_a)?;
    let b = Mutex::new(replica_with_file(33)?);
    lock(&b).set_owner(owner_b)?;
    assert!(!claim_replica(&a, cache.path(), owner_a)?);
    assert!(!legacy.exists(), "flat-layout thumbnail survived the claim");
    let a_dir = owner_cache(cache.path(), owner_a)?;
    session::private_write(&a_dir.join("33.jpg"), b"account 7")?;
    // Profile B's own replica already matches its owner, so it is kept, but file 33 of
    // profile A must not be served as B's file 33.
    assert!(!claim_replica(&b, cache.path(), owner_b)?);
    assert_eq!(lock(&b).counts()?.files, 1);
    assert!(!a_dir.exists(), "another owner's decrypted thumbnails survived");
    let b_dir = owner_cache(cache.path(), owner_b)?;
    assert_eq!(std::fs::read_dir(&b_dir)?.count(), 0);
    assert!(lock_file.exists());
    Ok(())
}

#[test]
fn unusable_cache_dir_still_finishes_a_pending_logouts_credential_cleanup() -> Result<()> {
    keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("data");
    session::private_dir(&data)?;
    let vault = session::test_vault_with_session(&data, "https://test.invalid", 7)?;
    vault.mark_signed_out(session::FenceReason::Logout)?;
    let credentials = || -> Result<usize> {
        Ok(std::fs::read_dir(&data)?
            .filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().starts_with("session-"))
            })
            .count())
    };
    assert_eq!(credentials()?, 1);
    let cache = dir.path().join("cache");
    std::fs::write(&cache, b"a file where the cache directory should be")?;
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: data.clone(),
        cache_dir: cache,
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: true,
    };
    assert!(Engine::start(config, Arc::new(|| ())).is_err());
    assert_eq!(credentials()?, 0, "credentials survived a pending logout");
    Ok(())
}

// Offline HTTP fixture: exercise the real sync producer, including the durable first page.
#[tokio::test(flavor = "current_thread")]
async fn committed_collection_removal_is_reported_before_following_page_fails() -> Result<()> {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let origin = format!("http://{}", listener.local_addr()?);
    listener.set_nonblocking(true)?;
    let server = std::thread::Builder::new()
        .name("sync-page-fixture".into())
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    for id in [1, 0] {
                        let (socket, _) = tokio::time::timeout(std::time::Duration::from_secs(10), listener.accept())
                            .await
                            .unwrap()
                            .unwrap();
                        let mut socket = socket.into_std().unwrap();
                        socket.set_nonblocking(false).unwrap();
                        socket
                            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                            .unwrap();
                        let mut request = [0; 4096];
                        assert!(socket.read(&mut request).unwrap() > 0);
                        let body = json!({"collections": [{"id": id, "owner": {"id": 7},
                "encryptedKey": "", "type": "album", "updationTime": 2, "isDeleted": true}]})
                        .to_string();
                        write!(
                            socket,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                        .unwrap();
                    }
                });
        })?;
    let client = session::Client {
        session: Session::new(
            ApiConfig::new(origin.clone()),
            7,
            Key::generate(),
            Key::generate(),
            SecretKey::try_from_slice(&[4; 32])?,
        )?,
        thumbnails: ente_core::http::Api::new(ente_core::http::Http::new()?, ApiConfig::new(origin)),
        production: false,
    };
    let store = Arc::new(Mutex::new(replica_with_file(33)?));
    let events = test_events();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        replica::sync(
            Arc::new(client),
            store.clone(),
            &events,
            Arc::new(AtomicU64::new(9)),
            Arc::new(Mutex::new(replica::RemovalLedger::default())),
        ),
    )
    .await?;
    assert!(result.is_err());
    assert_eq!(lock(&store).cursor("collections")?, 2);
    assert!(!lock(&store).is_visible(33)?);
    assert!(
        lock(&events.queue)
            .iter()
            .any(|e| matches!(e, Event::FilesRemoved { generation: 9, files: RemovedFiles::Ids(ids) } if ids == &[33]))
    );
    assert!(!lock(&events.queue).iter().any(|e| matches!(e, Event::SyncDone(_))));
    server.join().unwrap();
    Ok(())
}

#[test]
fn shutdown_does_not_wait_for_pending_removal_notification_to_be_drained() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    let (finished, answer) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("pending-removal-shutdown".into())
        .spawn(move || {
            let result = (|| -> Result<()> {
                let engine = Engine::start(config, Arc::new(|| ()))?;
                engine.core().events.push(Event::FilesRemoved {
                    generation: 0,
                    files: RemovedFiles::Ids(vec![33]),
                });
                engine.shutdown()
            })();
            let _ = finished.send(result);
        })?;
    answer.recv_timeout(std::time::Duration::from_secs(10))??;
    worker.join().expect("shutdown fixture worker panicked");
    Ok(())
}

/// Runs one ignored test as an isolated child process and returns its output.
///
/// The child writes into temp files instead of pipes: a child that only emits
/// diagnostics can never block on a full pipe while the watchdog below waits.
/// The child must exit successfully AND print libtest's `1 passed` summary, so
/// a renamed selector that matches zero tests (which exits 0) cannot pass.
pub(crate) fn isolated_case(name: &str) -> std::process::Output {
    use std::process::{Command, Stdio};
    let dir = tempfile::tempdir().unwrap();
    let out_path = dir.path().join("stdout.log");
    let err_path = dir.path().join("stderr.log");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--ignored", "--nocapture"])
        .stdout(Stdio::from(std::fs::File::create(&out_path).unwrap()))
        .stderr(Stdio::from(std::fs::File::create(&err_path).unwrap()))
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("isolated case {name} exceeded its watchdog");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let stdout = std::fs::read(&out_path).unwrap();
    let stderr = std::fs::read(&err_path).unwrap();
    let summary = String::from_utf8_lossy(&stdout);
    assert!(
        status.success() && summary.contains("1 passed"),
        "isolated case {name} did not run its child to completion: {summary}{}{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr),
    );
    std::process::Output { status, stdout, stderr }
}
