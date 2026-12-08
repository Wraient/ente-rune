#![forbid(unsafe_code)]
//! Fixture journey (MOCK server, labelled): the production adapters from `ente-sync`
//! (HTTP transport, file source, disk spool, journal store, tokio spawn/sink) drive the
//! slice-2 `ente-upload` runner against a local mock Ente API. No real account, no real
//! credentials; the token below is a fixture string the mock never validates beyond shape.
use ente_core::{
    b64,
    crypto::{Header, Key, Nonce, SecretString, secretbox},
};
use ente_sync::{
    BasicMetadataReader, DiskSpool, DuplicateEntry, FallbackThumbnailer, FileSource, HttpTransport, UploadStore,
    upload_runtime::{SinkMsg, TokioSpawn, channel_sink},
};
use ente_upload::{
    Command, CommitEvidenceRecord, Event, Input, JobId, JobSpec, MediaKind, Outcome, Runner, Seams, SourceId, Store,
    StoreError, dedupe_hash,
};
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

const PLAINTEXT: &[u8] = b"fixture-photo-bytes-for-upload-journey-0123456789";
const TITLE: &str = "IMG_0001.jpg";
const COLLECTION: i64 = 7;

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    path: String,
    headers: String,
    body: Vec<u8>,
}

#[derive(Default)]
struct MockState {
    requests: Mutex<Vec<Recorded>>,
    created: Mutex<HashMap<String, i64>>,
    objects: AtomicU64,
    files: AtomicU64,
    fail_next_put: AtomicBool,
}

struct MockServer {
    base: String,
    state: Arc<MockState>,
}

impl MockServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| panic!("bind mock server"));
        let port = listener.local_addr().unwrap_or_else(|_| panic!("local addr")).port();
        let base = format!("http://127.0.0.1:{port}");
        let state = Arc::new(MockState::default());
        let worker = state.clone();
        let base_for_thread = base.clone();
        std::thread::Builder::new()
            .name("upload-mock-server".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let Some(request) = read_request(&mut stream) else {
                        continue;
                    };
                    let (status, body) = serve(&worker, &base_for_thread, &request);
                    let response = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                }
            })
            .unwrap_or_else(|_| panic!("spawn mock server thread"));
        Self { base, state }
    }

    fn requests(&self) -> Vec<Recorded> {
        self.state
            .requests
            .lock()
            .unwrap_or_else(|_| panic!("lock requests"))
            .clone()
    }

    fn puts(&self, object: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| request.method == "PUT" && request.path == format!("/put/{object}"))
            .collect()
    }

    fn posts(&self, path: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| request.method == "POST" && request.path == path)
            .collect()
    }
}

fn read_request(stream: &mut std::net::TcpStream) -> Option<Recorded> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_lowercase();
    let first = String::from_utf8_lossy(&buffer[..header_end]);
    let first = first.lines().next()?.to_owned();
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let length: usize = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0);
    while buffer.len() < header_end + length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
    }
    let body = buffer[header_end..(header_end + length).min(buffer.len())].to_vec();
    Some(Recorded {
        method,
        path,
        headers: head,
        body,
    })
}

fn serve(state: &MockState, base: &str, request: &Recorded) -> (u16, String) {
    state
        .requests
        .lock()
        .unwrap_or_else(|_| panic!("lock requests"))
        .push(request.clone());
    let path = request.path.split('?').next().unwrap_or(&request.path);
    match (request.method.as_str(), path) {
        ("GET", "/files/upload-urls") => {
            let object = state.objects.fetch_add(1, Ordering::SeqCst) + 1;
            (
                200,
                format!("{{\"urls\":[{{\"objectKey\":\"obj-{object}\",\"url\":\"{base}/put/obj-{object}\"}}]}}"),
            )
        }
        ("POST", "/files/upload-url") => {
            let object = state.objects.fetch_add(1, Ordering::SeqCst) + 1;
            (
                200,
                format!("{{\"objectKey\":\"obj-{object}\",\"url\":\"{base}/put/obj-{object}\"}}"),
            )
        }
        ("PUT", path) if path.starts_with("/put/") => {
            if state.fail_next_put.swap(false, Ordering::SeqCst) {
                (500, "{}".into())
            } else {
                (200, "{}".into())
            }
        }
        ("POST", "/files") => {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or(serde_json::Value::Null);
            let object_key = body
                .pointer("/file/objectKey")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            let id = 9000 + state.files.fetch_add(1, Ordering::SeqCst) as i64 + 1;
            state
                .created
                .lock()
                .unwrap_or_else(|_| panic!("lock created"))
                .insert(object_key, id);
            (200, format!("{{\"id\":{id}}}"))
        }
        ("POST", "/collections/add-files") => (200, "{}".into()),
        _ => (404, "{}".into()),
    }
}

struct Harness {
    runner: Runner,
    rx: std::sync::mpsc::Receiver<SinkMsg>,
    _runtime: tokio::runtime::Runtime,
    /// Destination collection key bytes for the started job, retained so the test can
    /// unwrap what the mock received (the journey must not discard this key).
    collection_key_bytes: [u8; 32],
}

impl Harness {
    fn new(mock: &MockServer, dir: &Path, store: Arc<UploadStore>) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap_or_else(|_| panic!("tokio runtime"));
        let (sink, rx) = channel_sink(Arc::new(|| {}));
        let source = Arc::new(FileSource::new());
        source.register(SourceId::new(1), dir.join("IMG_0001.jpg"));
        let store_seam: Arc<dyn Store> = store;
        let seams = Seams {
            source,
            spool: Arc::new(DiskSpool::new(dir.join("spool"))),
            transport: Arc::new(
                HttpTransport::new(&mock.base, SecretString::new("mock-token".into()))
                    .unwrap_or_else(|_| panic!("transport")),
            ),
            store: store_seam,
            metadata: Arc::new(BasicMetadataReader),
            thumbnails: Arc::new(FallbackThumbnailer),
        };
        let runner = Runner::new(
            Arc::new(sink),
            Arc::new(TokioSpawn::new(runtime.handle().clone())),
            Arc::new(seams),
        );
        Self {
            runner,
            rx,
            _runtime: runtime,
            collection_key_bytes: [0; 32],
        }
    }

    fn drive_until(&mut self, done: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut events = Vec::new();
        loop {
            if events.iter().any(&done) {
                return events;
            }
            match self.rx.recv_timeout(Duration::from_secs(20)) {
                Ok(SinkMsg::Answer(answer)) => {
                    events.extend(self.runner.handle(Input::Answer(answer)));
                }
                Ok(SinkMsg::Progress(progress)) => {
                    events.extend(self.runner.handle(Input::Progress(progress)));
                }
                Err(error) => panic!("mock journey stalled: {error}; events so far: {events:?}"),
            }
        }
    }

    fn start(&mut self, job: JobId) -> Vec<Event> {
        let collection_key = Key::generate();
        self.collection_key_bytes = *collection_key.as_bytes();
        self.runner.handle(Input::Command(Command::Start(JobSpec {
            job,
            source: SourceId::new(1),
            collection_id: COLLECTION,
            collection_key,
            title: SecretString::new(TITLE.into()),
            kind: MediaKind::Image,
        })))
    }
}

fn fixture_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    std::fs::write(dir.path().join(TITLE), PLAINTEXT).unwrap_or_else(|_| panic!("write fixture source"));
    dir
}

fn finished(events: &[Event]) -> Option<Outcome> {
    events.iter().find_map(|event| match event {
        Event::Finished { outcome, .. } => Some(*outcome),
        _ => None,
    })
}

/// Unwraps a wire `encryptedKey`/`keyDecryptionNonce` pair under the collection key — the
/// same decoding the official client performs before it can open any uploaded file.
fn unwrap_key(encrypted_b64: &str, nonce_b64: &str, collection_key: &Key) -> Key {
    let encrypted = b64::decode(encrypted_b64).unwrap_or_else(|_| panic!("encrypted key base64"));
    let nonce_bytes = b64::decode(nonce_b64).unwrap_or_else(|_| panic!("nonce base64"));
    let nonce = Nonce::try_from_slice(&nonce_bytes).unwrap_or_else(|_| panic!("nonce length"));
    let raw = secretbox::decrypt(&encrypted, &nonce, collection_key).unwrap_or_else(|_| panic!("file key unwraps"));
    Key::try_from_slice(&raw).unwrap_or_else(|_| panic!("file key length"))
}

fn decrypt_blob(header_b64: &str, data: &[u8], key: &Key) -> Vec<u8> {
    let header_bytes = b64::decode(header_b64).unwrap_or_else(|_| panic!("header base64"));
    let header = Header::try_from_slice(&header_bytes).unwrap_or_else(|_| panic!("header"));
    ente_core::crypto::stream::decrypt_file_data(data, &header, key).unwrap_or_else(|_| panic!("blob decrypts"))
}

#[test]
fn new_file_uploads_through_mock_api() {
    let mock = MockServer::start();
    let dir = fixture_dir();
    let store = Arc::new(UploadStore::new(dir.path().join("journal.jsonl")).expect("store"));
    let mut harness = Harness::new(&mock, dir.path(), store);
    let job = JobId::new(1);
    let _ = harness.start(job);
    let events = harness.drive_until(|event| matches!(event, Event::Finished { .. } | Event::Failed { .. }));
    let outcome = finished(&events).expect("finished outcome");
    let Outcome::Uploaded(file_id) = outcome else {
        panic!("expected Uploaded, got {outcome:?}; events: {events:?}");
    };

    let file_puts = mock.puts("obj-1");
    assert_eq!(file_puts.len(), 1, "one file PUT");
    assert_eq!(
        file_puts[0].body.len(),
        PLAINTEXT.len() + 17,
        "one FINAL secretstream chunk overhead"
    );
    assert_ne!(file_puts[0].body, PLAINTEXT, "wire body is ciphertext");
    assert!(
        file_puts[0]
            .headers
            .contains("x-client-package: io.ente.photos.desktop"),
        "public PUT headers: {}",
        file_puts[0].headers
    );
    assert_eq!(mock.puts("obj-2").len(), 1, "one thumbnail PUT");

    let creates = mock.posts("/files");
    assert_eq!(creates.len(), 1, "one create");
    assert!(
        creates[0].headers.contains("x-auth-token: mock-token"),
        "auth header sent"
    );
    let body: serde_json::Value = serde_json::from_slice(&creates[0].body).expect("create body json");
    assert_eq!(body["collectionID"], COLLECTION);
    assert_eq!(body["file"]["objectKey"], "obj-1");
    assert_eq!(body["file"]["size"], file_puts[0].body.len());
    assert_eq!(body["thumbnail"]["objectKey"], "obj-2");
    assert!(
        !body["metadata"]["encryptedData"]
            .as_str()
            .expect("metadata ciphertext")
            .is_empty()
    );
    assert!(!body["encryptedKey"].as_str().expect("wrapped key").is_empty());
    let created = mock.state.created.lock().expect("created map");
    assert_eq!(created.get("obj-1"), Some(&file_id));
    drop(created);

    // Decrypt what the mock received: a wrong base64 layer, swapped header or mis-wrapped
    // file key must fail here, not just look non-empty.
    let collection_key = Key::from_bytes(harness.collection_key_bytes);
    let file_key = unwrap_key(
        body["encryptedKey"].as_str().expect("wrapped key"),
        body["keyDecryptionNonce"].as_str().expect("key nonce"),
        &collection_key,
    );
    let file_plain = decrypt_blob(
        body["file"]["decryptionHeader"].as_str().expect("file header"),
        &file_puts[0].body,
        &file_key,
    );
    assert_eq!(file_plain, PLAINTEXT, "mock-received file PUT decrypts to the original");
    let metadata_cipher =
        b64::decode(body["metadata"]["encryptedData"].as_str().expect("metadata ciphertext")).expect("metadata base64");
    let metadata_plain = decrypt_blob(
        body["metadata"]["decryptionHeader"].as_str().expect("metadata header"),
        &metadata_cipher,
        &file_key,
    );
    let metadata: serde_json::Value = serde_json::from_slice(&metadata_plain).expect("metadata json");
    assert_eq!(metadata["title"], TITLE);
    assert_eq!(metadata["fileType"], 0, "reference FileType.image is the number 0");
    let expected_hash = dedupe_hash(&mut std::io::Cursor::new(PLAINTEXT)).expect("hash fixture");
    assert_eq!(
        metadata["hash"],
        expected_hash.as_str(),
        "encrypted metadata carries the dedupe digest later uploads match against"
    );
    let thumb_puts = mock.puts("obj-2");
    let thumb_plain = decrypt_blob(
        body["thumbnail"]["decryptionHeader"]
            .as_str()
            .expect("thumbnail header"),
        &thumb_puts[0].body,
        &file_key,
    );
    assert_eq!(&thumb_plain[..2], &[0xFF, 0xD8], "thumbnail decrypts to a JPEG");
}

#[test]
fn duplicate_in_other_collection_links_without_upload() {
    let mock = MockServer::start();
    let dir = fixture_dir();
    let store = Arc::new(UploadStore::new(dir.path().join("journal.jsonl")).expect("store"));
    let hash = dedupe_hash(&mut std::io::Cursor::new(PLAINTEXT)).expect("hash fixture");
    store.register_duplicate(DuplicateEntry {
        title: TITLE.into(),
        kind: MediaKind::Image,
        hash: hash.as_str().to_owned(),
        file_id: 555,
        collection_id: 99,
        key: Some(Key::from_bytes([7; 32])),
    });
    let mut harness = Harness::new(&mock, dir.path(), store);
    let _ = harness.start(JobId::new(1));
    let events = harness.drive_until(|event| matches!(event, Event::Finished { .. } | Event::Failed { .. }));
    assert_eq!(
        finished(&events),
        Some(Outcome::AddedToCollection(555)),
        "events: {events:?}"
    );
    assert!(
        mock.requests().iter().all(|request| request.method != "PUT"),
        "duplicate never uploads bytes"
    );
    assert!(mock.posts("/files").is_empty(), "duplicate never creates a file");
    let links = mock.posts("/collections/add-files");
    assert_eq!(links.len(), 1, "one add-files link");
    let body: serde_json::Value = serde_json::from_slice(&links[0].body).expect("link body json");
    assert_eq!(body["collectionID"], COLLECTION);
    assert_eq!(body["files"][0]["id"], 555);
    let collection_key = Key::from_bytes(harness.collection_key_bytes);
    let linked_key = unwrap_key(
        body["files"][0]["encryptedKey"].as_str().expect("linked key"),
        body["files"][0]["keyDecryptionNonce"].as_str().expect("link nonce"),
        &collection_key,
    );
    assert_eq!(
        linked_key.as_bytes(),
        &[7u8; 32],
        "add-files carries the existing file key re-wrapped for the destination collection"
    );
}

#[test]
fn failed_put_then_retry_uploads() {
    let mock = MockServer::start();
    mock.state.fail_next_put.store(true, Ordering::SeqCst);
    let dir = fixture_dir();
    let store = Arc::new(UploadStore::new(dir.path().join("journal.jsonl")).expect("store"));
    let mut harness = Harness::new(&mock, dir.path(), store);
    let job = JobId::new(1);
    let _ = harness.start(job);
    let first = harness.drive_until(|event| matches!(event, Event::Failed { .. } | Event::Finished { .. }));
    assert!(
        first.iter().any(|event| matches!(
            event,
            Event::Failed {
                reason: ente_upload::Failure::Transient,
                ..
            }
        )),
        "first attempt fails transiently: {first:?}"
    );
    assert_eq!(mock.puts("obj-1").len(), 1, "one failed PUT attempt");

    let retry_events = harness.runner.handle(Input::Command(Command::Retry(job)));
    let _ = retry_events;
    let events = harness.drive_until(|event| matches!(event, Event::Finished { .. } | Event::Failed { .. }));
    assert!(
        matches!(finished(&events), Some(Outcome::Uploaded(_))),
        "retry uploads: {events:?}"
    );
    assert_eq!(mock.puts("obj-1").len(), 2, "file PUT replayed on retry");
    assert_eq!(mock.posts("/files").len(), 1, "created exactly once");
}

#[test]
fn find_commit_uses_lookup_and_never_guesses_absence() {
    let dir = fixture_dir();
    let hash = dedupe_hash(&mut std::io::Cursor::new(PLAINTEXT)).expect("hash fixture");
    let evidence = CommitEvidenceRecord {
        collection_id: COLLECTION,
        title: SecretString::new(TITLE.into()),
        kind: MediaKind::Image,
        hash,
        object_key: Some(SecretString::new("obj-1".into())),
        file_id: None,
    };
    let plain = UploadStore::new(dir.path().join("a.jsonl")).expect("plain store");
    assert_eq!(
        plain.find_commit(&evidence),
        Ok(None),
        "no journal entry, no lookup: absent"
    );

    let lookup: ente_sync::CommitLookup =
        Arc::new(|evidence: &CommitEvidenceRecord| match evidence.object_key.as_deref() {
            Some("obj-1") => Ok(Some(4242)),
            _ => Ok(None),
        });
    let routed = UploadStore::with_lookup(dir.path().join("b.jsonl"), Some(lookup)).expect("lookup store");
    assert_eq!(routed.find_commit(&evidence), Ok(Some(4242)));

    let failing: ente_sync::CommitLookup = Arc::new(|_| Err(StoreError::Transient));
    let stuck = UploadStore::with_lookup(dir.path().join("c.jsonl"), Some(failing)).expect("failing store");
    assert_eq!(stuck.find_commit(&evidence), Err(StoreError::Transient));
}

/// A journal that cannot be opened due to denied access is unknown, not empty: the store
/// must refuse to construct (Corrupt) instead of caching no records and later
/// certifying absence it never verified.
#[cfg(unix)]
#[test]
fn unreadable_journal_parent_fails_closed_not_empty() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture_dir();
    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).expect("locked dir");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");
    let result = UploadStore::new(locked.join("journal.jsonl"));
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("restore perms");
    assert!(
        matches!(&result, Err(StoreError::Corrupt)),
        "denied journal open must fail closed as Corrupt"
    );
}
