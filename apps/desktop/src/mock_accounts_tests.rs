//! In-process loopback mock of the accounts API for wiring tests.
//!
//! Never connects to the Ente service. Email-OTT login path only; sync routes answer
//! 404 unless a `MockSync` library mode serves them.

use ente_accounts::auth::{KeyDerivationStrength, generate_keys_with_strength};
use ente_core::b64;
use sha2::{Digest, Sha256};
use srp::ServerG4096;
use std::io::{BufRead, Read, Write};
use std::sync::{Arc, Condvar, Mutex};

/// A keyring that always fails (headless), so the engine uses its test fallback.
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
        // No saved credential: a delete failure would fail every logout retry.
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

/// The fixture serves a handful of logins; a request loop must fail loudly.
/// SRP attributes: login goes straight to the password form.
const SRP_ATTRIBUTES: &str = r#"{"attributes":{"srpUserID":"00000000-0000-0000-0000-000000000000","srpSalt":"Zml4dHVyZQ==","memLimit":67108864,"opsLimit":2,"kekSalt":"Zml4dHVyZQ==","isEmailMFAEnabled":false}}"#;
const MAX_REQUESTS: usize = 256;
const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// Cap for upload object PUT bodies (`PUT /objects/<key>`): whole encrypted
/// files up to one 20 MiB chunk plus overhead.
const MAX_OBJECT_PUT_BYTES: usize = 32 * 1024 * 1024;

/// Fixture second-factor mode: `Totp` fixed code, `Expired` ends the session,
/// `PasskeyOnly`/`Both` advertise passkey challenges (400 until `verified`).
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

/// Test-controlled response gate: bounded wait, so tests need no sleeps.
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
    /// The fixture account's original key attributes, for reset assertions.
    #[cfg_attr(not(test), allow(dead_code))]
    pub key_attributes: serde_json::Value,
    /// The fixture account's master key, for the reset's re-encryption assertion.
    #[cfg_attr(not(test), allow(dead_code))]
    pub master_key: Vec<u8>,
    /// Captured `POST /users/srp/update` bodies, for the post-recovery reset test.
    #[cfg_attr(not(test), allow(dead_code))]
    pub srp_updates: Arc<Mutex<Vec<serde_json::Value>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Server side of Ente's SRP handshake (same wire format as
/// `vendor/ente/accounts/src/test_support.rs:46-77`): the mock keeps the client and
/// server proofs from `/users/srp/setup` and answers them at `complete`/`update`.
#[derive(Default)]
struct MockSrp {
    pending: Option<PendingSrp>,
}

struct PendingSrp {
    client_proof: Vec<u8>,
    server_proof: Vec<u8>,
}

/// Fixture setup id; the client parses it as a UUID.
const FIXTURE_SETUP_ID: &str = "00000000-0000-0000-0000-000000000001";

/// Pad to the 4096-bit group size, as Ente's wire format does.
fn srp_pad(data: &[u8]) -> Vec<u8> {
    if data.len() >= 512 {
        return data.to_vec();
    }
    let mut padded = vec![0u8; 512 - data.len()];
    padded.extend_from_slice(data);
    padded
}

/// `(srpB, client M1, server M2)` for one setup request.
fn srp_proofs(srp_user_id: &str, srp_salt: &str, srp_verifier: &str, srp_a: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let salt = b64::decode(srp_salt).unwrap_or_else(|e| panic!("fixture SRP salt: {e}"));
    let verifier = b64::decode(srp_verifier).unwrap_or_else(|e| panic!("fixture SRP verifier: {e}"));
    let a = b64::decode(srp_a).unwrap_or_else(|e| panic!("fixture SRP A: {e}"));
    let server = ServerG4096::<Sha256>::new();
    let b_private = [0x33u8; 64];
    let b = srp_pad(&server.compute_public_ephemeral(&b_private, &verifier));
    let shared = server
        .process_reply(srp_user_id.as_bytes(), &salt, &b_private, &verifier, &a)
        .unwrap_or_else(|e| panic!("fixture SRP exchange: {e:?}"));
    let a = srp_pad(&a);
    let shared = srp_pad(shared.key());

    let mut m1 = Sha256::new();
    m1.update(&a);
    m1.update(&b);
    m1.update(&shared);
    let client_proof = m1.finalize().to_vec();

    let server_key = Sha256::digest(&shared);
    let mut m2 = Sha256::new();
    m2.update(&a);
    m2.update(&client_proof);
    m2.update(server_key);
    (b, client_proof, m2.finalize().to_vec())
}

/// What the loopback sync routes serve: `Fail` 404s sync (auth tests assert the
/// failure); the library modes answer successful diffs so sync completes quietly.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MockSync {
    Fail,
    EmptyLibrary,
    /// Empty library plus one owned album and the upload object routes, so a
    /// `drop_files` journey can upload end to end (`--mock-album`).
    UploadAlbum,
    /// Album 42 with three synced photos plus the trash/archive mutation routes
    /// (`--mock-trash`; state in `mock_trash_tests`).
    TrashLibrary,
}

impl MockAccounts {
    pub fn start(password: &str) -> std::io::Result<Self> {
        Self::start_with(password, MockSync::Fail, None)
    }

    /// Serve the accounts API plus an empty successful sync (for `--mock-items` runs).
    pub fn start_with_empty_library(password: &str) -> std::io::Result<Self> {
        Self::start_with(password, MockSync::EmptyLibrary, None)
    }

    /// Serve the accounts API, one owned album, and the upload routes.
    pub fn start_with_upload_album(password: &str) -> std::io::Result<Self> {
        Self::start_with(password, MockSync::UploadAlbum, None)
    }

    /// Serve album 42 with three synced photos and the trash/archive mutations.
    pub fn start_with_trash_library(password: &str) -> std::io::Result<Self> {
        Self::start_with(password, MockSync::TrashLibrary, None)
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
        let fixture_key_attributes = key_attributes.clone();
        let master_key = b64::decode(&keys.private_key_attributes.key).map_err(std::io::Error::other)?;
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
        // Upload-journey album: fixed collection key wrapped under the master key.
        let master = ente_core::crypto::Key::try_from_slice(&master_key).map_err(std::io::Error::other)?;
        let wrapped = ente_core::crypto::secretbox::encrypt(&[3u8; 32], &master);
        let collection = serde_json::json!({
            "id": 42,
            "owner": {"id": 77},
            "type": "album",
            "name": "Journey album",
            "encryptedKey": b64::encode(&wrapped.encrypted_data),
            "keyDecryptionNonce": b64::encode(wrapped.nonce.as_bytes()),
            "updationTime": 1_700_000_000_000_000_i64,
        });
        let trash_lib = matches!(sync, MockSync::TrashLibrary)
            .then(|| Arc::new(Mutex::new(crate::mock_trash_tests::TrashLib::new(collection.clone()))));
        let bodies = MockBodies {
            key_attributes: key_attributes.clone(),
            verify: verify_body,
            totp: totp_body,
            recovery: recovery_body,
            remove: remove_body,
            collection,
            trash_lib,
            uploads: matches!(sync, MockSync::UploadAlbum).then(|| {
                Arc::new(Mutex::new(crate::mock_upload_tests::UploadLib::new(format!(
                    "http://{address}"
                ))))
            }),
        };
        let srp = Arc::new(Mutex::new(MockSrp::default()));
        let seen_srp = srp.clone();
        let srp_updates = Arc::new(Mutex::new(Vec::new()));
        let seen_updates = srp_updates.clone();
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
                // Upload object PUTs carry whole encrypted files; every other
                // route keeps the small request cap.
                let limit = if request.starts_with("PUT /objects/") {
                    MAX_OBJECT_PUT_BYTES
                } else {
                    MAX_REQUEST_BYTES
                };
                if header_bytes + request.len() > MAX_REQUEST_BYTES || length > limit {
                    record_overflow(&seen, "request-byte");
                    continue;
                }
                let mut payload = vec![0; length];
                let _ = reader.read_exact(&mut payload);
                let payload = String::from_utf8_lossy(&payload);
                record_request(&seen, &request);
                let (status, response) = route(
                    &request,
                    &payload,
                    &bodies,
                    sync,
                    mode.as_ref(),
                    srp_password,
                    &seen_srp,
                    &seen_updates,
                );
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
            key_attributes: fixture_key_attributes,
            master_key,
            srp_updates,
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
    /// The fixture account's key attributes, served at session-validity (H3's
    /// password verify derives the KEK from exactly these).
    key_attributes: serde_json::Value,
    verify: String,
    totp: String,
    recovery: String,
    remove: String,
    /// The one owned album for `MockSync::UploadAlbum` (id 42, owner 77).
    collection: serde_json::Value,
    trash_lib: Option<Arc<Mutex<crate::mock_trash_tests::TrashLib>>>,
    /// Upload-album state in `UploadAlbum` mode (`mock_upload_tests`): object urls,
    /// created files echoed on the next files diff.
    uploads: Option<Arc<Mutex<crate::mock_upload_tests::UploadLib>>>,
}

#[expect(clippy::too_many_arguments)] // reason: one stateless router over the fixture's request fields
fn route(
    request: &str,
    payload: &str,
    bodies: &MockBodies,
    sync: MockSync,
    mode: Option<&SecondFactorMode>,
    srp_password: bool,
    srp: &Arc<Mutex<MockSrp>>,
    srp_updates: &Arc<Mutex<Vec<serde_json::Value>>>,
) -> (&'static str, String) {
    if matches!(
        sync,
        MockSync::EmptyLibrary | MockSync::UploadAlbum | MockSync::TrashLibrary
    ) {
        let mut parts = request.split_whitespace();
        let method = parts.next().unwrap_or_default();
        let path = parts.next().unwrap_or_default().split('?').next().unwrap_or_default();
        // Collections sync pages by `sinceTime`; the album appears once.
        let since: i64 = request
            .split_whitespace()
            .nth(1)
            .and_then(|target| {
                target
                    .split('?')
                    .nth(1)?
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("sinceTime="))
            })
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let album: Vec<serde_json::Value> = if matches!(sync, MockSync::UploadAlbum | MockSync::TrashLibrary)
            && bodies.collection["updationTime"].as_i64().unwrap_or(0) > since
        {
            vec![bodies.collection.clone()]
        } else {
            Vec::new()
        };
        let collection_id: i64 = request
            .split_whitespace()
            .nth(1)
            .and_then(|target| {
                target
                    .split('?')
                    .nth(1)?
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("collectionID="))
            })
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        match (method, path) {
            ("GET", "/collections/v2") => {
                if let Some(lib) = &bodies.trash_lib {
                    return ("200 OK", crate::mock_trash_tests::collections_page(lib, since));
                }
                return ("200 OK", serde_json::json!({"collections": album}).to_string());
            }
            // Files diff per collection and trash diff (empty unless TrashLibrary).
            ("GET", "/collections/v2/diff" | "/trash/v2/diff") => {
                if let Some(lib) = &bodies.trash_lib {
                    let body = if path == "/trash/v2/diff" {
                        crate::mock_trash_tests::trash_diff(lib, since)
                    } else if collection_id == 0 {
                        // No collection named: the whole library (legacy callers).
                        crate::mock_trash_tests::files_diff(lib, 42, since)
                    } else {
                        crate::mock_trash_tests::files_diff(lib, collection_id, since)
                    };
                    return ("200 OK", body);
                }
                if let Some(lib) = &bodies.uploads
                    && path == "/collections/v2/diff"
                {
                    return ("200 OK", crate::mock_upload_tests::files_diff(lib, since));
                }
                return ("200 OK", r#"{"diff":[],"hasMore":false}"#.into());
            }
            _ => {}
        }
        if sync == MockSync::TrashLibrary
            && let Some(lib) = &bodies.trash_lib
            && let Some(response) = crate::mock_trash_tests::mutate(lib, method, path, payload)
        {
            return response;
        }
        if let Some(lib) = &bodies.uploads
            && let Some(response) = crate::mock_upload_tests::upload_route(lib, method, path, payload)
        {
            return response;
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
        // The vendored flow logs a failed SRP enrolment and continues; a valid setup
        // lets `security::setup_srp_with_kek` complete as it would against the service.
        ("POST", "/users/srp/setup") => {
            let (b, client_proof, server_proof) = srp_proofs(
                value["srpUserID"].as_str().unwrap_or_default(),
                value["srpSalt"].as_str().unwrap_or_default(),
                value["srpVerifier"].as_str().unwrap_or_default(),
                value["srpA"].as_str().unwrap_or_default(),
            );
            srp.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pending = Some(PendingSrp {
                client_proof,
                server_proof,
            });
            (
                "200 OK",
                serde_json::json!({
                    "setupID": FIXTURE_SETUP_ID,
                    "srpB": b64::encode(&b),
                })
                .to_string(),
            )
        }
        ("POST", "/users/srp/complete") => {
            let mut srp = srp.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(pending) = srp.pending.take() else {
                return ("404 Not Found", "{\"code\":\"NOT_FOUND\"}".into());
            };
            let m1_ok = value["srpM1"]
                .as_str()
                .and_then(|m1| b64::decode(m1).ok())
                .is_some_and(|m1| m1 == pending.client_proof);
            if !m1_ok || value["setupID"].as_str() != Some(FIXTURE_SETUP_ID) {
                return ("401 Unauthorized", "{\"code\":\"INCORRECT_SRP_PROOF\"}".into());
            }
            (
                "200 OK",
                serde_json::json!({
                    "setupID": FIXTURE_SETUP_ID,
                    "srpM2": b64::encode(&pending.server_proof),
                })
                .to_string(),
            )
        }
        // The post-recovery reset (`lifecycle::change_password`): same server proof as
        // the login enrolment, and the updated key attributes are captured for the test.
        ("POST", "/users/srp/update") => {
            let mut srp = srp.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(pending) = srp.pending.take() else {
                return ("404 Not Found", "{\"code\":\"NOT_FOUND\"}".into());
            };
            let m1_ok = value["srpM1"]
                .as_str()
                .and_then(|m1| b64::decode(m1).ok())
                .is_some_and(|m1| m1 == pending.client_proof);
            if !m1_ok || value["setupId"].as_str() != Some(FIXTURE_SETUP_ID) {
                return ("401 Unauthorized", "{\"code\":\"INCORRECT_SRP_PROOF\"}".into());
            }
            srp_updates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(value.clone());
            (
                "200 OK",
                serde_json::json!({
                    "setupID": FIXTURE_SETUP_ID,
                    "srpM2": b64::encode(&pending.server_proof),
                })
                .to_string(),
            )
        }
        // `GET /users/session-validity/v2` (`client.rs:64-79`): the Hidden
        // gate's password verify derives its KEK from these attributes.
        ("GET", "/users/session-validity/v2") => {
            ("200 OK", serde_json::json!({"keyAttributes": bodies.key_attributes}).to_string())
        }
        ("POST", "/users/logout") => ("200 OK", "{}".into()),
        _ => ("404 Not Found", "{\"code\":\"NOT_FOUND\"}".into()),
    }
}

/// The upload-journey album round-trips: served once past `sinceTime=0`,
/// empty at its own `updationTime`, and its key unwraps under the account
/// master key (the same key a logged-in session holds).
#[test]
fn upload_album_serves_a_decryptable_owned_collection() {
    fn get(mock: &MockAccounts, target: &str) -> serde_json::Value {
        let mut stream = std::net::TcpStream::connect(mock.address).unwrap();
        stream
            .write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes())
            .unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let body = raw.split("\r\n\r\n").nth(1).unwrap();
        serde_json::from_str(body).unwrap()
    }

    let mock = MockAccounts::start_with_upload_album("hunter2-agent-sentinel").unwrap();
    let page = get(&mock, "/collections/v2?sinceTime=0");
    let collection = &page["collections"][0];
    assert_eq!(collection["id"], 42);
    let key = ente_core::crypto::Key::try_from_slice(&mock.master_key).unwrap();
    let nonce_bytes = b64::decode(collection["keyDecryptionNonce"].as_str().unwrap()).unwrap();
    let nonce = ente_core::crypto::Nonce::try_from_slice(&nonce_bytes).unwrap();
    let encrypted = b64::decode(collection["encryptedKey"].as_str().unwrap()).unwrap();
    let opened = ente_core::crypto::secretbox::decrypt(&encrypted, &nonce, &key).unwrap();
    assert_eq!(opened.as_slice(), [3u8; 32].as_slice());

    let page = get(&mock, "/collections/v2?sinceTime=1700000000000000");
    assert_eq!(page["collections"].as_array().unwrap().len(), 0);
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
