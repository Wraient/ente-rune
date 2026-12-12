//! Real `replica::sync` fixtures for committed-stage removal and restore notifications.
//! A local HTTP listener serves the diff pages; no network and no real credentials.

use super::*;
use ente_collections::client;
use ente_core::{
    b64,
    crypto::{blob, secretbox},
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    sync::{Arc, Mutex},
};
use tokio::time::{Duration, timeout};

struct PageServer {
    origin: String,
    worker: std::thread::JoinHandle<()>,
}

impl PageServer {
    /// Serve one HTTP response per accepted connection, in order, then stop.
    fn start(responses: Vec<String>) -> Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let origin = format!("http://{}", listener.local_addr()?);
        listener.set_nonblocking(true)?;
        let worker = std::thread::Builder::new()
            .name("sync-removal-fixture".into())
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async move {
                        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                        for response in responses {
                            let (socket, _) = timeout(Duration::from_secs(10), listener.accept())
                                .await
                                .unwrap()
                                .unwrap();
                            let mut socket = socket.into_std().unwrap();
                            socket.set_nonblocking(false).unwrap();
                            socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                            let mut request = [0; 4096];
                            assert!(socket.read(&mut request).unwrap() > 0);
                            write!(
                                socket,
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                response.len(),
                                response
                            )
                            .unwrap();
                        }
                    });
            })?;
        Ok(Self { origin, worker })
    }

    fn finish(self) {
        self.worker.join().unwrap();
    }
}

fn client(origin: String, master_key: Key) -> Result<Arc<session::Client>> {
    Ok(Arc::new(session::Client {
        session: Session::new(
            ApiConfig::new(origin.clone()),
            7,
            master_key,
            Key::generate(),
            SecretKey::try_from_slice(&[4; 32])?,
        )?,
        thumbnails: ente_core::http::Api::new(ente_core::http::Http::new()?, ApiConfig::new(origin)),
        production: false,
        verifier: Default::default(),
        token: ente_core::crypto::SecretString::new("test-token".into()),
    }))
}

/// A readable owned album, encrypted with the user's master key; returns its remote page value
/// and the album key file metadata must be sealed with.
fn album(id: i64, master_key: &Key) -> Result<(Value, Key)> {
    let key = Key::generate();
    let encrypted_key = secretbox::encrypt(key.as_bytes(), master_key);
    let name = secretbox::encrypt(b"Album", &key);
    Ok((
        json!({
            "id": id,
            "owner": {"id": 7},
            "encryptedKey": b64::encode(&encrypted_key.encrypted_data),
            "keyDecryptionNonce": b64::encode(encrypted_key.nonce.as_bytes()),
            "encryptedName": b64::encode(&name.encrypted_data),
            "nameDecryptionNonce": b64::encode(name.nonce.as_bytes()),
            "type": "album",
            "updationTime": 1,
            "isDeleted": false
        }),
        key,
    ))
}

fn readable_file(id: i64, collection_id: i64, album_key: &Key) -> Result<Value> {
    let file_key = Key::generate();
    let encrypted_key = secretbox::encrypt(file_key.as_bytes(), album_key);
    let metadata = blob::encrypt(br#"{"title":"photo.jpg","fileType":0,"creationTime":1}"#, &file_key)?;
    let header = b64::encode(blob::encrypt(b"x", &file_key)?.decryption_header.as_bytes());
    Ok(json!({
        "id": id,
        "ownerID": 7,
        "collectionID": collection_id,
        "encryptedKey": b64::encode(&encrypted_key.encrypted_data),
        "keyDecryptionNonce": b64::encode(encrypted_key.nonce.as_bytes()),
        "file": {"decryptionHeader": header, "objectKey": "o"},
        "thumbnail": {"decryptionHeader": header, "objectKey": "t"},
        "metadata": {
            "decryptionHeader": b64::encode(metadata.decryption_header.as_bytes()),
            "encryptedData": b64::encode(&metadata.encrypted_data)
        },
        "isDeleted": false,
        "updationTime": id
    }))
}

fn deleted_file(id: i64, collection_id: i64) -> Value {
    json!({
        "id": id,
        "ownerID": 7,
        "collectionID": collection_id,
        "encryptedKey": "",
        "keyDecryptionNonce": "",
        "file": {"decryptionHeader": ""},
        "metadata": {"decryptionHeader": ""},
        "isDeleted": true,
        "updationTime": id
    })
}

fn file_page(files: &[Value]) -> String {
    json!({"diff": files, "hasMore": false}).to_string()
}

fn empty_collections() -> String {
    json!({"collections": []}).to_string()
}

fn empty_trash() -> String {
    json!({"diff": [], "hasMore": false}).to_string()
}

/// Store with the given readable albums and one visible file in the first album.
fn seeded_replica(albums: &[(Value, Key)], file_id: i64) -> Result<Store> {
    let mut store = Store::memory()?;
    let changes = albums
        .iter()
        .map(|(remote, _)| {
            let remote: client::Collection = serde_json::from_value(remote.clone())?;
            Ok((
                remote.id,
                Some(ente_store::Collection {
                    id: remote.id,
                    name: "Album".into(),
                    kind: "album".into(),
                    visibility: "visible".into(),
                    remote_json: serde_json::to_string(&remote)?,
                }),
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    store.apply_collections(&changes, &[], 0)?;
    store.apply_files(
        1,
        &[ente_store::FileChange {
            id: file_id,
            file: Some(File {
                owner_id: 0,
                id: file_id,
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
        0,
    )?;
    Ok(store)
}

#[tokio::test(flavor = "current_thread")]
async fn a_file_page_deletion_is_reported_by_the_real_sync() -> Result<()> {
    let master_key = Key::generate();
    let (remote, _) = album(1, &master_key)?;
    let store = Arc::new(Mutex::new(seeded_replica(&[(remote, Key::generate())], 33)?));
    let server = PageServer::start(vec![
        empty_collections(),
        file_page(&[deleted_file(33, 1)]),
        empty_trash(),
    ])?;
    let events = test_events();
    timeout(
        Duration::from_secs(10),
        replica::sync(
            client(server.origin.clone(), master_key)?,
            store.clone(),
            &events,
            2,
            Arc::new(Mutex::new(replica::RemovalLedger::default())),
        ),
    )
    .await??;
    server.finish();
    assert!(!lock(&store).is_visible(33)?);
    let removed = lock(&events.queue)
        .iter()
        .find_map(|e| match e {
            Event::FilesRemoved {
                generation: 2,
                files: RemovedFiles::Ids(ids),
            } => Some(ids.clone()),
            _ => None,
        })
        .expect("file-page deletion was not published");
    assert_eq!(removed, [33]);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_later_album_membership_restores_a_reported_removal_before_a_failed_stage() -> Result<()> {
    let master_key = Key::generate();
    let (album_one, key_one) = album(1, &master_key)?;
    let (album_two, key_two) = album(2, &master_key)?;
    let restored = readable_file(1, 2, &key_two)?;
    let store = Arc::new(Mutex::new(seeded_replica(
        &[(album_one, key_one), (album_two, key_two)],
        1,
    )?));
    let server = PageServer::start(vec![
        empty_collections(),
        file_page(&[deleted_file(1, 1)]),
        file_page(&[restored]),
        // The final stage fails: the restore must already be published and applied.
        "{}".into(),
    ])?;
    let events = test_events();
    let result = timeout(
        Duration::from_secs(10),
        replica::sync(
            client(server.origin.clone(), master_key)?,
            store.clone(),
            &events,
            4,
            Arc::new(Mutex::new(replica::RemovalLedger::default())),
        ),
    )
    .await?;
    assert!(result.is_err(), "the malformed trash page must fail the sync");
    server.finish();
    assert_eq!(
        lock(&events.queue)
            .iter()
            .filter(|e| matches!(e, Event::SyncDone(_)))
            .count(),
        0
    );
    let notifications = lock(&events.queue)
        .iter()
        .filter_map(|e| match e {
            Event::FilesRemoved {
                generation: 4,
                files: RemovedFiles::Ids(ids),
            } => Some(format!("removed {ids:?}")),
            Event::FilesRestored { generation: 4, ids } => Some(format!("restored {ids:?}")),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(notifications, ["removed [1]", "restored [1]"]);
    assert!(lock(&store).is_visible(1)?);
    Ok(())
}

#[test]
fn a_failed_count_read_keeps_the_ledger_for_the_retry() -> Result<()> {
    let events = test_events();
    let store = Arc::new(Mutex::new(replica_with_file(1)?));
    let ledger = Arc::new(Mutex::new(replica::RemovalLedger::default()));
    lock(&ledger).record(3, vec![1]);
    let failed = replica::publish_sync_done(&events, &ledger, 3, true, || {
        Err(anyhow::anyhow!("injected count read failure"))
    });
    assert!(failed.is_err(), "the injected count failure must surface");
    assert!(
        lock(&events.queue).iter().all(|e| !matches!(e, Event::SyncDone(_))),
        "no completion may be published after a failed count read"
    );
    assert_eq!(lock(&ledger).tracked(), [1], "the retry still owns the ids to re-check");
    // A same-generation retry probes the retained ids and still emits the restore.
    replica::report_stage(&events, store.as_ref(), &ledger, 3, Vec::new())?;
    assert!(
        lock(&events.queue)
            .iter()
            .any(|e| matches!(e, Event::FilesRestored { ids, .. } if ids == &[1])),
        "retry did not publish the restore"
    );
    replica::publish_sync_done(&events, &ledger, 3, true, || {
        Ok(ente_store::Counts {
            collections: 1,
            files: 1,
            trash: 0,
        })
    })?;
    assert!(
        lock(&ledger).tracked().is_empty(),
        "successful completion retires the ledger"
    );
    assert!(lock(&events.queue).iter().any(|e| matches!(e, Event::SyncDone(_))));
    Ok(())
}

#[test]
fn a_finished_sync_keeps_removed_ids_for_a_later_restore() -> Result<()> {
    // Cross-sync restores (un-trash commits in its own sync, which removes nothing):
    // the removal ledger must survive `finish` so the next stage still probes the ids.
    let events = test_events();
    let store = Arc::new(Mutex::new(replica_with_file(1)?));
    let ledger = Arc::new(Mutex::new(replica::RemovalLedger::default()));
    lock(&ledger).record(3, vec![1]);
    replica::publish_sync_done(&events, &ledger, 3, true, || {
        Ok(ente_store::Counts {
            collections: 1,
            files: 1,
            trash: 0,
        })
    })?;
    assert_eq!(lock(&ledger).tracked(), [1], "finish must keep same-generation ids");
    replica::report_stage(&events, store.as_ref(), &ledger, 3, Vec::new())?;
    assert!(
        lock(&events.queue)
            .iter()
            .any(|e| matches!(e, Event::FilesRestored { ids, .. } if ids == &[1])),
        "later restore did not publish"
    );
    assert!(lock(&ledger).tracked().is_empty(), "visible ids retire on the probe");
    Ok(())
}

#[test]
fn ledger_resets_with_the_generation_and_stops_tracking_after_overflow() {
    let mut ledger = replica::RemovalLedger::default();
    assert!(matches!(ledger.record(3, vec![7]), replica::Recorded::Ids(ids) if ids == [7]));
    assert_eq!(ledger.tracked(), [7]);
    // A retired gallery generation owns no ids.
    assert!(matches!(ledger.record(4, vec![8]), replica::Recorded::Ids(ids) if ids == [8]));
    assert_eq!(ledger.tracked(), [8], "the previous generation's ids must not survive");
    // The cap is shared with the event payload: one past it overflows for good.
    assert!(matches!(
        ledger.record(4, (0..crate::removal::MAX_REMOVAL_IDS as i64 + 1).collect()),
        replica::Recorded::Overflowed
    ));
    assert!(matches!(ledger.record(4, vec![9]), replica::Recorded::Overflowed));
    ledger.finish(4);
    assert!(matches!(ledger.record(4, vec![9]), replica::Recorded::Ids(ids) if ids == [9]));
}

#[tokio::test(flavor = "current_thread")]
async fn trash_keeps_the_envelope_of_a_collection_deleted_in_the_same_sync() -> Result<()> {
    // The collection stage deletes album 1 before the trash stage runs; the trash entry
    // still needs that album's envelope to resolve its file key.
    let master_key = Key::generate();
    let (album_remote, album_key) = album(1, &master_key)?;
    let store = Arc::new(Mutex::new(seeded_replica(&[(album_remote, Key::generate())], 33)?));
    let deletion = json!({
        "id": 1,
        "owner": {"id": 7},
        "encryptedKey": "",
        "keyDecryptionNonce": "",
        "name": "Album",
        "type": "album",
        "updationTime": 2,
        "isDeleted": true
    });
    let trash_entry = json!({
        "file": readable_file(33, 1, &album_key)?,
        "isDeleted": false,
        "isRestored": false,
        "deleteBy": 99,
        "createdAt": 1,
        "updatedAt": 1
    });
    let server = PageServer::start(vec![
        json!({"collections": [deletion]}).to_string(),
        empty_collections(),
        json!({"diff": [trash_entry], "hasMore": false}).to_string(),
    ])?;
    let events = test_events();
    timeout(
        Duration::from_secs(10),
        replica::sync(
            client(server.origin.clone(), master_key)?,
            store.clone(),
            &events,
            1,
            Arc::new(Mutex::new(replica::RemovalLedger::default())),
        ),
    )
    .await??;
    server.finish();
    assert!(
        lock(&store).file_envelope(33)?.is_some(),
        "the deleted album's envelope was not retained for the trash entry"
    );
    Ok(())
}
