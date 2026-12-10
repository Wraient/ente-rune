//! Shared mock-server harness for the upload pump journeys (loopback mock
//! only, no real account): one thread per connection, recorded requests,
//! gateable PUTs, and the `Rig` that drives a production `UploadPump`.
use ente_core::crypto::{Key, SecretString};
use ente_sync::{PumpConfig, UploadCommand, UploadFileInput, UploadPump, UploadReply, UploadSession, UploadStart};
use ente_upload::JobId;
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

pub const COLLECTION: i64 = 7;

#[derive(Clone, Debug)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
    pub content_md5: Option<String>,
}

#[derive(Default)]
pub struct MockState {
    pub requests: Mutex<Vec<Recorded>>,
    pub objects: AtomicU64,
    pub files: AtomicU64,
    pub expire_next_put: AtomicBool,
    pub fail_next_put: AtomicBool,
    pub always_fail_puts: AtomicBool,
    pub stall_puts: AtomicBool,
    pub gate: Mutex<bool>,
    pub gate_released: Condvar,
    pub diff_entries: Mutex<Vec<String>>,
}

impl MockState {
    pub fn wait_gate(&self) {
        let mut open = self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*open {
            open = self
                .gate_released
                .wait(open)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
    pub fn release_gate(&self) {
        *self.gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.gate_released.notify_all();
    }
}

pub struct MockServer {
    pub base: String,
    pub state: Arc<MockState>,
}

impl MockServer {
    pub fn start() -> Self {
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

    pub fn requests(&self) -> Vec<Recorded> {
        self.state
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    pub fn puts(&self) -> Vec<Recorded> {
        self.requests().into_iter().filter(|r| r.method == "PUT").collect()
    }
    pub fn puts_to(&self, object: &str) -> Vec<Recorded> {
        self.puts()
            .into_iter()
            .filter(|r| r.path == format!("/put/{object}"))
            .collect()
    }
    pub fn posts(&self, path: &str) -> Vec<Recorded> {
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
    let header_text = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let head = header_text.to_lowercase();
    let first = header_text.lines().next()?.to_owned();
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
    // Header names are case-insensitive; the value is recorded verbatim so a
    // digest pin exercises its exact base64 (case included).
    let content_md5 = header_text.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-md5")
            .then(|| value.trim().to_owned())
    });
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

pub struct Rig {
    pub pump: UploadPump,
    pub replies: Vec<UploadReply>,
}

impl Rig {
    pub fn new(mock: &MockServer, dir: &Path) -> Self {
        Self::with_master_key(mock, dir, None)
    }

    pub fn with_master_key(mock: &MockServer, dir: &Path, master_key: Option<Key>) -> Self {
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

    pub fn command(&mut self, command: UploadCommand) {
        self.pump.handle_command(command, &mut self.replies);
    }

    /// Pumps worker answers until `done` matches a collected reply.
    pub fn drive_until(&mut self, done: impl Fn(&UploadReply) -> bool) {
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

    pub fn take(&mut self) -> Vec<UploadReply> {
        self.pump.drain(&mut self.replies);
        std::mem::take(&mut self.replies)
    }
}

pub fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap_or_else(|_| panic!("write {name}"));
    path
}

pub fn start(session: u64, files: &[(u64, PathBuf)]) -> UploadCommand {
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

pub fn progress_count(replies: &[UploadReply]) -> usize {
    replies
        .iter()
        .filter(|r| matches!(r, UploadReply::Progress { .. }))
        .count()
}
