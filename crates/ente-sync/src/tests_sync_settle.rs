//! Offline HTTP fixtures for sync settlement (issue #189): an all-empty sync
//! settles `SyncUnchanged`, and a skipped-only committed page still leaves
//! the `SyncDone` obligation for its retry.
use super::*;
use ente_core::{
    Session,
    crypto::{Key, SecretKey},
    http::ApiConfig,
};
use serde_json::json;

/// A page whose only item is undecryptable still commits (recording the skip
/// hides the seeded album's file), so it must leave the publication
/// obligation even though `changes` is empty and the next request fails.
#[tokio::test(flavor = "current_thread")]
async fn skipped_only_page_commits_and_leaves_the_obligation() -> Result<()> {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let origin = format!("http://{}", listener.local_addr()?);
    listener.set_nonblocking(true)?;
    let server = std::thread::Builder::new()
        .name("sync-skipped-fixture".to_string())
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    // Two identical pages: the second does not advance the
                    // cursor, so the collections loop stops after it. The
                    // files loop then fails on the seeded envelope, ending
                    // the sync as an error with the obligation outstanding.
                    for _ in 0..2 {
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
                        let body = json!({"collections": [{"id": 1, "owner": {"id": 7},
                            "encryptedKey": "", "type": "album", "updationTime": 2, "isDeleted": false}]})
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
        verifier: Default::default(),
        token: ente_core::crypto::SecretString::new("test-token".into()),
    };
    let store = Arc::new(Mutex::new(replica_with_file(33)?));
    let events = test_events();
    let ledger = Arc::new(Mutex::new(replica::RemovalLedger::default()));
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        replica::sync(Arc::new(client), store.clone(), &events, 9, ledger.clone()),
    )
    .await?;
    assert!(result.is_err(), "the seeded envelope ends the sync as an error");
    assert_eq!(lock(&store).cursor("collections")?, 2, "the skipped page committed");
    assert!(!lock(&store).is_visible(33)?, "the skipped album hides its file");
    assert!(
        lock(&ledger).committed_unpublished(),
        "a skipped-only commit still owes a SyncDone on the retry"
    );
    server.join().unwrap();
    Ok(())
}

/// Issue #189: a sync whose diff pages are all empty committed nothing, so it
/// settles as `SyncUnchanged` — no `SyncDone` (which would reload a settled
/// gallery) and no `SyncProgress` (which would wake the UI). The periodic
/// and focus syncs hit this path on every idle tick.
#[tokio::test(flavor = "current_thread")]
async fn sync_with_empty_diffs_settles_unchanged_without_progress() -> Result<()> {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let origin = format!("http://{}", listener.local_addr()?);
    listener.set_nonblocking(true)?;
    let server = std::thread::Builder::new()
        .name("sync-empty-fixture".to_string())
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    // Answer by route: an empty store asks only the collections
                    // diff and the trash diff (no collections, no files loop).
                    for _ in 0..2 {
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
                        let read = socket.read(&mut request).unwrap();
                        assert!(read > 0);
                        let head = String::from_utf8_lossy(&request[..read]);
                        let body = if head.starts_with("GET /collections/v2?") {
                            r#"{"collections":[]}"#
                        } else {
                            r#"{"diff":[],"hasMore":false}"#
                        };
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
        verifier: Default::default(),
        token: ente_core::crypto::SecretString::new("test-token".into()),
    };
    let store = Arc::new(Mutex::new(Store::memory()?));
    let events = test_events();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        replica::sync(
            Arc::new(client),
            store,
            &events,
            9,
            Arc::new(Mutex::new(replica::RemovalLedger::default())),
        ),
    )
    .await?;
    result?;
    {
        let queue = lock(&events.queue);
        assert_eq!(
            queue.len(),
            1,
            "an empty sync settles unchanged and nothing else: {queue:?}"
        );
        assert!(matches!(queue.front(), Some(Event::SyncUnchanged(_))), "{queue:?}");
    }
    server.join().unwrap();
    Ok(())
}
