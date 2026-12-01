use super::*;
use ente_core::{
    Session, b64,
    crypto::{Key, SecretKey, blob, secretbox},
    http::ApiConfig,
};
use serde_json::json;

#[test]
fn upstream_envelopes_metadata_and_corruption() -> Result<()> {
    let master = Key::generate();
    let collection_key = Key::generate();
    let file_key = Key::generate();
    let encrypted_collection_key = secretbox::encrypt(collection_key.as_bytes(), &master);
    let encrypted_file_key = secretbox::encrypt(file_key.as_bytes(), &collection_key);
    let metadata = blob::encrypt(br#"{"title":"photo.jpg","fileType":0,"creationTime":12345}"#, &file_key)?;
    let full = blob::encrypt(b"full image bytes", &file_key)?;
    let thumb = blob::encrypt(b"thumbnail bytes", &file_key)?;
    let collection: ente_collections::client::Collection = serde_json::from_value(json!({
        "id":11,"owner":{"id":7},"encryptedKey":b64::encode(&encrypted_collection_key.encrypted_data),
        "keyDecryptionNonce":b64::encode(encrypted_collection_key.nonce.as_bytes()),
        "name":"Album","type":"album","updationTime":100
    }))?;
    let file: ente_collections::client::File = serde_json::from_value(json!({
        "id":33,"ownerID":7,"collectionID":11,"encryptedKey":b64::encode(&encrypted_file_key.encrypted_data),
        "keyDecryptionNonce":b64::encode(encrypted_file_key.nonce.as_bytes()),
        "file":{"decryptionHeader":b64::encode(full.decryption_header.as_bytes()),"objectKey":"full-object"},
        "thumbnail":{"decryptionHeader":b64::encode(thumb.decryption_header.as_bytes()),"objectKey":"thumb-object"},
        "metadata":{"decryptionHeader":b64::encode(metadata.decryption_header.as_bytes()),"encryptedData":b64::encode(&metadata.encrypted_data)},
        "isDeleted":false,"updationTime":200
    }))?;
    let session = Session::new(
        ApiConfig::new("https://test.invalid".into()),
        7,
        master,
        Key::generate(),
        SecretKey::try_from_slice(&[4; 32])?,
    )?;
    let key = collection.open_key(&session)?;
    let (opened, documents) = ente_photos::files::decrypt(&file, &key)?;
    let interpreted = ente_photos::files::interpret(&file, &opened, &documents, 7)?;
    assert_eq!(interpreted.name, "photo.jpg");
    assert_eq!(interpreted.created_at_micros, 12345);
    assert_eq!(thumb.decrypt(&opened)?, b"thumbnail bytes");
    assert_eq!(full.decrypt(&interpreted.key)?, b"full image bytes");
    let mut corrupt = thumb.clone();
    corrupt.encrypted_data[0] ^= 1;
    assert!(corrupt.decrypt(&opened).is_err());
    let mut store = Store::memory()?;
    store.apply_collections(
        &[(
            11,
            Some(ente_store::Collection {
                id: 11,
                name: "Album".into(),
                kind: "album".into(),
                visibility: "visible".into(),
                remote_json: serde_json::to_string(&collection)?,
            }),
        )],
        &[],
        100,
    )?;
    store.apply_files(
        11,
        &[ente_store::FileChange {
            id: 33,
            file: Some(File {
                id: 33,
                title: interpreted.name,
                creation_time: 12345,
                kind: "image".into(),
                width: None,
                height: None,
                visibility: "visible".into(),
            }),
            remote_json: serde_json::to_string(&file)?,
        }],
        &[],
        200,
    )?;
    let (remote, reopened) = media::envelope(&Mutex::new(store), &session, 33)?;
    assert_eq!(reopened, file_key);
    assert_eq!(remote.extra["thumbnail"]["objectKey"], "thumb-object");
    Ok(())
}

#[test]
fn cache_budget_and_atomic_private_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    session::private_dir(dir.path())?;
    session::private_write(&dir.path().join("1.jpg"), &[1; 100])?;
    session::private_write(&dir.path().join("2.jpg"), &[2; 100])?;
    trim_cache(dir.path(), 100)?;
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
    trim_cache(dir.path(), 0)?;
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.path())?.permissions().mode() & 0o777, 0o700);
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn stale_thumbnail_generation_never_touches_disk_or_network() -> Result<()> {
    let session = session::Client {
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
    let result = media::thumbnail(
        Arc::new(session),
        Arc::new(Mutex::new(Store::memory()?)),
        media::ThumbnailCache {
            dir: PathBuf::from("/does-not-exist"),
            gate: media::CacheGate::default(),
            epoch: 0,
        },
        1,
        1,
        Arc::new(AtomicU64::new(2)),
    )
    .await?;
    assert!(result.is_none());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cached_thumbnail_uses_private_disk_without_network() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut jpeg = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(16, 12).write_to(&mut jpeg, image::ImageFormat::Jpeg)?;
    let bytes = jpeg.into_inner();
    session::private_write(&dir.path().join("33.jpg"), &bytes)?;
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
    let cached = media::thumbnail(
        Arc::new(client),
        Arc::new(Mutex::new(replica_with_file(33)?)),
        media::ThumbnailCache {
            dir: dir.path().into(),
            gate: media::CacheGate::default(),
            epoch: 0,
        },
        33,
        1,
        Arc::new(AtomicU64::new(1)),
    )
    .await?
    .unwrap();
    assert_eq!(cached, bytes);
    let image = image::load_from_memory(&cached)?;
    assert_eq!((image.width(), image.height()), (16, 12));
    Ok(())
}

fn test_events() -> Events {
    Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| ()),
        drained: Arc::new(Notify::new()),
    }
}

#[test]
fn stale_thumbnail_queued_before_newer_generation_is_not_drained() {
    let mut queue = VecDeque::from([
        Event::ThumbnailReady {
            id: 1,
            generation: 1,
            jpeg: vec![1],
        },
        Event::SyncDone(Counts {
            collections: 0,
            files: 0,
            trash: 0,
        }),
        Event::ThumbnailReady {
            id: 2,
            generation: 2,
            jpeg: vec![2],
        },
        Event::ThumbnailFailed {
            id: 3,
            generation: 1,
            message: "stale".into(),
        },
        Event::ThumbnailsOverloaded {
            generation: 1,
            ids: vec![4],
            overflowed: false,
        },
    ]);
    let drained = drain_current(&mut queue, 2);
    assert!(queue.is_empty());
    assert_eq!(drained.len(), 2);
    assert!(matches!(drained[1], Event::ThumbnailReady { id: 2, .. }));
}

#[test]
fn superseded_full_file_event_never_points_to_a_deleted_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (first, second) = (dir.path().join("1.full"), dir.path().join("2.full"));
    std::fs::write(&first, b"a")?;
    let mut replica = replica_with_file(1)?;
    let mut file = replica.timeline(1, 0)?.remove(0);
    file.id = 2;
    replica.apply_files(
        1,
        &[ente_store::FileChange {
            id: 2,
            file: Some(file),
            remote_json: "{}".into(),
        }],
        &[],
        3,
    )?;
    let store = Mutex::new(replica);
    let events = test_events();
    publish_full(&events, &store, 1, first.clone());
    std::fs::write(&second, b"b")?;
    // The consumer has not drained the first result when the second completes.
    publish_full(&events, &store, 2, second.clone());
    let queued = events.queue.lock().unwrap().drain(..).collect::<Vec<_>>();
    assert_eq!(queued.len(), 1);
    for event in queued {
        let Event::FullFileReady { id, path } = event else {
            panic!("unexpected event {event:?}")
        };
        assert_eq!((id, path.exists()), (2, true));
    }
    assert!(!first.exists());
    Ok(())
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
async fn cached_thumbnail_of_file_hidden_or_archived_by_sync_is_not_served() -> Result<()> {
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
    assert!(serve_cached_thumbnail(hidden).await?.is_none());
    let mut archived = replica_with_file(33)?;
    let mut album = archived.collections()?.remove(0);
    album.visibility = "archived".into();
    archived.apply_collections(&[(1, Some(album))], &[], 3)?;
    assert!(serve_cached_thumbnail(archived).await?.is_none());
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
fn thumbnail_of_file_hidden_during_fetch_is_not_published() -> Result<()> {
    let store = Mutex::new(replica_with_file(33)?);
    let events = test_events();
    publish_thumbnail(&events, &store, 33, 1, vec![1, 2]);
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
    publish_thumbnail(&events, &store, 33, 1, vec![1, 2]);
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
        "only the thumbnail published while visible is delivered; the second gets a terminal failure: {queued:?}"
    );
    Ok(())
}

#[test]
fn full_file_of_photo_hidden_during_download_is_not_published() -> Result<()> {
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
    publish_full(&events, &store, 33, path.clone());
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    assert!(queued.is_empty(), "nothing is published for a hidden file: {queued:?}");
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
    publish_full(&events, &store, 33, first.clone());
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
    publish_full(&events, &store, 33, second.clone());
    assert!(!second.exists());
    let queued = lock(&events.queue).drain(..).collect::<Vec<_>>();
    assert_eq!(queued.len(), 1);
    let Event::FullFileReady { path, .. } = &queued[0] else {
        panic!("unexpected event {:?}", queued[0])
    };
    assert_eq!((path, std::fs::read(path)?), (&first, b"first".to_vec()));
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
    vault.mark_signed_out()?;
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
            jpeg: vec![],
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
fn full_event_queue_never_evicts_an_answer_to_an_admitted_request() {
    let events = test_events();
    let ready = |id| Event::ThumbnailReady {
        id,
        generation: 1,
        jpeg: vec![],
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
            ids: vec![id],
            overflowed: false,
        });
    }
    for id in 40..63 {
        events.push(ready(id));
    }
    events.push(Event::ThumbnailFailed {
        id: 63,
        generation: 1,
        message: "x".into(),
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
            Event::ThumbnailsOverloaded { ids, .. } => Some(ids.len()),
            _ => None,
        })
        .collect();
    assert_eq!(overloaded, [40]);
    assert!(queued.len() <= 65);
}

#[test]
fn undrained_overload_notices_stay_bounded_and_say_when_they_overflowed() {
    let events = test_events();
    let overloaded = |generation, ids: Vec<i64>| Event::ThumbnailsOverloaded {
        generation,
        ids,
        overflowed: false,
    };
    events.push(overloaded(1, vec![1, 2]));
    // A newer generation replaces the stale notice; repeats of one id are listed once.
    events.push(overloaded(2, vec![3, 3, 4]));
    events.push(overloaded(2, vec![4, 5]));
    let notice = |events: &Events| -> Vec<(u64, usize, bool)> {
        lock(&events.queue)
            .iter()
            .filter_map(|e| match e {
                Event::ThumbnailsOverloaded {
                    generation,
                    ids,
                    overflowed,
                } => Some((*generation, ids.len(), *overflowed)),
                _ => None,
            })
            .collect()
    };
    assert_eq!(notice(&events), [(2, 3, false)]);
    // The UI does not drain while thousands more are rejected: the list stays capped.
    for chunk in 0..20 {
        events.push(overloaded(2, (chunk * 300..chunk * 300 + 300).collect()));
    }
    assert_eq!(notice(&events), [(2, engine::MAX_PENDING, true)]);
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
fn cancel_thumbnails_advances_generation_even_when_command_queue_is_full() {
    let (commands, _rx) = mpsc::channel(1);
    let events = test_events();
    events.push(Event::ThumbnailReady {
        id: 7,
        generation: 1,
        jpeg: vec![1],
    });
    let engine = Engine {
        commands,
        events,
        generation: Arc::new(AtomicU64::new(1)),
        stop: None,
        thread: None,
    };
    engine
        .send(Command::Sync)
        .expect("first command fills capacity-1 queue");
    assert!(
        engine.send(Command::CancelThumbnails { generation: 2 }).is_err(),
        "queue is full"
    );
    assert_eq!(engine.generation.load(Ordering::Acquire), 2);
    assert!(
        engine.drain_events().is_empty(),
        "stale gen-1 answer must be dropped even when CancelThumbnails hit a full queue"
    );
}
