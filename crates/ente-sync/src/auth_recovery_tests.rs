//! Account-recovery backend pins (`docs/design/auth.md` §2.1): `StartAccountRecovery`
//! with and without a held auth response, and the key leg against a scripted
//! loopback accounts API. The mock is labelled a fixture; it never connects to
//! the Ente service.

#![forbid(unsafe_code)]

use ente_accounts::auth::{KeyDerivationStrength, generate_keys_with_strength, recovery_key_to_mnemonic};
use ente_accounts::login::{LoginFlow, LoginStep};
use ente_core::{b64, crypto};
use std::io::{BufRead, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zeroize::Zeroizing;

fn read_header(reader: &mut impl BufRead) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    Ok(Some(line))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Scripted loopback accounts API: one connection per `(status, body)` in order.
/// Records request lines and bodies; labels every fixture as a mock.
struct MockScript {
    address: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<(String, String)>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MockScript {
    fn start(script: Vec<(&'static str, String)>) -> anyhow::Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let thread = std::thread::Builder::new()
            .name("mock-recovery-accounts".into())
            .spawn(move || {
                for (status, body) in script {
                    let Ok((mut stream, _)) = listener.accept() else {
                        return;
                    };
                    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                    let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                    let mut request = String::new();
                    reader.read_line(&mut request).unwrap();
                    if request.starts_with("STOP ") {
                        return;
                    }
                    let mut length = 0;
                    loop {
                        let Some(header) = read_header(&mut reader).ok().flatten() else {
                            return;
                        };
                        if header == "\r\n" {
                            break;
                        }
                        if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    let mut body_bytes = vec![0; length];
                    reader.read_exact(&mut body_bytes).unwrap();
                    lock(&seen).push((
                        request.trim_end().to_string(),
                        String::from_utf8_lossy(&body_bytes).into_owned(),
                    ));
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
            })?;
        Ok(Self {
            address,
            requests,
            thread: Some(thread),
        })
    }

    fn requests(&self) -> Vec<(String, String)> {
        lock(&self.requests).clone()
    }

    fn finish(&mut self) -> anyhow::Result<()> {
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| anyhow::anyhow!("mock recovery accounts thread panicked"))?;
        }
        Ok(())
    }
}

impl Drop for MockScript {
    fn drop(&mut self) {
        // Wake accept on an early assertion failure; never panic while unwinding.
        if self.thread.is_some() {
            if let Ok(mut stop) = std::net::TcpStream::connect(self.address) {
                let _ = stop.write_all(b"STOP / HTTP/1.1\r\n\r\n");
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

fn client(address: std::net::SocketAddr) -> ente_accounts::AccountsClient {
    ente_accounts::AccountsClient::new(
        ente_accounts::AccountsClientConfig::new("io.ente.rune").with_origin(format!("http://{address}")),
    )
    .expect("fixture accounts client")
}

/// A verified account the recovery key unlocks: real key attributes from
/// `generate_keys_with_strength` (interactive KDF, fast), a plaintext fixture
/// token, and the hex + mnemonic recovery keys. Never a real credential: the
/// password is a fixture string and the token is a fixed sentinel.
struct RecoveryFixture {
    attributes: String,
    hex_key: String,
    mnemonic: String,
}

fn recovery_fixture() -> anyhow::Result<RecoveryFixture> {
    let keys = generate_keys_with_strength("fixture-password", KeyDerivationStrength::Interactive)?;
    let attributes = serde_json::to_string(&keys.key_attributes)?;
    let hex_key: String = keys.private_key_attributes.recovery_key.as_ref().to_string();
    let mnemonic = recovery_key_to_mnemonic(&fixture_hex_decode(&hex_key))?;
    Ok(RecoveryFixture {
        attributes,
        hex_key,
        mnemonic,
    })
}

/// Minimal hex decoder for the fixture recovery key (`hex` is not a crate
/// dependency; this stays inside the test).
fn fixture_hex_decode(hex: &str) -> Vec<u8> {
    assert!(hex.len().is_multiple_of(2), "fixture hex must pair up");
    let nibble = |c: u8| match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => panic!("fixture hex holds only hex digits"),
    };
    let (pairs, _) = hex.as_bytes().as_chunks::<2>();
    pairs
        .iter()
        .map(|pair| nibble(pair[0]) << 4 | nibble(pair[1]))
        .collect()
}

fn verified_body(fixture: &RecoveryFixture) -> String {
    // Plaintext `token` takes the `decode_plain_token` path (`login.rs:346`):
    // the base64 decodes to the `fixture-token` sentinel, never a session.
    format!(
        r#"{{"id":77,"token":"Zml4dHVyZS10b2tlbg==","keyAttributes":{}}}"#,
        fixture.attributes
    )
}

#[tokio::test]
async fn held_response_opens_recovery_without_a_round_trip() -> anyhow::Result<()> {
    let fixture = recovery_fixture()?;
    let mut api = MockScript::start(vec![
        ("404 Not Found", "{}".into()),
        ("200 OK", "{}".into()),
        ("200 OK", verified_body(&fixture)),
    ])?;
    let client = client(api.address);
    let (mut flow, step) = LoginFlow::start(&client, "fixture@example.com".into()).await?;
    assert!(matches!(step, LoginStep::EmailCode));
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::Password
    ));
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::StartAccountRecovery,
    )
    .await?;
    assert!(
        matches!(
            output,
            super::Output::Answer(crate::auth_execution::Answer::Challenge(
                crate::auth::AuthState::AccountRecoveryReady,
                _
            ))
        ),
        "a held response must open recovery with no round-trip"
    );
    // reason: the three scripted requests are SRP attributes, the OTT send and
    // the verify; recovery itself sends nothing (`recover.tsx:34-58`).
    assert_eq!(api.requests().len(), 3, "{:?}", api.requests());
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn empty_handed_start_sends_exactly_one_login_ott() -> anyhow::Result<()> {
    let attributes = r#"{"attributes":{"srpUserID":"00000000-0000-0000-0000-000000000000","srpSalt":"Zml4dHVyZQ==","memLimit":67108864,"opsLimit":2,"kekSalt":"Zml4dHVyZQ==","isEmailMFAEnabled":false}}"#;
    let mut api = MockScript::start(vec![("200 OK", attributes.into()), ("200 OK", "{}".into())])?;
    let client = client(api.address);
    let (flow, step) = LoginFlow::prepare(&client, "fixture@example.com".into()).await?;
    assert!(matches!(step, LoginStep::Password));
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::StartAccountRecovery,
    )
    .await?;
    assert!(
        matches!(
            output,
            super::Output::Answer(crate::auth_execution::Answer::Challenge(
                crate::auth::AuthState::EmailCode,
                _
            ))
        ),
        "the SRP path verifies the email first (`recover.tsx:42-47`)"
    );
    let requests = api.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests[0].0.starts_with("GET /users/srp/attributes"), "{requests:?}");
    assert!(requests[1].0.starts_with("POST /users/ott"), "{requests:?}");
    // reason: the recovery OTT reuses the login purpose (`recover.tsx:42` sends
    // an unpurposed OTT, which the server treats as login).
    assert!(requests[1].1.contains(r#""purpose":"login""#), "{requests:?}");
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn password_after_recovery_start_signs_in_with_the_same_response() -> anyhow::Result<()> {
    // Forgot password → Go back → Sign in (round-1 review): the retained
    // challenge is the `Password(Some)` snapshot, so submitting the password
    // unlocks that same response with no new round-trip.
    let fixture = recovery_fixture()?;
    let mut api = MockScript::start(vec![
        ("404 Not Found", "{}".into()),
        ("200 OK", "{}".into()),
        ("200 OK", verified_body(&fixture)),
    ])?;
    let client = client(api.address);
    let (mut flow, _) = LoginFlow::start(&client, "fixture@example.com".into()).await?;
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::Password
    ));
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::StartAccountRecovery,
    )
    .await?;
    let super::Output::Answer(crate::auth_execution::Answer::Challenge(
        crate::auth::AuthState::AccountRecoveryReady,
        flow,
    )) = output
    else {
        panic!("a held response must open recovery");
    };
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(flow),
        crate::AuthCommand::Password(zeroize::Zeroizing::new("fixture-password".into())),
    )
    .await?;
    match output {
        super::Output::Commit(account) => {
            assert_eq!(account.user_id, 77);
            assert_eq!(account.secrets.token, b"fixture-token");
        }
        _ => panic!("the password must unlock the held response"),
    };
    // reason: exactly the three scripted login requests ran — recovery and the
    // password submit are local.
    assert_eq!(api.requests().len(), 3, "{:?}", api.requests());
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn fresh_login_start_after_recovery_challenges() -> anyhow::Result<()> {
    // Changing email after leaving recovery starts a fresh flow (round-1
    // review): `LoginStart` never reuses the retained snapshot.
    let mut api = MockScript::start(vec![("404 Not Found", "{}".into()), ("200 OK", "{}".into())])?;
    let client = client(api.address);
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Empty,
        crate::AuthCommand::LoginStart {
            email: "other@example.com".into(),
        },
    )
    .await?;
    assert!(
        matches!(
            output,
            super::Output::Answer(crate::auth_execution::Answer::Challenge(
                crate::auth::AuthState::EmailCode,
                _
            ))
        ),
        "a fresh login must challenge for the email code"
    );
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn correct_hex_key_commits_the_recovered_session() -> anyhow::Result<()> {
    let fixture = recovery_fixture()?;
    let mut api = MockScript::start(vec![
        ("404 Not Found", "{}".into()),
        ("200 OK", "{}".into()),
        ("200 OK", verified_body(&fixture)),
    ])?;
    let client = client(api.address);
    let (mut flow, _) = LoginFlow::start(&client, "fixture@example.com".into()).await?;
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::Password
    ));
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::Recovery(zeroize::Zeroizing::new(fixture.hex_key)),
    )
    .await?;
    match output {
        super::Output::CommitForPasswordReset(account) => {
            assert_eq!(account.user_id, 77);
            assert_eq!(account.secrets.token, b"fixture-token");
        }
        _ => panic!("a correct key must commit the recovered session for the password reset"),
    }
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn correct_mnemonic_key_commits_the_recovered_session() -> anyhow::Result<()> {
    let fixture = recovery_fixture()?;
    let mut api = MockScript::start(vec![
        ("404 Not Found", "{}".into()),
        ("200 OK", "{}".into()),
        ("200 OK", verified_body(&fixture)),
    ])?;
    let client = client(api.address);
    let (mut flow, _) = LoginFlow::start(&client, "fixture@example.com".into()).await?;
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::Password
    ));
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::Recovery(zeroize::Zeroizing::new(fixture.mnemonic)),
    )
    .await?;
    assert!(
        matches!(output, super::Output::CommitForPasswordReset(account) if account.user_id == 77),
        "a correct mnemonic must commit the recovered session for the password reset"
    );
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn wrong_but_well_formed_key_is_incorrect_recovery_key() -> anyhow::Result<()> {
    let fixture = recovery_fixture()?;
    let wrong = recovery_fixture()?;
    let mut api = MockScript::start(vec![
        ("404 Not Found", "{}".into()),
        ("200 OK", "{}".into()),
        ("200 OK", verified_body(&fixture)),
    ])?;
    let client = client(api.address);
    let (mut flow, _) = LoginFlow::start(&client, "fixture@example.com".into()).await?;
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::Password
    ));
    let Err(error) = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::Recovery(zeroize::Zeroizing::new(wrong.hex_key)),
    )
    .await
    else {
        panic!("a wrong key must fail");
    };
    assert_eq!(
        *error
            .downcast_ref::<crate::AuthFailureKind>()
            .expect("typed backend failure"),
        crate::AuthFailureKind::IncorrectRecoveryKey,
        "a decrypt mismatch surfaces as the field error, never a page"
    );
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn malformed_key_maps_to_incorrect_recovery_key() -> anyhow::Result<()> {
    let fixture = recovery_fixture()?;
    let mut api = MockScript::start(vec![
        ("404 Not Found", "{}".into()),
        ("200 OK", "{}".into()),
        ("200 OK", verified_body(&fixture)),
    ])?;
    let client = client(api.address);
    let (mut flow, _) = LoginFlow::start(&client, "fixture@example.com".into()).await?;
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::Password
    ));
    let Err(error) = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::Recovery(zeroize::Zeroizing::new("too short".into())),
    )
    .await
    else {
        panic!("a malformed key must fail");
    };
    // Official `recover.tsx:60-78` shows `incorrect_recovery_key` for every
    // failure; `MalformedRecoveryKey` maps to the same kind.
    assert_eq!(
        *error
            .downcast_ref::<crate::AuthFailureKind>()
            .expect("typed backend failure"),
        crate::AuthFailureKind::IncorrectRecoveryKey
    );
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn recovery_without_a_held_response_fails_closed() -> anyhow::Result<()> {
    let attributes = r#"{"attributes":{"srpUserID":"00000000-0000-0000-0000-000000000000","srpSalt":"Zml4dHVyZQ==","memLimit":67108864,"opsLimit":2,"kekSalt":"Zml4dHVyZQ==","isEmailMFAEnabled":false}}"#;
    let mut api = MockScript::start(vec![("200 OK", attributes.into())])?;
    let client = client(api.address);
    let (flow, step) = LoginFlow::prepare(&client, "fixture@example.com".into()).await?;
    assert!(matches!(step, LoginStep::Password));
    let Err(error) = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::Recovery(zeroize::Zeroizing::new("abandon ".repeat(23) + "art")),
    )
    .await
    else {
        panic!("an empty-handed recovery must fail");
    };
    // No response is held, so there is nothing to decrypt: a plain protocol
    // refusal, never a session.
    assert_eq!(
        *error
            .downcast_ref::<crate::AuthFailureKind>()
            .expect("typed backend failure"),
        crate::AuthFailureKind::Other
    );
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn recovery_during_an_active_second_factor_fails_closed() -> anyhow::Result<()> {
    let fixture = recovery_fixture()?;
    let challenge = format!(
        r#"{{"id":77,"keyAttributes":{},"twoFactorSessionID":"fixture-2fa-session"}}"#,
        fixture.attributes
    );
    let mut api = MockScript::start(vec![
        ("404 Not Found", "{}".into()),
        ("200 OK", "{}".into()),
        ("200 OK", challenge),
    ])?;
    let client = client(api.address);
    let (mut flow, _) = LoginFlow::start(&client, "fixture@example.com".into()).await?;
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::SecondFactor { .. }
    ));
    let Err(error) = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::Recovery(zeroize::Zeroizing::new(fixture.hex_key)),
    )
    .await
    else {
        panic!("recovery inside 2FA must fail");
    };
    // `finish_unlock` rejects recovery while MFA is pending; the engine must
    // run the 2FA step first (`docs/design/auth.md` §2.1).
    assert_eq!(
        *error
            .downcast_ref::<crate::AuthFailureKind>()
            .expect("typed backend failure"),
        crate::AuthFailureKind::Other
    );
    api.finish()?;
    Ok(())
}

#[test]
fn recovery_ready_admits_follow_up_work_and_logs_out() {
    use crate::auth::{AuthEvent, AuthState};
    // Recovery submits and retries enter through `Auxiliary`, like the other
    // in-flow commands.
    assert_eq!(
        super::super::auth::step(&AuthState::AccountRecoveryReady, AuthEvent::Auxiliary),
        (AuthState::Busy, Some(crate::auth::AuthEffect::Auxiliary))
    );
    // Leaving recovery for the password or email screens keeps sign-in
    // working: the retained challenge is the `Password(Some)` snapshot the
    // recovery challenge came from, so `SubmitPassword` unlocks that response
    // and `Start` builds a fresh flow (round-1 review: Go back then Sign in).
    assert_eq!(
        super::super::auth::step(&AuthState::AccountRecoveryReady, AuthEvent::SubmitPassword),
        (AuthState::Busy, Some(crate::auth::AuthEffect::Password))
    );
    assert_eq!(
        super::super::auth::step(&AuthState::AccountRecoveryReady, AuthEvent::Start),
        (AuthState::Busy, Some(crate::auth::AuthEffect::Start))
    );
    // No code submit is valid from the recovery challenge.
    assert_eq!(
        super::super::auth::step(&AuthState::AccountRecoveryReady, AuthEvent::SubmitEmailCode),
        (AuthState::AccountRecoveryReady, None)
    );
    // Logout still leaves from the recovery challenge.
    assert_eq!(
        super::super::auth::step(&AuthState::AccountRecoveryReady, AuthEvent::Logout).0,
        AuthState::SignedOut
    );
}

#[test]
fn incorrect_recovery_key_redacts_in_debug() {
    let outcome = crate::AuthOutcome::Failed {
        kind: crate::AuthFailureKind::IncorrectRecoveryKey,
    };
    let debug = format!("{outcome:?}");
    assert!(debug.contains("IncorrectRecoveryKey"));
}

#[tokio::test]
async fn second_factor_recovery_decrypts_the_envelope_and_removes_the_factor() -> anyhow::Result<()> {
    // `two-factor/recover.tsx:64-141` over a scripted loopback mock: the start
    // fetches the envelope, a wrong key keeps the flow recoverable, and the
    // right key removes the factor and continues at the password step (the
    // email-OTT path holds no KEK).
    let fixture = recovery_fixture()?;
    let keys = generate_keys_with_strength("fixture-password", KeyDerivationStrength::Interactive)?;
    let public_key = crypto::PublicKey::try_from_slice(&b64::decode(&keys.key_attributes.public_key)?)?;
    let sealed = b64::encode(&crypto::sealed::seal(
        &[b"auth-token".as_slice(), &[9u8; 32]].concat(),
        &public_key,
    )?);
    let recovery_key = crypto::Key::try_from_slice(&fixture_hex_decode(&fixture.hex_key))?;
    let encrypted = crypto::secretbox::encrypt(&[7u8; 32], &recovery_key);
    let recovery_body = format!(
        r#"{{"encryptedSecret":"{}","secretDecryptionNonce":"{}"}}"#,
        b64::encode(&encrypted.encrypted_data),
        b64::encode(encrypted.nonce.as_bytes())
    );
    let remove_body = format!(
        r#"{{"id":77,"keyAttributes":{},"encryptedToken":"{}"}}"#,
        fixture.attributes, sealed
    );
    let attributes = r#"{"attributes":{"srpUserID":"00000000-0000-0000-0000-000000000000","srpSalt":"Zml4dHVyZQ==","memLimit":67108864,"opsLimit":2,"kekSalt":"Zml4dHVyZQ==","isEmailMFAEnabled":true}}"#;
    let mut api = MockScript::start(vec![
        ("200 OK", attributes.into()),
        (
            "200 OK",
            r#"{"id":77,"twoFactorSessionID":"fixture-2fa-session"}"#.into(),
        ),
        ("200 OK", recovery_body),
        ("200 OK", remove_body),
    ])?;
    let client = client(api.address);
    let (mut flow, step) = LoginFlow::prepare(&client, "fixture@example.com".into()).await?;
    assert!(matches!(step, LoginStep::EmailCode));
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::SecondFactor { totp: true, .. }
    ));
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::StartTwoFactorRecovery(crate::auth::TwoFactorType::Totp),
    )
    .await?;
    let super::Output::Answer(crate::auth_execution::Answer::Challenge(
        crate::auth::AuthState::TwoFactorRecoveryReady { kind },
        flow,
    )) = output
    else {
        panic!("the recovery start must fetch the envelope and open the key form");
    };
    assert_eq!(kind, crate::auth::TwoFactorType::Totp);
    let wrong = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::Recovery(Zeroizing::new("abandon abandon".into())),
    )
    .await;
    let Err(error) = wrong else {
        panic!("a wrong key must fail the key leg");
    };
    assert_eq!(
        error.downcast_ref::<crate::AuthFailureKind>(),
        Some(&crate::AuthFailureKind::IncorrectRecoveryKey)
    );
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(flow),
        crate::AuthCommand::Recovery(Zeroizing::new(fixture.hex_key)),
    )
    .await?;
    assert!(
        matches!(
            output,
            super::Output::Answer(crate::auth_execution::Answer::Challenge(
                crate::auth::AuthState::Password,
                _
            ))
        ),
        "the email-OTT path continues at the password step"
    );
    let requests = api.requests();
    assert_eq!(requests.len(), 4, "{requests:?}");
    assert!(
        requests[2].0.starts_with("GET /users/two-factor/recover")
            && requests[2].0.contains("sessionID=fixture-2fa-session")
            && requests[2].0.contains("twoFactorType=totp"),
        "{requests:?}"
    );
    assert!(
        requests[3].1.contains("fixture-2fa-session") && requests[3].1.contains(r#""twoFactorType":"totp""#),
        "{requests:?}"
    );
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn the_original_totp_challenge_survives_going_back_from_recovery() -> anyhow::Result<()> {
    // `Go back` (`recover.tsx:81`) returns to `/two-factor/verify` without touching
    // the server challenge. The engine must keep the original TOTP usable after the
    // recovery envelope loaded, or a valid code is rejected as unexpected input.
    let fixture = recovery_fixture()?;
    let totp_body = format!(
        r#"{{"id":77,"keyAttributes":{},"token":"{}"}}"#,
        fixture.attributes,
        b64::encode_url_safe(b"fixture-token")
    );
    let attributes = r#"{"attributes":{"srpUserID":"00000000-0000-0000-0000-000000000000","srpSalt":"Zml4dHVyZQ==","memLimit":67108864,"opsLimit":2,"kekSalt":"Zml4dHVyZQ==","isEmailMFAEnabled":true}}"#;
    let mut api = MockScript::start(vec![
        ("200 OK", attributes.into()),
        (
            "200 OK",
            r#"{"id":77,"twoFactorSessionID":"fixture-2fa-session"}"#.into(),
        ),
        ("200 OK", r#"{"encryptedSecret":"","secretDecryptionNonce":""}"#.into()),
        ("200 OK", totp_body),
    ])?;
    let client = client(api.address);
    let (mut flow, _) = LoginFlow::prepare(&client, "fixture@example.com".into()).await?;
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::SecondFactor { totp: true, .. }
    ));
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(Box::new(flow.snapshot())),
        crate::AuthCommand::StartTwoFactorRecovery(crate::auth::TwoFactorType::Totp),
    )
    .await?;
    let super::Output::Answer(crate::auth_execution::Answer::Challenge(
        crate::auth::AuthState::TwoFactorRecoveryReady { .. },
        flow,
    )) = output
    else {
        panic!("the recovery start must hold the challenge");
    };
    let output = super::execute(
        &client,
        crate::auth_execution::FlowState::Ready(flow),
        crate::AuthCommand::Code(Zeroizing::new("123456".into())),
    )
    .await?;
    assert!(
        matches!(
            output,
            super::Output::Answer(crate::auth_execution::Answer::Challenge(
                crate::auth::AuthState::Password,
                _
            ))
        ),
        "a valid TOTP after Go back must complete the second factor"
    );
    let requests = api.requests();
    assert!(
        requests
            .last()
            .is_some_and(|(line, _)| line.starts_with("POST /users/two-factor/verify")),
        "{requests:?}"
    );
    api.finish()?;
    Ok(())
}
