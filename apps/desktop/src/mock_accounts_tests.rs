//! In-process loopback mock of the accounts API for wiring tests.
//!
//! Never connects to the Ente service. The login path is the email-OTT one: no SRP
//! attributes (404), OTT send, code verify returning fixture key attributes encrypted with
//! the test password, and a non-retryable SRP-setup rejection (the vendored flow logs it and
//! continues). Sync routes answer 404; these tests assert the auth flow, not sync.

use ente_accounts::auth::{KeyDerivationStrength, generate_keys_with_strength};
use ente_core::b64;
use std::io::{BufRead, Read, Write};
use std::sync::{Arc, Condvar, Mutex};

/// A keyring that always fails like a headless machine, so the engine takes its durable
/// plaintext test fallback. The real OS keyring is never touched.
struct NoKeyring;
struct BrokenCredential {
    user: String,
}
/// Which mock profiles a logout cleared, for the logout test's assertion. Test-only:
/// agent runtime sessions must not retain unbounded per-profile history.
#[cfg(test)]
pub(crate) static DELETED_KEYRING_USERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[cfg(test)]
fn record_deleted_user(user: &str) {
    DELETED_KEYRING_USERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(user.to_string());
}

#[cfg(not(test))]
fn record_deleted_user(_user: &str) {}

fn no_keyring() -> keyring::Error {
    keyring::Error::PlatformFailure("test: no OS keyring".into())
}

impl keyring::credential::CredentialBuilderApi for NoKeyring {
    fn build(&self, _target: Option<&str>, _service: &str, user: &str) -> keyring::Result<Box<keyring::Credential>> {
        Ok(Box::new(BrokenCredential { user: user.to_string() }))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl keyring::credential::CredentialApi for BrokenCredential {
    fn set_secret(&self, _password: &[u8]) -> keyring::Result<()> {
        Err(no_keyring())
    }

    fn get_secret(&self) -> keyring::Result<Vec<u8>> {
        Err(no_keyring())
    }

    fn delete_credential(&self) -> keyring::Result<()> {
        // This profile never saved a keyring credential, so a delete finds nothing. A
        // delete failure would make every logout retry fail at credential cleanup.
        record_deleted_user(&self.user);
        Err(keyring::Error::NoEntry)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub(crate) fn once_mock_keyring() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        keyring::set_default_credential_builder(Box::new(NoKeyring));
    });
}

/// The fixture is for a handful of login requests; a regression that loops requests must
/// fail loudly instead of retaining an unbounded history.
/// Fixture SRP attributes: login goes straight to the password form, and the
/// account-recovery OTT leg still verifies the email.
const SRP_ATTRIBUTES: &str = r#"{"attributes":{"srpUserID":"00000000-0000-0000-0000-000000000000","srpSalt":"Zml4dHVyZQ==","memLimit":67108864,"opsLimit":2,"kekSalt":"Zml4dHVyZQ==","isEmailMFAEnabled":false}}"#;
const MAX_REQUESTS: usize = 256;
const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// Fixture second-factor mode for the loopback accounts mock. `Totp` answers a fixed
/// code, `Expired` ends the 2FA session, `PasskeyOnly` advertises a passkey
/// challenge with no TOTP factor, and `Both` advertises both factors. Passkey
/// modes answer `get-token` with 400 (still pending) until `verified` flips,
/// then 200 with the unlocked fixture response.
// reason: 2FA helpers are test-only; the `--agent` mock uses only the email-OTT path.
#[cfg_attr(not(test), allow(dead_code))]
pub enum SecondFactorMode {
    Totp {
        code: &'static str,
        gate: Option<Arc<TotpGate>>,
    },
    /// The first `/two-factor/verify` answers 429, later ones proceed normally.
    TotpRateLimitedOnce {
        code: &'static str,
        used: Arc<Mutex<bool>>,
    },
    Expired,
    PasskeyOnly {
        verified: Arc<Mutex<bool>>,
    },
    Both {
        verified: Arc<Mutex<bool>>,
    },
}

/// Test-controlled response gate. The mock waits (bounded) until the test has
/// observed the pending UI state, so the tests need no wall-clock sleeps.
#[derive(Default)]
pub struct TotpGate {
    open: Mutex<bool>,
    ready: Condvar,
}

impl TotpGate {
    // reason: 2FA gate opening is test-only; the `--agent` mock never blocks on it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn open(&self) {
        *self.open.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.ready.notify_all();
    }

    fn wait(&self) {
        let open = self.open.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (open, timeout) = match self
            .ready
            .wait_timeout_while(open, std::time::Duration::from_secs(5), |open| !*open)
        {
            Ok(value) => value,
            Err(poisoned) => poisoned.into_inner(),
        };
        assert!(
            !timeout.timed_out() || *open,
            "TOTP mock gate was not opened within 5 s"
        );
    }
}

pub struct MockAccounts {
    pub address: std::net::SocketAddr,
    pub requests: Arc<Mutex<Vec<String>>>,
    /// The fixture account's recovery key in hex, for second-factor recovery tests.
    #[cfg_attr(not(test), allow(dead_code))]
    pub recovery_key_hex: String,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// What the loopback sync routes serve. The default 404s every sync route, which is what
/// the auth wiring tests assert (a signed-in gallery shows the sync failure). The empty
/// library lets gallery-content scenarios run: collections, diffs and trash all answer
/// successfully with no rows, so the engine's sync completes and stays quiet.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MockSync {
    Fail,
    EmptyLibrary,
}

impl MockAccounts {
    pub fn start(password: &str) -> std::io::Result<Self> {
        Self::start_with(password, MockSync::Fail, None)
    }

    /// Serve the accounts API plus an empty successful sync (for `--mock-items` runs).
    pub fn start_with_empty_library(password: &str) -> std::io::Result<Self> {
        Self::start_with(password, MockSync::EmptyLibrary, None)
    }

    // reason: 2FA entry is test-only; the `--agent` mock uses only the email-OTT path.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn start_second_factor(password: &str, mode: SecondFactorMode) -> std::io::Result<Self> {
        Self::start_with(password, MockSync::Fail, Some(mode))
    }

    /// An SRP-password account (no email OTT at login) with a second factor
    /// (`credentials.tsx` `Forgot password` starts the account-recovery OTT leg).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn start_second_factor_password(password: &str, mode: SecondFactorMode) -> std::io::Result<Self> {
        Self::build(password, MockSync::Fail, Some(mode), true)
    }

    fn start_with(password: &str, sync: MockSync, mode: Option<SecondFactorMode>) -> std::io::Result<Self> {
        Self::build(password, sync, mode, false)
    }

    fn build(
        password: &str,
        sync: MockSync,
        mode: Option<SecondFactorMode>,
        srp_password: bool,
    ) -> std::io::Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let keys =
            generate_keys_with_strength(password, KeyDerivationStrength::Interactive).map_err(std::io::Error::other)?;
        let recovery_key_hex = keys.private_key_attributes.recovery_key.into_string();
        let key_attributes = serde_json::to_value(&keys.key_attributes).map_err(std::io::Error::other)?;
        // Second-factor recovery (`two-factor/recover.tsx:64-140`): a fixture envelope over a
        // fixed fixture secret, and the sealed fixture token the removal returns.
        let recovery_key =
            ente_core::crypto::Key::try_from_slice(&hex_bytes(&recovery_key_hex)).map_err(std::io::Error::other)?;
        let encrypted = ente_core::crypto::secretbox::encrypt(&[7u8; 32], &recovery_key);
        let recovery_body = serde_json::json!({
            "encryptedSecret": b64::encode(&encrypted.encrypted_data),
            "secretDecryptionNonce": b64::encode(encrypted.nonce.as_bytes()),
        })
        .to_string();
        let public_key = ente_core::crypto::PublicKey::try_from_slice(
            &b64::decode(&keys.key_attributes.public_key).map_err(std::io::Error::other)?,
        )
        .map_err(std::io::Error::other)?;
        let sealed_token = b64::encode(
            &ente_core::crypto::sealed::seal(&[b"auth-token".as_slice(), &[9u8; 32]].concat(), &public_key)
                .map_err(std::io::Error::other)?,
        );
        let remove_body = serde_json::json!({
            "id": 77,
            "keyAttributes": key_attributes,
            "encryptedToken": sealed_token,
        })
        .to_string();
        let verify_body = match &mode {
            None => serde_json::json!({
                "id": 77,
                "keyAttributes": key_attributes,
                "token": b64::encode_url_safe(&[9u8; 32]),
            }),
            Some(SecondFactorMode::PasskeyOnly { .. }) => serde_json::json!({
                "id": 77,
                "keyAttributes": key_attributes,
                // The vendored flow requires an accounts URL when a passkey session is
                // present (`models.rs:52-60`).
                "passkeySessionID": "fixture-passkey-session",
                "accountsUrl": format!("http://{address}"),
            }),
            Some(SecondFactorMode::Both { .. }) => serde_json::json!({
                "id": 77,
                "keyAttributes": key_attributes,
                "twoFactorSessionID": "fixture-2fa-session",
                "passkeySessionID": "fixture-passkey-session",
                "accountsUrl": format!("http://{address}"),
            }),
            Some(
                SecondFactorMode::Totp { .. }
                | SecondFactorMode::TotpRateLimitedOnce { .. }
                | SecondFactorMode::Expired,
            ) => serde_json::json!({
                "id": 77,
                "keyAttributes": key_attributes,
                "twoFactorSessionID": "fixture-2fa-session",
            }),
        }
        .to_string();
        let totp_body = serde_json::json!({
            "id": 77,
            "keyAttributes": key_attributes,
            // `finish_unlock` requires a token beside the key attributes
            // (`vendor/ente/accounts/src/login.rs:271-282`).
            "token": b64::encode_url_safe(&[9u8; 32]),
        })
        .to_string();
        let bodies = MockBodies {
            verify: verify_body,
            totp: totp_body,
            recovery: recovery_body,
            remove: remove_body,
        };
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
                let (status, response) = route(&request, &payload, &bodies, sync, mode.as_ref(), srp_password);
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
            recovery_key_hex,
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

fn hex_bytes(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks(2)
        .filter_map(|pair| {
            let text = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(text, 16).ok()
        })
        .collect()
}

struct MockBodies {
    verify: String,
    totp: String,
    recovery: String,
    remove: String,
}

fn route(
    request: &str,
    payload: &str,
    bodies: &MockBodies,
    sync: MockSync,
    mode: Option<&SecondFactorMode>,
    srp_password: bool,
) -> (&'static str, String) {
    if sync == MockSync::EmptyLibrary {
        let mut parts = request.split_whitespace();
        let path = parts.nth(1).unwrap_or_default().split('?').next().unwrap_or_default();
        match path {
            "/collections/v2" => return ("200 OK", r#"{"collections":[]}"#.into()),
            "/collections/v2/diff" | "/trash/v2/diff" => {
                return ("200 OK", r#"{"diff":[],"hasMore":false}"#.into());
            }
            _ => {}
        }
    }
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
        ("GET", "/users/srp/attributes") if srp_password => ("200 OK", SRP_ATTRIBUTES.into()),
        ("GET", "/users/srp/attributes") => ("404 Not Found", "{\"code\":\"SRP_NOT_CONFIGURED\"}".into()),
        ("POST", "/users/ott") => ("200 OK", "{}".into()),
        ("POST", "/users/verify-email") if !email_ok => ("404 Not Found", "{\"code\":\"USER_NOT_REGISTERED\"}".into()),
        ("POST", "/users/verify-email") if !code_ok => ("401 Unauthorized", "{\"code\":\"INCORRECT_OTT\"}".into()),
        ("POST", "/users/verify-email") => ("200 OK", bodies.verify.clone()),
        ("POST", "/users/two-factor/verify") => match mode {
            Some(SecondFactorMode::Totp { code, gate }) => {
                if let Some(gate) = gate {
                    gate.wait();
                }
                if value.get("code").and_then(|v| v.as_str()) == Some(*code) {
                    ("200 OK", bodies.totp.clone())
                } else {
                    ("401 Unauthorized", "{\"code\":\"INCORRECT_TOTP\"}".into())
                }
            }
            Some(SecondFactorMode::TotpRateLimitedOnce { code, used }) => {
                let mut used = used.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if !*used {
                    *used = true;
                    ("429 Too Many Requests", "{\"code\":\"TOTP_RATE_LIMITED\"}".into())
                } else if value.get("code").and_then(|v| v.as_str()) == Some(*code) {
                    ("200 OK", bodies.totp.clone())
                } else {
                    ("401 Unauthorized", "{\"code\":\"INCORRECT_TOTP\"}".into())
                }
            }
            Some(SecondFactorMode::Expired) => ("410 Gone", "{\"code\":\"SESSION_EXPIRED\"}".into()),
            // A passkey-only challenge never exposes TOTP, so this route is unreachable.
            Some(SecondFactorMode::PasskeyOnly { .. }) | None => ("404 Not Found", "{\"code\":\"NOT_FOUND\"}".into()),
            // `Both` accounts may still choose TOTP; the fixture code is unreachable
            // here because the passkey journey never submits one.
            Some(SecondFactorMode::Both { .. }) => ("401 Unauthorized", "{\"code\":\"INCORRECT_TOTP\"}".into()),
        },
        // Vendored `check_passkey_status` (`client.rs:521-543`): 400 still pending,
        // 200 the verified response (the unlocked fixture body).
        ("GET", "/users/two-factor/passkeys/get-token") => match mode {
            Some(SecondFactorMode::PasskeyOnly { verified } | SecondFactorMode::Both { verified }) => {
                if *verified.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                    ("200 OK", bodies.totp.clone())
                } else {
                    ("400 Bad Request", "{}".into())
                }
            }
            _ => ("404 Not Found", "{\"code\":\"SESSION_EXPIRED\"}".into()),
        },
        // Second-factor recovery for an active challenge: the envelope holds the
        // fixture secret; removal returns the sealed fixture token.
        ("GET", "/users/two-factor/recover") if mode.is_some() => ("200 OK", bodies.recovery.clone()),
        ("POST", "/users/two-factor/remove") if mode.is_some() => ("200 OK", bodies.remove.clone()),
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
