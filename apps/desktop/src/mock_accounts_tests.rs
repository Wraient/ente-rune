//! In-process loopback mock of the accounts API for wiring tests.
//!
//! Never connects to the Ente service. The login path is the email-OTT one: no SRP
//! attributes (404), OTT send, code verify returning fixture key attributes encrypted with
//! the test password, and a non-retryable SRP-setup rejection (the vendored flow logs it and
//! continues). Sync routes answer 404; these tests assert the auth flow, not sync.

use ente_accounts::auth::{KeyDerivationStrength, generate_keys_with_strength};
use ente_core::b64;
use std::io::{BufRead, Read, Write};
use std::sync::{Arc, Mutex};

/// The fixture is for a handful of login requests; a regression that loops requests must
/// fail loudly instead of retaining an unbounded history.
const MAX_REQUESTS: usize = 256;
const MAX_REQUEST_BYTES: usize = 64 * 1024;

pub struct MockAccounts {
    pub address: std::net::SocketAddr,
    pub requests: Arc<Mutex<Vec<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MockAccounts {
    pub fn start(password: &str) -> std::io::Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let keys =
            generate_keys_with_strength(password, KeyDerivationStrength::Interactive).map_err(std::io::Error::other)?;
        let key_attributes = serde_json::to_value(&keys.key_attributes).map_err(std::io::Error::other)?;
        let body = serde_json::json!({
            "id": 77,
            "keyAttributes": key_attributes,
            "token": b64::encode_url_safe(&[9u8; 32]),
        })
        .to_string();
        let thread = std::thread::Builder::new().name("mock-accounts".into()).spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                let mut reader = std::io::BufReader::new(match stream.try_clone() {
                    Ok(clone) => clone,
                    Err(_) => return,
                });
                let mut request = String::new();
                if read_line_capped(&mut reader, &mut request).is_err() {
                    record_overflow(&seen, "request-line");
                    continue;
                }
                if request.starts_with("STOP ") {
                    return;
                }
                let mut length = 0;
                let mut header_bytes = 0;
                loop {
                    let mut header = String::new();
                    if !read_line_capped(&mut reader, &mut header).unwrap_or(false) {
                        break;
                    }
                    header_bytes += header.len();
                    if header_bytes + request.len() > MAX_REQUEST_BYTES {
                        record_overflow(&seen, "request-byte");
                        let _ = stream.write_all(b"HTTP/1.1 413 Payload Too Large\r\nConnection: close\r\n\r\n");
                        break;
                    }
                    if header == "\r\n" {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                if header_bytes + request.len() > MAX_REQUEST_BYTES || length > MAX_REQUEST_BYTES {
                    record_overflow(&seen, "request-byte");
                    continue;
                }
                let mut payload = vec![0; length];
                let _ = reader.read_exact(&mut payload);
                let payload = String::from_utf8_lossy(&payload);
                record_request(&seen, &request);
                let (status, response) = route(&request, &payload, &body);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                );
            }
        })?;
        Ok(Self {
            address,
            requests,
            thread: Some(thread),
        })
    }

    pub fn endpoint(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn finish(&mut self) -> std::io::Result<()> {
        if let Some(thread) = self.thread.take() {
            if let Ok(mut stop) = std::net::TcpStream::connect(self.address) {
                let _ = stop.write_all(b"STOP / HTTP/1.1\r\n\r\n");
            }
            thread
                .join()
                .map_err(|_| std::io::Error::other("mock accounts thread panicked"))?;
            if self
                .requests
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|request| request.starts_with("OVERFLOW"))
            {
                return Err(std::io::Error::other("mock request history overflowed"));
            }
        }
        Ok(())
    }
}

/// Read one line without ever allocating past the fixture's request budget.
fn read_line_capped(reader: &mut std::io::BufReader<std::net::TcpStream>, out: &mut String) -> std::io::Result<bool> {
    let mut buf = Vec::new();
    let read = (&mut *reader)
        .take((MAX_REQUEST_BYTES + 1) as u64)
        .read_until(b'\n', &mut buf)?;
    if read == 0 {
        return Ok(false);
    }
    if buf.len() > MAX_REQUEST_BYTES || !buf.ends_with(b"\n") {
        return Err(std::io::Error::other("request line exceeds the fixture budget"));
    }
    out.push_str(&String::from_utf8_lossy(&buf));
    Ok(true)
}

/// Bound the retained history; a regression fails the order assertions through the marker.
fn record_request(seen: &Mutex<Vec<String>>, request: &str) {
    let mut seen = seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if seen.len() < MAX_REQUESTS {
        seen.push(request.to_string());
    } else if seen.len() == MAX_REQUESTS {
        seen.push(format!("OVERFLOW requests > {MAX_REQUESTS}"));
    }
}

fn record_overflow(seen: &Mutex<Vec<String>>, what: &str) {
    let mut seen = seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if seen.len() <= MAX_REQUESTS {
        seen.push(format!("OVERFLOW {what}"));
    }
}

fn route(request: &str, payload: &str, verify_body: &str) -> (&'static str, String) {
    const EMAIL: &str = "fixture@example.com";
    const CODE: &str = "123456";
    let value: serde_json::Value = serde_json::from_str(payload).unwrap_or_default();
    let email_ok = value.get("email").and_then(|v| v.as_str()) == Some(EMAIL);
    let code_ok = value.get("ott").and_then(|v| v.as_str()) == Some(CODE);
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let path = target.split('?').next().unwrap_or(target);
    match (method, path) {
        ("GET", "/users/srp/attributes") => ("404 Not Found", "{\"code\":\"SRP_NOT_CONFIGURED\"}".into()),
        ("POST", "/users/ott") => ("200 OK", "{}".into()),
        ("POST", "/users/verify-email") if !email_ok => ("404 Not Found", "{\"code\":\"USER_NOT_REGISTERED\"}".into()),
        ("POST", "/users/verify-email") if !code_ok => ("401 Unauthorized", "{\"code\":\"INCORRECT_OTT\"}".into()),
        ("POST", "/users/verify-email") => ("200 OK", verify_body.into()),
        // The vendored flow logs a failed SRP enrolment and continues; 400 is non-retryable.
        ("POST", "/users/srp/setup") => ("400 Bad Request", "{\"code\":\"SRP_UNSUPPORTED\"}".into()),
        ("POST", "/users/logout") => ("200 OK", "{}".into()),
        _ => ("404 Not Found", "{\"code\":\"NOT_FOUND\"}".into()),
    }
}

impl Drop for MockAccounts {
    fn drop(&mut self) {
        if self.thread.is_some()
            && let Ok(mut stop) = std::net::TcpStream::connect(self.address)
        {
            let _ = stop.write_all(b"STOP / HTTP/1.1\r\n\r\n");
        }
        if let Some(thread) = self.thread.take() {
            // reason: Drop must not panic; the normal path reports through `finish`.
            let _ = thread.join();
        }
    }
}
