#![forbid(unsafe_code)]
//! Pump journey (MOCK server, labelled): the production `UploadPump` (runner on
//! the dedicated upload pool, HTTP transport, file source, disk spool, journal
//! store) drives `UploadCommand`s against a local mock Ente API. Covers start,
//! progress, done, a same-collection duplicate, the expired-signed-URL refresh
//! (403 → fresh URL → spooled-ciphertext replay), a transient failure + retry,
//! and `Dismiss` eviction of a retained failed job. No real account; the token
//! is a fixture string the mock never validates beyond presence.
use ente_core::b64;
use ente_core::crypto::{Key, Nonce, SecretString, secretbox};
use ente_sync::{
    CreateAttempt, DuplicateEntry, HttpTransport, PumpConfig, UploadCommand, UploadFileInput, UploadPump, UploadReply,
    UploadSession, UploadStart,
};
use ente_upload::{Failure, JobId, MediaKind, Outcome, Stage, content_md5_base64, dedupe_hash};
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
struct Recorded {
    method: String,
    path: String,
    body: Vec<u8>,
    content_md5: Option<String>,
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
    fn release_gate(&self) {
        *self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.gate_released.notify_all();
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
    fn puts_to(&self, object: &str) -> Vec<Recorded> {
        self.puts()
            .into_iter()
            .filter(|r| r.path == format!("/put/{object}"))
            .collect()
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
    let content_md5 = head
        .lines()
        .find_map(|line| line.strip_prefix("content-md5:"))
        .map(|value| value.trim().to_owned());
    Some(Recorded {
        method,
        path,
        body: buffer[header_end..(header_end + length).min(buffer.len())].to_vec(),
        content_md5,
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
        ("POST", "/collections") => (200, "{\"collection\":{\"id\":99}}".into()),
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
        Self::with_master_key(mock, dir, None)
    }

    fn with_master_key(mock: &MockServer, dir: &Path, master_key: Option<Key>) -> Self {
        let key = Key::from_bytes([3; 32]);
        let pump = UploadPump::new(
            PumpConfig {
                user_id: 7,
                endpoint: mock.base.clone(),
                token: SecretString::new("mock-token".into()),
                journal_path: dir.join("journal.jsonl"),
                spool_dir: dir.join("spool"),
                replica: None,
                resolver: Arc::new(move |id| (id == COLLECTION).then_some(Key::from_bytes(*key.as_bytes()))),
                master_key,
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

fn progress_count(replies: &[UploadReply]) -> usize {
    replies
        .iter()
        .filter(|r| matches!(r, UploadReply::Progress { .. }))
        .count()
}

#[test]
fn pump_journey_progress_duplicate_expired_retry_and_dismiss() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let a_bytes = b"alpha-photo-bytes-0123456789".to_vec();
    let b_bytes = b"duplicate-photo-bytes".to_vec();
    let c_bytes = b"gamma-photo-bytes-expire".to_vec();
    let d_bytes = b"delta-photo-bytes-retry".to_vec();
    let e_bytes = b"epsilon-photo-bytes-stuck".to_vec();
    let a = write_file(dir.path(), "a.jpg", &a_bytes);
    let b = write_file(dir.path(), "b.jpg", &b_bytes);
    let c = write_file(dir.path(), "c.jpg", &c_bytes);
    let d = write_file(dir.path(), "d.jpg", &d_bytes);
    let e = write_file(dir.path(), "e.jpg", &e_bytes);

    let mut rig = Rig::new(&mock, dir.path());
    // Same-collection duplicate: title + kind + dedupe hash already present.
    let dup_hash = dedupe_hash(&mut std::io::Cursor::new(b_bytes.clone())).expect("hash fixture");
    rig.pump.store().register_duplicate(DuplicateEntry {
        title: "b.jpg".into(),
        kind: MediaKind::Image,
        hash: dup_hash.as_str().to_owned(),
        file_id: 555,
        collection_id: COLLECTION,
        key: None,
    });

    // Phase 1: start → progress → done.
    rig.command(start(1, &[(1, a.clone())]));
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
        "phase 1 finished: {replies:?}"
    );
    assert!(progress_count(&replies) >= 1, "phase 1 progress: {replies:?}");
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Progress {
                stage: Stage::Encrypt | Stage::Put,
                ..
            }
        )),
        "phase 1 byte progress: {replies:?}"
    );
    let creates_after_1 = mock.posts("/files").len();
    assert_eq!(creates_after_1, 1);

    // Phase 2: duplicate links nothing, uploads nothing, finishes AlreadyPresent.
    let puts_before = mock.puts().len();
    rig.command(start(2, &[(2, b.clone())]));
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
        "phase 2 duplicate: {replies:?}"
    );
    assert_eq!(mock.puts().len(), puts_before, "duplicate uploads no bytes");
    assert_eq!(mock.posts("/files").len(), creates_after_1, "duplicate creates nothing");

    // Phase 3: expired signed URL (403) → Failed{Expired} → Retry refreshes the
    // URL and replays the identical spool ciphertext (no re-encryption).
    mock.state.expire_next_put.store(true, Ordering::SeqCst);
    let objects_before = mock.state.objects.load(Ordering::SeqCst);
    rig.command(start(3, &[(3, c.clone())]));
    rig.drive_until(|r| matches!(r, UploadReply::Failed { .. } | UploadReply::Finished { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Failed {
                reason: Failure::Expired,
                ..
            }
        )),
        "phase 3 expiry surfaces: {replies:?}"
    );
    let first_object = format!("obj-{}", objects_before + 1);
    let first_puts = mock.puts_to(&first_object);
    assert_eq!(first_puts.len(), 1, "one expired PUT attempt");
    rig.command(UploadCommand::Retry {
        session: UploadSession::new(3),
        job: Some(JobId::new(3)),
    });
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
        "phase 3 finishes after refresh: {replies:?}"
    );
    assert!(
        mock.state.objects.load(Ordering::SeqCst) > objects_before + 2,
        "fresh URLs fetched on retry (file+thumb again)"
    );
    let creates = mock.posts("/files");
    let last_create: serde_json::Value =
        serde_json::from_slice(&creates.last().expect("create").body).expect("create json");
    let replayed_object = last_create["file"]["objectKey"]
        .as_str()
        .expect("object key")
        .to_owned();
    assert_ne!(
        replayed_object, first_object,
        "create uses the refreshed object, not the expired one"
    );
    let replayed = mock.puts_to(&replayed_object);
    assert_eq!(replayed.len(), 1, "one replayed PUT");
    assert_eq!(
        replayed[0].body, first_puts[0].body,
        "replayed PUT carries the identical spool ciphertext (no re-encryption)"
    );

    // Phase 4: transient PUT failure → Failed{Transient} → Retry → done.
    mock.state.fail_next_put.store(true, Ordering::SeqCst);
    rig.command(start(4, &[(4, d.clone())]));
    rig.drive_until(|r| matches!(r, UploadReply::Failed { .. } | UploadReply::Finished { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Failed {
                reason: Failure::Transient,
                ..
            }
        )),
        "phase 4 transient failure: {replies:?}"
    );
    rig.command(UploadCommand::Retry {
        session: UploadSession::new(4),
        job: None,
    });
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
        "phase 4 finishes on retry: {replies:?}"
    );

    // Phase 5: a retained failed job is evicted by Dismiss; its JobId is then
    // reusable by a later session instead of refused as a duplicate.
    mock.state.always_fail_puts.store(true, Ordering::SeqCst);
    rig.command(start(5, &[(5, e.clone())]));
    rig.drive_until(|r| matches!(r, UploadReply::Failed { .. } | UploadReply::Finished { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(r, UploadReply::Failed { .. })),
        "phase 5 job retained failed: {replies:?}"
    );
    rig.command(UploadCommand::Dismiss {
        session: UploadSession::new(5),
    });
    // Let the eviction settle (cancel → terminal), then reuse the job id.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !rig.pump.quiescent() {
        rig.pump.drain(&mut rig.replies);
        assert!(Instant::now() < deadline, "eviction never quiesced");
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = rig.take();
    mock.state.always_fail_puts.store(false, Ordering::SeqCst);
    rig.command(start(6, &[(5, e.clone())]));
    rig.drive_until(|r| {
        matches!(
            r,
            UploadReply::Finished { .. } | UploadReply::Failed { .. } | UploadReply::Refused { .. }
        )
    });
    let replies = rig.take();
    assert!(
        replies.iter().any(|r| matches!(
            r,
            UploadReply::Finished {
                outcome: Outcome::Uploaded(_),
                ..
            }
        )),
        "phase 5 job id reusable after Dismiss eviction: {replies:?}"
    );
    rig.command(UploadCommand::Dismiss {
        session: UploadSession::new(6),
    });
    let mut out = Vec::new();
    rig.pump.shutdown(&mut out);
}

#[test]
fn committed_file_reads_the_server_diff() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let transport = HttpTransport::new(&mock.base, SecretString::new("mock-token".into())).expect("transport");
    let evidence = |object_key: Option<&str>, file_id: Option<i64>| ente_upload::CommitEvidenceRecord {
        collection_id: COLLECTION,
        title: SecretString::new("x.jpg".into()),
        kind: MediaKind::Image,
        hash: dedupe_hash(&mut std::io::Cursor::new(b"x")).expect("hash"),
        object_key: object_key.map(|key| SecretString::new(key.to_owned())),
        file_id,
    };
    assert_eq!(
        transport.committed_file(&evidence(Some("obj-9"), None)),
        Ok(None),
        "empty diff certifies absence"
    );
    mock.state.diff_entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(
        "{\"id\":777,\"collectionID\":7,\"file\":{\"objectKey\":\"obj-9\",\"decryptionHeader\":\"h\",\"size\":3},\"metadata\":{\"encryptedData\":\"e\",\"decryptionHeader\":\"h\"},\"isDeleted\":false,\"updationTime\":5}"
            .into(),
    );
    assert_eq!(
        transport.committed_file(&evidence(Some("obj-9"), None)),
        Ok(Some(777)),
        "diff entry matches by object key"
    );
    assert_eq!(
        transport.committed_file(&evidence(None, Some(777))),
        Ok(Some(777)),
        "diff entry matches by file id (link evidence)"
    );
    assert_eq!(
        transport.committed_file(&evidence(None, Some(778))),
        Ok(None),
        "other file id absent from the same diff"
    );
}

#[test]
fn upload_workers_do_not_block_caller_threads_under_put_saturation() {
    let mock = MockServer::start();
    // Gate closed: PUT handlers wait until released below.
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let f1 = write_file(dir.path(), "g1.jpg", b"gated-one-bytes");
    let f2 = write_file(dir.path(), "g2.jpg", b"gated-two-bytes");
    let mut rig = Rig::new(&mock, dir.path());
    rig.command(start(1, &[(11, f1), (12, f2)]));
    // Wait until both upload workers are inside gated PUTs.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        // The engine loop drains worker answers; the test must too or the
        // runner never dispatches past the first stage.
        rig.pump.drain(&mut rig.replies);
        if mock.puts().len() >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "PUTs never gated; requests: {:?}",
            mock.requests()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    // Caller-side blocking work (the engine pool's proxy) completes promptly
    // while both upload workers are saturated.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("caller-probe".into())
        .spawn(move || {
            let _ = tx.send(());
        })
        .unwrap_or_else(|_| panic!("spawn caller probe"));
    rx.recv_timeout(Duration::from_secs(2))
        .expect("caller thread not blocked by saturated upload workers");
    mock.state.release_gate();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        rig.pump.drain(&mut rig.replies);
        let done = rig
            .replies
            .iter()
            .filter(|r| matches!(r, UploadReply::Finished { .. }))
            .count();
        if done >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "gated uploads never finished: {:?}",
            rig.replies
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let replies = rig.take();
    let finished: Vec<&UploadReply> = replies
        .iter()
        .filter(|r| matches!(r, UploadReply::Finished { .. }))
        .collect();
    assert_eq!(
        finished.len(),
        2,
        "both gated uploads finish after release: {replies:?}"
    );
    let mut shut = Vec::new();
    rig.pump.shutdown(&mut shut);
}

#[test]
fn unknown_sessions_and_oversized_starts_are_refused() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let mut rig = Rig::new(&mock, dir.path());
    rig.command(UploadCommand::Cancel {
        session: UploadSession::new(99),
    });
    rig.command(UploadCommand::Retry {
        session: UploadSession::new(99),
        job: None,
    });
    rig.command(UploadCommand::Dismiss {
        session: UploadSession::new(99),
    });
    let many: Vec<(u64, PathBuf)> = (0..65).map(|i| (i + 1, dir.path().join(format!("f{i}.jpg")))).collect();
    rig.command(start(50, &many));
    let replies = rig.take();
    let refused: Vec<&UploadReply> = replies
        .iter()
        .filter(|r| matches!(r, UploadReply::Refused { .. }))
        .collect();
    assert_eq!(
        refused.len(),
        4,
        "three unknown-session + one oversized refusal: {replies:?}"
    );
    assert!(replies.iter().any(|r| matches!(
        r,
        UploadReply::Refused {
            reason: ente_sync::UploadRefusal::TooManyFiles { count: 65 },
            ..
        }
    )));
    let mut shut = Vec::new();
    rig.pump.shutdown(&mut shut);
}

/// Regression: the runner constructs the pump lazily inside its async loop
/// (`runner_upload.rs`), where building the reqwest blocking client used to
/// panic (blocking-pool handle dropped in async context). Constructing and
/// driving the pump inside a current-thread runtime — the runner's own
/// context — must build, upload, and drop without panicking. Off-runtime
/// construction (every other journey here) cannot see this.
#[test]
fn pump_constructs_and_runs_inside_the_async_loop() {
    let mock = MockServer::start();
    mock.state.release_gate();
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let file = write_file(dir.path(), "a.jpg", b"alpha-photo-bytes-0123456789");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|_| panic!("runtime"));
    let replies = runtime.block_on(async move {
        let mut rig = Rig::new(&mock, dir.path());
        rig.command(start(1, &[(1, file)]));
        rig.drive_until(|reply| matches!(reply, UploadReply::Finished { .. }));
        rig.take()
    });
    assert!(
        replies.iter().any(|reply| matches!(
            reply,
            UploadReply::Finished { job, outcome: Outcome::Uploaded(_), .. } if *job == JobId::new(1)
        )),
        "uploaded reply expected, got {replies:?}"
    );
}

/// Picker new-album creation (MOCK): `CreateCollection` POSTs /collections
/// with the key secretboxed under the master key and the name under the new
/// collection key; the following upload to the created id resolves its key
/// from the pump's created-key cache (the resolver knows only collection 7).
/// Without the create slice the first reply is `CollectionCreateFailed`.
#[test]
fn pump_create_collection_then_upload_to_created() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let z = write_file(dir.path(), "z.jpg", b"zeta-photo-bytes-created-album");
    let master = Key::from_bytes([9; 32]);
    let mut rig = Rig::with_master_key(&mock, dir.path(), Some(Key::from_bytes(*master.as_bytes())));

    rig.command(UploadCommand::CreateCollection {
        attempt: CreateAttempt::new(5),
        name: "rune-upload-test".into(),
    });
    rig.drive_until(|reply| {
        matches!(
            reply,
            UploadReply::CollectionCreated { .. } | UploadReply::CollectionCreateFailed { .. }
        )
    });
    let replies = rig.take();
    assert!(
        replies.iter().any(|reply| matches!(
            reply,
            UploadReply::CollectionCreated { attempt, collection_id } if *attempt == CreateAttempt::new(5) && *collection_id == 99
        )),
        "collection created expected, got {replies:?}"
    );

    let posts = mock.posts("/collections");
    assert_eq!(posts.len(), 1, "one create-collection POST");
    let body: serde_json::Value = serde_json::from_slice(&posts[0].body).unwrap_or_else(|_| panic!("create body json"));
    assert_eq!(body["type"], "album");
    let opened_key = secretbox::decrypt(
        &b64::decode(body["encryptedKey"].as_str().expect("encryptedKey")).expect("key b64"),
        &Nonce::try_from_slice(
            &b64::decode(body["keyDecryptionNonce"].as_str().expect("key nonce")).expect("nonce b64"),
        )
        .expect("key nonce len"),
        &master,
    )
    .expect("collection key opens under the master key");
    let collection_key = Key::try_from_slice(&opened_key).expect("collection key len");
    let opened_name = secretbox::decrypt(
        &b64::decode(body["encryptedName"].as_str().expect("encryptedName")).expect("name b64"),
        &Nonce::try_from_slice(
            &b64::decode(body["nameDecryptionNonce"].as_str().expect("name nonce")).expect("nonce b64"),
        )
        .expect("name nonce len"),
        &collection_key,
    )
    .expect("album name opens under the collection key");
    assert_eq!(opened_name, b"rune-upload-test");

    rig.command(UploadCommand::Start(UploadStart {
        session: UploadSession::new(9),
        collection_id: 99,
        files: vec![UploadFileInput {
            job: JobId::new(50),
            path: z,
        }],
    }));
    rig.drive_until(|reply| matches!(reply, UploadReply::Finished { .. } | UploadReply::Failed { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|reply| matches!(
            reply,
            UploadReply::Finished {
                outcome: Outcome::Uploaded(_),
                ..
            }
        )),
        "upload into the created collection finished, got {replies:?}"
    );
    let creates = mock.posts("/files");
    let last_create: serde_json::Value =
        serde_json::from_slice(&creates.last().expect("file create").body).expect("create json");
    assert_eq!(last_create["collectionID"], 99, "file created in the new collection");

    // Wire pin: every PUT carries Content-MD5 of its exact body bytes.
    let puts = mock.puts();
    assert_eq!(puts.len(), 2, "file and thumbnail PUTs");
    for put in &puts {
        // The mock lowercases the whole head (values included), so compare
        // case-insensitively: presence + digest bytes are what is pinned.
        let expected = content_md5_base64(&put.body);
        assert!(
            put.content_md5
                .as_deref()
                .is_some_and(|header| header.eq_ignore_ascii_case(&expected)),
            "PUT {} Content-MD5 header matches its body",
            put.path
        );
    }
}

/// Review Major pin (MOCK): a job the runner refused at admission
/// (64 retained jobs) retries into a picker-created collection through the
/// pump's restarted-file path, which must resolve the created key from the
/// cache — the replica resolver cannot know the new collection yet.
#[test]
fn refused_job_retries_into_created_collection() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let master = Key::from_bytes([9; 32]);
    let mut rig = Rig::with_master_key(&mock, dir.path(), Some(Key::from_bytes(*master.as_bytes())));

    rig.command(UploadCommand::CreateCollection {
        attempt: CreateAttempt::new(7),
        name: "rune-upload-test".into(),
    });
    rig.drive_until(|reply| matches!(reply, UploadReply::CollectionCreated { .. }));
    let _ = rig.take();

    // Fill the runner's 64 retained slots with failed jobs (never dismissed).
    mock.state.always_fail_puts.store(true, Ordering::SeqCst);
    let fill: Vec<(u64, PathBuf)> = (0..64u64)
        .map(|i| {
            let bytes = format!("fill-{i}-bytes").into_bytes();
            (1000 + i, write_file(dir.path(), &format!("f{i}.jpg"), &bytes))
        })
        .collect();
    rig.command(start(20, &fill));
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        rig.pump.drain(&mut rig.replies);
        let failed = rig
            .replies
            .iter()
            .filter(|r| matches!(r, UploadReply::Failed { .. }))
            .count();
        if failed >= 64 {
            break;
        }
        assert!(Instant::now() < deadline, "fill jobs stalled at {failed} failed");
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = rig.take();
    mock.state.always_fail_puts.store(false, Ordering::SeqCst);

    // A new job into the created collection is refused at admission...
    let z = write_file(dir.path(), "retry.jpg", b"retry-into-created-bytes");
    rig.command(UploadCommand::Start(UploadStart {
        session: UploadSession::new(21),
        collection_id: 99,
        files: vec![UploadFileInput {
            job: JobId::new(2000),
            path: z,
        }],
    }));
    rig.drive_until(|reply| {
        matches!(
            reply,
            UploadReply::Refused { job: Some(job), .. } if *job == JobId::new(2000)
        )
    });
    let _ = rig.take();

    // ...then, once the retained session is dismissed, Retry restarts it
    // through the created-key cache and uploads.
    rig.command(UploadCommand::Dismiss {
        session: UploadSession::new(20),
    });
    let _ = rig.take();
    rig.command(UploadCommand::Retry {
        session: UploadSession::new(21),
        job: Some(JobId::new(2000)),
    });
    rig.drive_until(|reply| {
        matches!(
            reply,
            UploadReply::Finished { .. } | UploadReply::Failed { .. } | UploadReply::Refused { .. }
        )
    });
    let replies = rig.take();
    assert!(
        replies.iter().any(|reply| matches!(
            reply,
            UploadReply::Finished {
                outcome: Outcome::Uploaded(_),
                ..
            }
        )),
        "retried job uploads into the created collection, got {replies:?}"
    );
    let creates = mock.posts("/files");
    let last_create: serde_json::Value =
        serde_json::from_slice(&creates.last().expect("file create").body).expect("create json");
    assert_eq!(last_create["collectionID"], 99);
}
