//! Real runner against a loopback mock of the mutation endpoints (fixture only):
//! scripted mutation statuses, empty diff pages for the reconcile sync.
use super::*;
use crate::{LibraryVisibility, MutateReply, MutateRequest};
use ente_core::{
    Session, b64,
    crypto::{Header, Key, Nonce, SecretKey, blob, sealed, secretbox},
    http::{Api, ApiConfig, Http},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
#[derive(Clone, Debug)]
pub(super) struct Recorded {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) body: Value,
}
pub(super) struct MockServer {
    pub(super) origin: String,
    pub(super) requests: Arc<Mutex<Vec<Recorded>>>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) thread: Option<std::thread::JoinHandle<Result<()>>>,
}
impl MockServer {
    pub(super) fn start(statuses: Vec<u16>) -> Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let origin = format!("http://{}", listener.local_addr()?);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let statuses = Arc::new(Mutex::new(VecDeque::from(statuses)));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_requests, thread_stop) = (requests.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("mutate-loopback".into())
            .spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            stream.set_nonblocking(false)?;
                            stream.set_read_timeout(Some(Duration::from_secs(10)))?;
                            stream.set_write_timeout(Some(Duration::from_secs(10)))?;
                            let request = read_request(&mut stream)?;
                            let (status, body) = respond(&statuses, &request);
                            lock(&thread_requests).push(request);
                            let response = format!(
                                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            stream.write_all(response.as_bytes())?;
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
                Ok(())
            })?;
        Ok(Self {
            origin,
            requests,
            stop,
            thread: Some(thread),
        })
    }
    pub(super) fn recorded(&self) -> Vec<Recorded> {
        lock(&self.requests).clone()
    }
}
impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
fn read_request(stream: &mut std::net::TcpStream) -> Result<Recorded> {
    use std::io::BufRead;
    let mut reader = std::io::BufReader::new(stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || head.len() > 64 * 1024 {
            anyhow::bail!("eof in mock request headers");
        }
        head.push_str(&line);
    }
    let mut lines = head.lines();
    let mut parts = lines.next().unwrap_or_default().split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let length = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    drop(reader);
    Ok(Recorded {
        method,
        path,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    })
}
fn respond(statuses: &Mutex<VecDeque<u16>>, request: &Recorded) -> (u16, String) {
    if request.method == "GET" {
        let body = if request.path.contains("/collections/v2") && !request.path.contains("/diff") {
            json!({"collections": []})
        } else {
            json!({"diff": [], "hasMore": false})
        };
        return (200, body.to_string());
    }
    if request.path == "/files/trash" {
        let mut ids: Vec<i64> = request.body["items"].as_array().map_or_else(Vec::new, |items| {
            items.iter().filter_map(|item| item["fileID"].as_i64()).collect()
        });
        ids.sort_unstable();
        if ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return (400, "{}".into());
        }
    }
    let status = statuses
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop_front()
        .unwrap_or(200);
    let body = if request.method == "POST" && request.path == "/collections" {
        json!({"collection": {"id": 44}}).to_string()
    } else {
        "{}".into()
    };
    (status, body)
}
pub(super) fn sealed_magic(value: &Value, key: &Key, version: i64) -> Result<Value> {
    let blob = blob::encrypt(serde_json::to_string(value)?.as_bytes(), key)?;
    Ok(json!({
        "version": version,
        "count": value.as_object().map_or(0, serde_json::Map::len),
        "data": b64::encode(&blob.encrypted_data),
        "header": b64::encode(blob.decryption_header.as_bytes()),
    }))
}
pub(super) fn open_magic(value: &Value, key: &Key) -> Result<Value> {
    let plaintext = blob::decrypt(
        &b64::decode(value["data"].as_str().expect("magic data"))?,
        &Header::try_from_slice(&b64::decode(value["header"].as_str().expect("magic header"))?)?,
        key,
    )?;
    Ok(serde_json::from_slice(&plaintext)?)
}
pub(super) struct World {
    pub(super) master: Key,
    pub(super) secret: SecretKey,
    pub(super) source_key: Key,
    pub(super) target_key: Key,
    pub(super) sharee_key: Key,
    pub(super) file_key: Key,
    pub(super) magic_file_key: Key,
    pub(super) collection1: String,
    pub(super) collection2: String,
    pub(super) collection3: String,
    pub(super) file33: String,
    pub(super) file35: String,
    pub(super) file34: String,
    pub(super) file36: String,
    pub(super) file37: String,
    pub(super) file38: String,
}
pub(super) fn collection_json(
    id: i64,
    owner: i64,
    key: &Key,
    master: &Key,
    secret: &SecretKey,
    private: Option<Value>,
    shared: Option<Value>,
) -> Result<String> {
    let mut value = json!({"id": id, "owner": {"id": owner}, "name": "Album", "type": "album", "updationTime": 1});
    if owner == 7 {
        let sealed_key = secretbox::encrypt(key.as_bytes(), master);
        value["encryptedKey"] = json!(b64::encode(&sealed_key.encrypted_data));
        value["keyDecryptionNonce"] = json!(b64::encode(sealed_key.nonce.as_bytes()));
    } else {
        value["encryptedKey"] = json!(b64::encode(&sealed::seal(key.as_bytes(), &secret.public_key())?));
    }
    if let Some(private) = private {
        value["magicMetadata"] = private;
    }
    if let Some(shared) = shared {
        value["sharedMagicMetadata"] = shared;
    }
    Ok(value.to_string())
}
pub(super) fn file_json(
    id: i64,
    collection_id: i64,
    owner: i64,
    file_key: &Key,
    collection_key: &Key,
    magic: Option<Value>,
) -> Result<String> {
    let sealed_key = secretbox::encrypt(file_key.as_bytes(), collection_key);
    let metadata = blob::encrypt(
        serde_json::to_string(&json!({"title": "Photo", "creationTime": 1}))?.as_bytes(),
        file_key,
    )?;
    let header = b64::encode(metadata.decryption_header.as_bytes());
    let mut value = json!({"id": id, "ownerID": owner, "collectionID": collection_id,
        "encryptedKey": b64::encode(&sealed_key.encrypted_data), "keyDecryptionNonce": b64::encode(sealed_key.nonce.as_bytes()),
        "file": {"decryptionHeader": header.clone()}, "metadata": {"decryptionHeader": header, "encryptedData": b64::encode(&metadata.encrypted_data)},
        "isDeleted": false, "updationTime": 1});
    if let Some(magic) = magic {
        value["magicMetadata"] = magic;
    }
    Ok(value.to_string())
}
pub(super) fn world() -> Result<World> {
    let master = Key::generate();
    let secret = SecretKey::try_from_slice(&[4; 32])?;
    let source_key = Key::generate();
    let target_key = Key::generate();
    let sharee_key = Key::generate();
    let file_key = Key::generate();
    let magic_file_key = Key::generate();
    let coll1_magic = sealed_magic(&json!({"order": 1, "visibility": 0}), &source_key, 2)?;
    let collection1 = collection_json(1, 7, &source_key, &master, &secret, Some(coll1_magic), None)?;
    let collection2 = collection_json(2, 7, &target_key, &master, &secret, None, None)?;
    let coll3_magic = sealed_magic(&json!({"order": 1, "visibility": 0}), &sharee_key, 5)?;
    let collection3 = collection_json(3, 9, &sharee_key, &master, &secret, None, Some(coll3_magic))?;
    let file33 = file_json(33, 1, 7, &file_key, &source_key, None)?;
    let file35_magic = sealed_magic(&json!({"keep": {"x": 1}, "visibility": 0}), &magic_file_key, 3)?;
    let file35 = file_json(35, 1, 7, &magic_file_key, &source_key, Some(file35_magic))?;
    let file34 = file_json(34, 1, 7, &file_key, &source_key, None)?;
    let file36 = file_json(36, 1, 9, &file_key, &source_key, None)?;
    let file37 = file_json(37, 1, 7, &file_key, &source_key, None)?;
    let file38 = file_json(38, 3, 7, &file_key, &sharee_key, None)?;
    Ok(World {
        master,
        secret,
        source_key,
        target_key,
        sharee_key,
        file_key,
        magic_file_key,
        collection1,
        collection2,
        collection3,
        file33,
        file35,
        file34,
        file36,
        file37,
        file38,
    })
}
fn store_collection(id: i64, remote_json: &str) -> ente_store::Collection {
    ente_store::Collection {
        id,
        name: "Album".into(),
        kind: "album".into(),
        visibility: "visible".into(),
        remote_json: remote_json.into(),
    }
}
pub(super) fn store_file(id: i64, owner_id: i64) -> ente_store::File {
    ente_store::File {
        id,
        owner_id,
        title: "Photo".into(),
        creation_time: id,
        kind: "image".into(),
        width: None,
        height: None,
        visibility: "visible".into(),
    }
}
pub(super) fn file_change(id: i64, file: Option<ente_store::File>, remote: String) -> ente_store::FileChange {
    ente_store::FileChange {
        id,
        file,
        remote_json: remote,
    }
}
fn trash_change(id: i64, remote_json: String, file_json: String, collection_json: String) -> ente_store::TrashChange {
    ente_store::TrashChange {
        id,
        collection_id: 1,
        removed: false,
        remote_json,
        file_json: Some(file_json),
        collection_json: Some(collection_json),
    }
}
pub(super) fn seeded_store(world: &World) -> Result<Store> {
    let mut store = Store::memory()?;
    let collections: Vec<(i64, Option<ente_store::Collection>)> = [
        (1, &world.collection1),
        (2, &world.collection2),
        (3, &world.collection3),
    ]
    .into_iter()
    .map(|(id, json)| (id, Some(store_collection(id, json))))
    .collect();
    store.apply_collections(&collections, &[], 10)?;
    let members: Vec<ente_store::FileChange> = [
        (33, 7, &world.file33),
        (35, 7, &world.file35),
        (36, 9, &world.file36),
        (37, 7, &world.file37),
    ]
    .into_iter()
    .map(|(id, owner, remote)| file_change(id, Some(store_file(id, owner)), remote.clone()))
    .collect();
    store.apply_files(1, &members, &[], 11)?;
    store.apply_files(
        3,
        &[
            file_change(37, Some(store_file(37, 7)), world.file37.clone()),
            file_change(38, Some(store_file(38, 7)), world.file38.clone()),
        ],
        &[],
        12,
    )?;
    let trash_item = json!({"file": serde_json::from_str::<Value>(&world.file34)?, "isDeleted": false, "isRestored": false, "deleteBy": 999, "createdAt": 1, "updatedAt": 12});
    store.apply_trash(
        &[trash_change(
            34,
            trash_item.to_string(),
            world.file34.clone(),
            world.collection1.clone(),
        )],
        12,
    )?;
    Ok(store)
}
pub(super) fn runner_with(dir: &std::path::Path, origin: &str, world: &World, store: Store) -> Result<Runner> {
    let mut runner = super::tests::signed_in_runner(dir)?;
    runner.store = Arc::new(Mutex::new(store));
    let client = Arc::new(Client {
        session: Session::new(
            ApiConfig::new(origin.into()),
            7,
            Key::from_bytes(*world.master.as_bytes()),
            Key::generate(),
            SecretKey::try_from_slice(world.secret.as_bytes())?,
        )?,
        thumbnails: Api::new(Http::new()?, ApiConfig::new(origin.into())),
        production: false,
        verifier: Default::default(),
        token: ente_core::crypto::SecretString::new("test-token".into()),
    });
    runner.scheduler = Scheduler::new(Some(client));
    Ok(runner)
}
fn setup(statuses: Vec<u16>) -> Result<(tempfile::TempDir, World, MockServer, Runner)> {
    let dir = tempfile::tempdir()?;
    let world = world()?;
    let mock = MockServer::start(statuses)?;
    let runner = runner_with(dir.path(), &mock.origin, &world, seeded_store(&world)?)?;
    Ok((dir, world, mock, runner))
}
pub(super) async fn run_mutation(runner: &mut Runner, request: MutateRequest) -> Result<MutateReply> {
    runner.command(Command::Mutate(request)).await?;
    let mut replies = Vec::new();
    lock(&runner.events.queue).retain(|event| {
        if let Event::Mutate(reply) = event {
            replies.push(*reply);
        }
        !matches!(event, Event::Mutate(_))
    });
    assert_eq!(replies.len(), 1, "exactly one terminal reply per request");
    Ok(replies[0])
}
pub(super) async fn finish_sync(runner: &mut Runner) -> Result<Vec<Event>> {
    while let Some(_done) = tokio::time::timeout(Duration::from_secs(15), runner.sync.join_next_with_id()).await? {}
    Ok(lock(&runner.events.queue).drain(..).collect())
}
pub(super) fn only_request(mock: &MockServer, method: &str, path: &str) -> Recorded {
    let mut found = mock
        .recorded()
        .into_iter()
        .filter(|r| r.method == method && r.path == path);
    let first = found.next().expect("expected request");
    assert!(found.next().is_none(), "expected exactly one {method} {path}");
    first
}
pub(super) fn has_sync_settled(events: &[Event]) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::SyncDone(_) | Event::SyncUnchanged(_)))
}
#[tokio::test(flavor = "current_thread")]
async fn move_delete_and_empty_post_expected_bodies_then_sync() -> Result<()> {
    let (_dir, _world, mock, mut runner) = setup(vec![200, 200, 200, 200])?;
    let req = MutateRequest::MoveToTrash {
        attempt: 5,
        files: vec![33],
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::MovedToTrash { attempt: 5 }
    );
    let body = only_request(&mock, "POST", "/files/trash").body;
    assert_eq!(body, json!({"items": [{"fileID": 33, "collectionID": 1}]}));
    assert!(has_sync_settled(&finish_sync(&mut runner).await?));
    let req = MutateRequest::DeletePermanently {
        attempt: 6,
        files: vec![33],
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::DeletedPermanently { attempt: 6 }
    );
    assert_eq!(
        only_request(&mock, "POST", "/trash/delete").body,
        json!({"fileIDs": [33]})
    );
    let req = MutateRequest::EmptyTrash {
        attempt: 7,
        last_updated_at: 4242,
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::TrashEmptied { attempt: 7 }
    );
    assert_eq!(
        only_request(&mock, "POST", "/trash/empty").body,
        json!({"lastUpdatedAt": 4242})
    );
    // File 37 is in owned coll1 + sharee coll3: one item naming the owned one.
    let req = MutateRequest::MoveToTrash {
        attempt: 30,
        files: vec![37, 37],
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::MovedToTrash { attempt: 30 }
    );
    let recorded = mock.recorded();
    let trash_posts: Vec<&Recorded> = recorded.iter().filter(|r| r.path == "/files/trash").collect();
    assert_eq!(trash_posts.len(), 2);
    assert_eq!(
        trash_posts[1].body,
        json!({"items": [{"fileID": 37, "collectionID": 1}]})
    );
    let req = MutateRequest::MoveToTrash {
        attempt: 31,
        files: vec![38],
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::Failed {
            attempt: 31,
            reason: crate::MutateFailure::Permanent
        }
    );
    assert_eq!(mock.recorded().iter().filter(|r| r.path == "/files/trash").count(), 2);
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn restore_rewraps_each_file_key_under_the_target_collection_key() -> Result<()> {
    let (_dir, world, mock, mut runner) = setup(vec![200])?;
    let reply = run_mutation(
        &mut runner,
        MutateRequest::Restore {
            attempt: 8,
            collection: 2,
            files: vec![34],
        },
    )
    .await?;
    assert_eq!(
        reply,
        MutateReply::Restored {
            attempt: 8,
            collection: 2
        }
    );
    let request = only_request(&mock, "POST", "/collections/restore-files");
    assert_eq!(request.body["collectionID"], 2);
    let item = &request.body["files"][0];
    assert_eq!(item["id"], 34);
    let nonce = Nonce::try_from_slice(&b64::decode(item["keyDecryptionNonce"].as_str().expect("nonce"))?)?;
    let sealed_key = b64::decode(item["encryptedKey"].as_str().expect("encrypted key"))?;
    let opened = secretbox::decrypt(&sealed_key, &nonce, &world.target_key)?;
    assert_eq!(opened.as_slice(), world.file_key.as_bytes());
    assert!(secretbox::decrypt(&sealed_key, &nonce, &world.source_key).is_err());
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn set_file_visibility_merges_over_existing_magic_metadata() -> Result<()> {
    let (_dir, world, mock, mut runner) = setup(vec![200])?;
    let reply = run_mutation(
        &mut runner,
        MutateRequest::SetFileVisibility {
            attempt: 9,
            files: vec![35],
            visibility: LibraryVisibility::Archived,
        },
    )
    .await?;
    assert_eq!(reply, MutateReply::FileVisibilitySet { attempt: 9 });
    let request = only_request(&mock, "PUT", "/files/magic-metadata");
    let magic = &request.body["metadataList"][0]["magicMetadata"];
    assert_eq!(request.body["metadataList"][0]["id"], 35);
    assert_eq!(magic["version"], 3, "the remote version is kept, never invented");
    assert_eq!(magic["count"], 2);
    assert_eq!(
        open_magic(magic, &world.magic_file_key)?,
        json!({"keep": {"x": 1}, "visibility": 1})
    );
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn set_collection_visibility_uses_private_route_for_owned_and_sharee_route_for_shared() -> Result<()> {
    let (_dir, world, mock, mut runner) = setup(vec![200, 200])?;
    let cases: Vec<(u64, i64, LibraryVisibility, &str, &Key, i64, Value)> = vec![
        (
            10,
            1,
            LibraryVisibility::Archived,
            "/collections/magic-metadata",
            &world.source_key,
            2,
            json!({"order": 1, "visibility": 1}),
        ),
        (
            11,
            3,
            LibraryVisibility::Visible,
            "/collections/sharee-magic-metadata",
            &world.sharee_key,
            5,
            json!({"order": 1, "visibility": 0}),
        ),
    ];
    for (attempt, collection, visibility, path, key, version, expected) in cases {
        let req = MutateRequest::SetCollectionVisibility {
            attempt,
            collection,
            visibility,
        };
        assert_eq!(
            run_mutation(&mut runner, req).await?,
            MutateReply::CollectionVisibilitySet { attempt, collection }
        );
        let sent = only_request(&mock, "PUT", path);
        assert_eq!(sent.body["id"], collection);
        assert_eq!(sent.body["magicMetadata"]["version"], version);
        assert_eq!(open_magic(&sent.body["magicMetadata"], key)?, expected);
    }
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn partial_batch_failure_stops_later_batches_with_one_failed_reply() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let world = world()?;
    let mut store = seeded_store(&world)?;
    let changes: Vec<ente_store::FileChange> = (100..=1100)
        .map(|id| file_change(id, Some(store_file(id, 7)), world.file33.clone()))
        .collect();
    store.apply_files(1, &changes, &[], 20)?;
    let mock = MockServer::start(vec![200, 400])?;
    let mut runner = runner_with(dir.path(), &mock.origin, &world, store)?;
    let reply = run_mutation(
        &mut runner,
        MutateRequest::MoveToTrash {
            attempt: 12,
            files: (100..=1100).collect(),
        },
    )
    .await?;
    assert_eq!(
        reply,
        MutateReply::Failed {
            attempt: 12,
            reason: crate::MutateFailure::Permanent
        }
    );
    let posts: Vec<Recorded> = mock
        .recorded()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/files/trash")
        .collect();
    assert_eq!(
        posts.len(),
        2,
        "the first batch committed; the failed batch stops the rest"
    );
    assert_eq!(posts[0].body["items"].as_array().expect("items").len(), 1000);
    assert_eq!(posts[1].body["items"].as_array().expect("items").len(), 1);
    assert!(
        has_sync_settled(&finish_sync(&mut runner).await?),
        "a partially committed mutation still syncs, so the retry sees batch one as applied"
    );
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn retry_skips_files_an_earlier_committed_batch_already_applied() -> Result<()> {
    let (_dir, world, mock, mut runner) = setup(vec![])?;
    lock(&runner.store).apply_files(
        2,
        &[file_change(33, Some(store_file(33, 7)), world.file33.clone())],
        &[],
        21,
    )?;
    let req = MutateRequest::Restore {
        attempt: 15,
        collection: 2,
        files: vec![33],
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::Restored {
            attempt: 15,
            collection: 2
        }
    );
    for collection_id in [1, 2] {
        lock(&runner.store).apply_files(collection_id, &[file_change(33, None, "{}".into())], &[], 22)?;
    }
    let remote = json!({"file": serde_json::from_str::<Value>(&world.file33)?, "deleteBy": 999}).to_string();
    lock(&runner.store).apply_trash(
        &[trash_change(
            33,
            remote,
            world.file33.clone(),
            world.collection1.clone(),
        )],
        23,
    )?;
    let req = MutateRequest::MoveToTrash {
        attempt: 16,
        files: vec![33],
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::MovedToTrash { attempt: 16 }
    );
    let recorded = mock.recorded();
    assert!(
        recorded.iter().all(|r| r.method != "POST"),
        "both retries skipped without posting: {recorded:?}"
    );
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn transient_fail_closed_and_stale_attempts_post_nothing() -> Result<()> {
    let (_dir, world, mock, mut runner) = setup(vec![500, 200])?;
    let req = MutateRequest::MoveToTrash {
        attempt: 18,
        files: vec![33],
    };
    let reply = run_mutation(&mut runner, req).await?;
    assert_eq!(
        reply,
        MutateReply::Failed {
            attempt: 18,
            reason: crate::MutateFailure::Transient
        }
    );
    assert!(!has_sync_settled(&finish_sync(&mut runner).await?));
    let req = MutateRequest::SetFileVisibility {
        attempt: 20,
        files: vec![36],
        visibility: LibraryVisibility::Archived,
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::Failed {
            attempt: 20,
            reason: crate::MutateFailure::Permanent
        }
    );
    let req = MutateRequest::Restore {
        attempt: 21,
        collection: 2,
        files: vec![999],
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::Failed {
            attempt: 21,
            reason: crate::MutateFailure::Permanent
        }
    );
    let req = MutateRequest::MoveToTrash {
        attempt: 14,
        files: vec![999],
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::Failed {
            attempt: 14,
            reason: crate::MutateFailure::Permanent
        }
    );
    assert!(
        mock.recorded()
            .iter()
            .all(|r| r.method != "PUT" && r.path != "/collections/restore-files")
    );
    let req = MutateRequest::SetFileVisibility {
        attempt: 22,
        files: vec![33],
        visibility: LibraryVisibility::Visible,
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::FileVisibilitySet { attempt: 22 }
    );
    let magic = &only_request(&mock, "PUT", "/files/magic-metadata").body["metadataList"][0]["magicMetadata"];
    assert_eq!(magic["version"], 1);
    assert_eq!(magic["count"], 1);
    assert_eq!(open_magic(magic, &world.file_key)?, json!({"visibility": 0}));
    runner.scheduler = Scheduler::new(None);
    let req = MutateRequest::MoveToTrash {
        attempt: 13,
        files: vec![33],
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::Refused {
            attempt: 13,
            reason: crate::MutateRefusal::Closed
        }
    );
    let posted = mock.recorded().iter().filter(|r| r.method != "GET").count();
    assert_eq!(
        posted, 2,
        "only the transient batch and the magic PUT reached the server"
    );
    // Admission bound: 16 undrained replies refuse the next request before work.
    {
        let mut queue = lock(&runner.events.queue);
        for _ in 0..16 {
            queue.push_back(Event::Mutate(MutateReply::MovedToTrash { attempt: 0 }));
        }
    }
    let req = MutateRequest::MoveToTrash {
        attempt: 19,
        files: vec![33],
    };
    runner.command(Command::Mutate(req)).await?;
    let mut replies = Vec::new();
    lock(&runner.events.queue).retain(|e| {
        if let Event::Mutate(reply) = e {
            replies.push(*reply);
        }
        !matches!(e, Event::Mutate(_))
    });
    assert_eq!(replies.len(), 17);
    assert_eq!(
        *replies.last().expect("reply"),
        MutateReply::Refused {
            attempt: 19,
            reason: crate::MutateRefusal::Closed
        }
    );
    assert_eq!(mock.recorded().iter().filter(|r| r.method != "GET").count(), 2);
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn mutation_during_running_sync_queues_reconcile_sync() -> Result<()> {
    let (_dir, _world, _mock, mut runner) = setup(vec![200])?;
    runner.apply(EngineEvent::SyncRequested).await;
    let req = MutateRequest::MoveToTrash {
        attempt: 32,
        files: vec![33],
    };
    assert_eq!(
        run_mutation(&mut runner, req).await?,
        MutateReply::MovedToTrash { attempt: 32 }
    );
    // Reap the first sync exactly as the runner loop does, then deliver its finish.
    let done = tokio::time::timeout(Duration::from_secs(15), runner.sync.join_next_with_id()).await;
    let id = match done {
        Ok(Some(Ok((id, ())))) => id,
        Ok(Some(Err(error))) => error.id(),
        _ => anyhow::bail!("first sync did not finish"),
    };
    let attempt = runner.sync_attempts.remove(&id).expect("first sync attempt");
    runner.apply(EngineEvent::SyncFinished { attempt }).await;
    assert_eq!(runner.sync_attempts.len(), 1, "queued reconcile started a second sync");
    assert!(has_sync_settled(&finish_sync(&mut runner).await?));
    Ok(())
}
