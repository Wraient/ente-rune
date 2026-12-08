use super::{replica_with_file, test_events};
use crate::*;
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

#[test]
fn full_file_failures_are_retryable_only_when_a_retry_could_help() -> Result<()> {
    use ente_core::crypto;
    use ente_core::http;
    let http = |status| http::Error::Http {
        status,
        path: "/files/download/v3/33".into(),
    };
    let api = |status| http::Error::Api {
        status,
        path: "/files/download/v3/33".into(),
        code: "TEST_CODE".into(),
        message: None,
    };
    // Server and connection failures can succeed later; undecryptable bytes and a bad
    // envelope cannot, and a local write failure is not a network retry.
    for retryable in [
        anyhow::Error::new(ente_photos::files::Error::Http(http(503))),
        anyhow::Error::new(ente_photos::files::Error::Http(http(429))),
        // An `Api` envelope is the same HTTP failure (`error_for_code`); the status rule
        // covers both shapes.
        anyhow::Error::new(ente_photos::files::Error::Http(api(503))),
    ] {
        assert!(media::download_retryable(&retryable), "{retryable:#}");
    }
    let Err(base64) = b64::decode("!") else {
        panic!("invalid base64 must not decode");
    };
    for permanent in [
        anyhow::Error::new(ente_photos::files::Error::Http(http(403))),
        anyhow::Error::new(ente_photos::files::Error::Http(api(403))),
        anyhow::Error::new(ente_photos::files::Error::Crypto(crypto::Error::DecryptionFailed)),
        anyhow::Error::new(ente_photos::files::Error::DownloadApiUnavailable(33)),
        anyhow::Error::new(ente_photos::files::Error::Base64(base64)),
        anyhow::Error::new(ente_photos::files::Error::Io(std::io::Error::from(
            std::io::ErrorKind::WriteZero,
        ))),
        anyhow::Error::new(ente_photos::files::Error::Collections(
            ente_collections::Error::InvalidPage("test"),
        )),
        anyhow::Error::new(ente_photos::files::Error::Metadata(ente_photos::source::MetadataError(
            "test",
        ))),
        anyhow::anyhow!("file is not in the timeline"),
    ] {
        assert!(!media::download_retryable(&permanent), "{permanent:#}");
    }
    Ok(())
}

/// A refused connection and a read timeout are network failures a retry can survive. Both
/// shapes must stay retryable whichever disjunct answers: `download_retryable` carries the
/// explicit connect/timeout checks, and `http::Error::is_retryable` also covers them while
/// reqwest reports them as request errors. Only a real socket produces these shapes; both
/// requests go to `127.0.0.1`, so the test needs no network access.
#[tokio::test(flavor = "current_thread")]
async fn full_file_connect_and_timeout_failures_are_retryable() -> Result<()> {
    // A dropped listener leaves a closed loopback port: connecting is refused.
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let refused = listener.local_addr()?;
    drop(listener);
    let Err(connect) = reqwest::get(format!("http://{refused}/")).await else {
        panic!("the closed port must refuse the connection");
    };
    assert!(connect.is_connect(), "expected a connect error: {connect}");
    let connect = anyhow::Error::new(ente_photos::files::Error::Http(connect.into()));
    assert!(media::download_retryable(&connect), "{connect:#}");

    // A bound but never accepting socket completes the TCP handshake (backlog) and then
    // never answers, so the client's own deadline fires.
    let idle = std::net::TcpListener::bind("127.0.0.1:0")?;
    let unanswering = idle.local_addr()?;
    let Err(timeout) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(100))
        .build()?
        .get(format!("http://{unanswering}/"))
        .send()
        .await
    else {
        panic!("the unanswering server must time out");
    };
    assert!(timeout.is_timeout(), "expected a timeout error: {timeout}");
    let timeout = anyhow::Error::new(ente_photos::files::Error::Http(timeout.into()));
    assert!(media::download_retryable(&timeout), "{timeout:#}");
    drop(idle);
    Ok(())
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
    publish_full(&events, &store, 1, 1, first.clone());
    std::fs::write(&second, b"b")?;
    // The consumer has not drained the first result when the second completes.
    publish_full(&events, &store, 2, 2, second.clone());
    let queued = events.queue.lock().unwrap().drain(..).collect::<Vec<_>>();
    // The first result loses its path to the second publish, so its request is answered
    // retryably; only the newest success stays a `FullFileReady`.
    assert_eq!(queued.len(), 2, "{queued:?}");
    assert!(
        matches!(
            queued[0],
            Event::FullFileFailed {
                id: 1,
                token: 1,
                retryable: true
            }
        ),
        "the displaced success answers its request instead of vanishing: {:?}",
        queued[0]
    );
    let Event::FullFileReady { id, token, path } = &queued[1] else {
        panic!("unexpected event {:?}", queued[1])
    };
    assert_eq!((*id, *token, path.exists()), (2, 2, true));
    assert!(!first.exists());
    Ok(())
}
