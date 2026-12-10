#![forbid(unsafe_code)]
//! Dedupe/stall journey (MOCK server, labelled): replica-seeded duplicates,
//! within-run identical-file claiming, and the PUT stall bound, through the
//! production pump/transport against a local mock Ente API.
use ente_core::{
    b64,
    crypto::{Key, SecretString, secretbox},
};
use ente_store::{Collection, File as StoreFile, FileChange, Store};
use ente_sync::{
    HttpTransport, PumpConfig, UploadCommand, UploadFileInput, UploadPump, UploadReply, UploadSession, UploadStart,
};
use ente_upload::{Control, JobId, Outcome, Transport, TransportError, dedupe_hash, encrypt};
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

const COLLECTION: i64 = 7;

#[derive(Clone, Debug)]
// reason: body recorded for mock fidelity; this binary asserts on counts only.
#[allow(dead_code)]
struct Recorded {
    method: String,
    path: String,
    body: Vec<u8>,
}

#[derive(Default)]
struct MockState {
    requests: Mutex<Vec<Recorded>>,
    objects: AtomicU64,
    files: AtomicU64,
    expire_next_put: AtomicBool,
    fail_next_put: AtomicBool,
    always_fail_puts: AtomicBool,
    stall_puts: AtomicBool,
    gate: Mutex<bool>,
    gate_released: Condvar,
    diff_entries: Mutex<Vec<String>>,
}

impl MockState {
    fn wait_gate(&self) {
        let mut open = self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*open {
            open = self
                .gate_released
                .wait(open)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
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
        let thread_base = base.clone();
        std::thread::Builder::new()
            .name("upload-pump-mock".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let worker = worker.clone();
                    let thread_base = thread_base.clone();
                    // One thread per connection: a gated PUT must not stop the
                    // server accepting the next request.
                    let _ = std::thread::Builder::new().name("upload-pump-mock-conn".into()).spawn(move || {
                        let Some(request) = read_request(&mut stream) else {
                            return;
                        };
                        let (status, body) = serve(&worker, &thread_base, &request);
                        let response = format!(
                            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    });
                }
            })
            .unwrap_or_else(|_| panic!("spawn mock server thread"));
        Self { base, state }
    }

    fn requests(&self) -> Vec<Recorded> {
        self.state
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    fn puts(&self) -> Vec<Recorded> {
        self.requests().into_iter().filter(|r| r.method == "PUT").collect()
    }
    fn posts(&self, path: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == path)
            .collect()
    }
}

fn read_request(stream: &mut std::net::TcpStream) -> Option<Recorded> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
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
    Some(Recorded {
        method,
        path,
        body: buffer[header_end..(header_end + length).min(buffer.len())].to_vec(),
    })
}

fn serve(state: &MockState, base: &str, request: &Recorded) -> (u16, String) {
    state
        .requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
            state.wait_gate();
            if state.stall_puts.load(Ordering::SeqCst) {
                // Peer accepted the PUT then went silent: the client must give
                // up within its stall bound, not hang.
                std::thread::sleep(Duration::from_secs(30));
            }
            if state.expire_next_put.swap(false, Ordering::SeqCst) {
                (403, "{}".into())
            } else if state.always_fail_puts.load(Ordering::SeqCst) || state.fail_next_put.swap(false, Ordering::SeqCst)
            {
                (500, "{}".into())
            } else {
                (200, "{}".into())
            }
        }
        ("POST", "/files") => {
            let id = 9000 + state.files.fetch_add(1, Ordering::SeqCst) as i64 + 1;
            (200, format!("{{\"id\":{id}}}"))
        }
        ("POST", "/collections/add-files") => (200, "{}".into()),
        ("GET", "/collections/v2/diff") => {
            let entries = state
                .diff_entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (200, format!("{{\"diff\":[{}],\"hasMore\":false}}", entries.join(",")))
        }
        _ => (404, "{}".into()),
    }
}

struct Rig {
    pump: UploadPump,
    replies: Vec<UploadReply>,
}

impl Rig {
    fn new(mock: &MockServer, dir: &Path) -> Self {
        Self::with_replica(mock, dir, None)
    }

    fn with_replica(mock: &MockServer, dir: &Path, replica: Option<Arc<Mutex<Store>>>) -> Self {
        let key = Key::from_bytes([3; 32]);
        let pump = UploadPump::new(
            PumpConfig {
                user_id: 7,
                endpoint: mock.base.clone(),
                token: SecretString::new("mock-token".into()),
                journal_path: dir.join("journal.jsonl"),
                spool_dir: dir.join("spool"),
                replica,
                resolver: Arc::new(move |id| (id == COLLECTION).then_some(Key::from_bytes(*key.as_bytes()))),
                master_key: None,
            },
            Arc::new(|| {}),
        )
        .unwrap_or_else(|_| panic!("pump"));
        Self {
            pump,
            replies: Vec::new(),
        }
    }

    fn command(&mut self, command: UploadCommand) {
        self.pump.handle_command(command, &mut self.replies);
    }

    /// Pumps worker answers until `done` matches a collected reply.
    fn drive_until(&mut self, done: impl Fn(&UploadReply) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.pump.drain(&mut self.replies);
            if self.replies.iter().any(&done) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "journey stalled; replies: {:?}",
                self.replies
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn take(&mut self) -> Vec<UploadReply> {
        self.pump.drain(&mut self.replies);
        std::mem::take(&mut self.replies)
    }
}

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap_or_else(|_| panic!("write {name}"));
    path
}

fn start(session: u64, files: &[(u64, PathBuf)]) -> UploadCommand {
    UploadCommand::Start(UploadStart {
        session: UploadSession::new(session),
        collection_id: COLLECTION,
        files: files
            .iter()
            .map(|(job, path)| UploadFileInput {
                job: JobId::new(*job),
                path: path.clone(),
            })
            .collect(),
    })
}

/// Builds one encrypted replica envelope for `title`/`content` in COLLECTION,
/// plus its store row, so the pump's replica seeder can find it by decrypting.
fn seeded_replica(content: &[u8], title: &str) -> Arc<Mutex<Store>> {
    let collection_key = Key::from_bytes([3; 32]);
    let file_key = Key::from_bytes([9; 32]);
    let hash = dedupe_hash(&mut std::io::Cursor::new(content)).unwrap_or_else(|_| panic!("hash fixture"));
    let metadata = format!(
        "{{\"title\":\"{title}\",\"fileType\":0,\"creationTime\":1000000,\"hash\":\"{}\"}}",
        hash.as_str()
    );
    let mut cipher = Vec::new();
    let encrypted = encrypt(
        &mut std::io::Cursor::new(metadata.as_bytes()),
        &mut cipher,
        &file_key,
        |_| Control::Continue,
    )
    .unwrap_or_else(|_| panic!("encrypt metadata fixture"));
    let wrapped = secretbox::encrypt(file_key.as_bytes(), &collection_key);
    let envelope = serde_json::json!({
        "id": 555,
        "collectionID": COLLECTION,
        "ownerID": 7,
        "encryptedKey": b64::encode(&wrapped.encrypted_data),
        "keyDecryptionNonce": b64::encode(wrapped.nonce.as_bytes()),
        "file": {"objectKey": "obj-seeded", "decryptionHeader": b64::encode(&[7u8; 24]), "size": 10},
        "metadata": {
            "encryptedData": b64::encode(&cipher),
            "decryptionHeader": b64::encode(encrypted.header.as_bytes()),
        },
        "isDeleted": false,
        "updationTime": 5,
    })
    .to_string();
    let mut store = Store::memory().unwrap_or_else(|_| panic!("memory store"));
    store
        .apply_collections(
            &[(
                COLLECTION,
                Some(Collection {
                    id: COLLECTION,
                    name: "album".into(),
                    kind: "album".into(),
                    visibility: "visible".into(),
                    remote_json: "{}".into(),
                }),
            )],
            &[],
            1,
        )
        .unwrap_or_else(|_| panic!("apply collection"));
    store
        .apply_files(
            COLLECTION,
            &[FileChange {
                id: 555,
                file: Some(StoreFile {
                    id: 555,
                    owner_id: 0,
                    title: title.into(),
                    creation_time: 1,
                    kind: "image".into(),
                    width: None,
                    height: None,
                    visibility: "visible".into(),
                }),
                remote_json: envelope,
            }],
            &[],
            1,
        )
        .unwrap_or_else(|_| panic!("apply file"));
    Arc::new(Mutex::new(store))
}

#[test]
fn replica_seeded_duplicate_finishes_without_upload() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let content = b"already-synced-photo".to_vec();
    let photo = write_file(dir.path(), "dup.jpg", &content);
    let replica = seeded_replica(&content, "dup.jpg");
    let mut rig = Rig::with_replica(&mock, dir.path(), Some(replica));
    rig.command(start(1, &[(31, photo)]));
    rig.drive_until(|r| matches!(r, UploadReply::Finished { .. } | UploadReply::Failed { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Finished {
                outcome: Outcome::AlreadyPresent(555),
                ..
            }
        )),
        "replica-seeded duplicate links without uploading: {replies:?}"
    );
    assert_eq!(mock.puts().len(), 0, "seeded duplicate uploads no bytes");
    assert_eq!(mock.posts("/files").len(), 0, "seeded duplicate creates nothing");
    let mut shut = Vec::new();
    rig.pump.shutdown(&mut shut);
}

#[test]
fn identical_files_in_one_run_upload_once() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let one = dir.path().join("one");
    let two = dir.path().join("two");
    std::fs::create_dir(&one).unwrap_or_else(|_| panic!("mkdir one"));
    std::fs::create_dir(&two).unwrap_or_else(|_| panic!("mkdir two"));
    let content = b"same-photo-twice".to_vec();
    let f1 = write_file(&one, "photo.jpg", &content);
    let f2 = write_file(&two, "photo.jpg", &content);
    // A replica is present (with an unrelated seeded file): the seeder runs on
    // the first dedupe miss, and the waiter's re-polls stay memory-only.
    let replica = seeded_replica(b"unrelated-photo", "other.jpg");
    let mut rig = Rig::with_replica(&mock, dir.path(), Some(replica));
    rig.command(start(1, &[(41, f1), (42, f2)]));
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        rig.pump.drain(&mut rig.replies);
        let finished = rig
            .replies
            .iter()
            .filter(|r| matches!(r, UploadReply::Finished { .. }))
            .count();
        if finished >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "identical jobs never finished: {:?}",
            rig.replies
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let replies = rig.take();
    let mut uploaded_id = None;
    let mut present_ids = Vec::new();
    for reply in &replies {
        match reply {
            UploadReply::Finished {
                outcome: Outcome::Uploaded(id),
                ..
            } => uploaded_id = Some(*id),
            UploadReply::Finished {
                outcome: Outcome::AlreadyPresent(id),
                ..
            } => present_ids.push(*id),
            _ => {}
        }
    }
    assert!(uploaded_id.is_some(), "one job uploads: {replies:?}");
    assert_eq!(
        present_ids,
        vec![uploaded_id.unwrap()],
        "the other dedupes to the same file: {replies:?}"
    );
    assert_eq!(
        mock.posts("/files").len(),
        1,
        "exactly one create for two identical files"
    );
    let mut shut = Vec::new();
    rig.pump.shutdown(&mut shut);
}

#[test]
fn stalled_put_fails_within_the_stall_bound() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    mock.state.stall_puts.store(true, Ordering::SeqCst);
    let transport = HttpTransport::with_put_stall(
        &mock.base,
        SecretString::new("mock-token".into()),
        Duration::from_secs(5),
        Duration::from_millis(250),
        u64::MAX,
    )
    .expect("transport");
    let url = format!("{}/put/obj-stall", mock.base);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("stall-put".into())
        .spawn(move || {
            let body = b"ciphertext-bytes";
            let result = transport.put(&url, body.len() as u64, &mut std::io::Cursor::new(body));
            let _ = tx.send(result);
        })
        .unwrap_or_else(|_| panic!("spawn stall put"));
    let result = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("stalled PUT must fail within its bound, not hang");
    assert_eq!(
        result,
        Err(TransportError::Transient),
        "stall surfaces as retryable transient"
    );
}

#[test]
fn same_title_different_bytes_uploads_despite_seeded_replica() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    // Replica holds dup.jpg with OTHER bytes (different dedupe hash): the
    // seeded identity must not claim this upload.
    let replica = seeded_replica(b"original-bytes", "dup.jpg");
    let photo = write_file(dir.path(), "dup.jpg", b"different-bytes!");
    let mut rig = Rig::with_replica(&mock, dir.path(), Some(replica));
    rig.command(start(1, &[(61, photo)]));
    rig.drive_until(|r| matches!(r, UploadReply::Finished { .. } | UploadReply::Failed { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Finished {
                outcome: Outcome::Uploaded(_),
                ..
            }
        )),
        "different bytes upload despite the seeded same-title file: {replies:?}"
    );
    assert_eq!(mock.posts("/files").len(), 1, "exactly one create");
    let mut shut = Vec::new();
    rig.pump.shutdown(&mut shut);
}

#[test]
fn dismissed_winner_releases_the_loser_to_upload() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let one = dir.path().join("one");
    let two = dir.path().join("two");
    std::fs::create_dir(&one).unwrap_or_else(|_| panic!("mkdir one"));
    std::fs::create_dir(&two).unwrap_or_else(|_| panic!("mkdir two"));
    let content = b"winner-and-loser".to_vec();
    let f1 = write_file(&one, "photo.jpg", &content);
    let f2 = write_file(&two, "photo.jpg", &content);
    let mut rig = Rig::new(&mock, dir.path());
    // Winner fails every PUT and stays retained-failed, holding the claim.
    mock.state.always_fail_puts.store(true, Ordering::SeqCst);
    rig.command(start(1, &[(51, f1)]));
    rig.drive_until(|r| matches!(r, UploadReply::Failed { .. }));
    let _ = rig.take();
    // Loser (separate session, identical identity) must wait, not upload yet.
    rig.command(start(2, &[(52, f2)]));
    std::thread::sleep(Duration::from_millis(300));
    rig.pump.drain(&mut rig.replies);
    assert!(
        !rig.replies
            .iter()
            .any(|r| matches!(r, UploadReply::Finished { job, .. } if *job == JobId::new(52))),
        "loser waits behind the retained winner claim: {:?}",
        rig.replies
    );
    let _ = rig.take();
    // Dismissing the winner's session discards it and releases the claim;
    // with PUTs healthy again the loser uploads (never silently skipped).
    mock.state.always_fail_puts.store(false, Ordering::SeqCst);
    rig.command(UploadCommand::Dismiss {
        session: UploadSession::new(1),
    });
    rig.drive_until(|r| matches!(r, UploadReply::Finished { job, .. } if *job == JobId::new(52)));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Finished {
                job,
                outcome: Outcome::Uploaded(_),
                ..
            } if *job == JobId::new(52)
        )),
        "loser uploads after the winner is dismissed: {replies:?}"
    );
    assert_eq!(mock.posts("/files").len(), 1, "exactly one create across both sessions");
    rig.command(UploadCommand::Dismiss {
        session: UploadSession::new(2),
    });
    let mut shut = Vec::new();
    rig.pump.shutdown(&mut shut);
}

#[test]
fn stall_bound_scales_with_length() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    mock.state.stall_puts.store(true, Ordering::SeqCst);
    // Floor 16 KiB/s, zero base: 16 KiB stalls ~1 s, 48 KiB ~3 s. A bound that
    // ignored length (fixed total) would fail the second window; a missing
    // bound would hang both past the receive deadlines.
    let transport = Arc::new(
        HttpTransport::with_put_stall(
            &mock.base,
            SecretString::new("mock-token".into()),
            Duration::from_secs(5),
            Duration::ZERO,
            16 * 1024,
        )
        .expect("transport"),
    );
    for (bytes, lo_ms, hi_ms) in [(16 * 1024usize, 800u128, 5_000u128), (48 * 1024, 2_800, 8_000)] {
        let url = format!("{}/put/obj-stall", mock.base);
        let (tx, rx) = std::sync::mpsc::channel();
        let body = vec![7u8; bytes];
        let transport = transport.clone();
        std::thread::Builder::new()
            .name("stall-put".into())
            .spawn(move || {
                let result = transport.put(&url, body.len() as u64, &mut std::io::Cursor::new(body));
                let _ = tx.send(result);
            })
            .unwrap_or_else(|_| panic!("spawn stall put"));
        let started = Instant::now();
        let result = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("stalled PUT must fail within its bound");
        let elapsed = started.elapsed().as_millis();
        assert_eq!(result, Err(TransportError::Transient));
        assert!(
            (lo_ms..hi_ms).contains(&elapsed),
            "{bytes}B stall bound should scale to its window, took {elapsed}ms"
        );
    }
}
