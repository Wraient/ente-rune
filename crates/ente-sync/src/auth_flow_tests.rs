//! In-process loopback mock of the accounts API; never connects to the Ente service.
use super::*;
use ente_accounts::login::{LoginFlow, LoginStep};
use std::io::{BufRead, Read, Write};

fn read_header(reader: &mut impl BufRead) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    Ok(Some(line))
}
#[test]
fn mock_header_eof_is_terminal() {
    assert!(read_header(&mut std::io::Cursor::new(b"")).unwrap().is_none());
    assert_eq!(
        read_header(&mut std::io::Cursor::new(b"\r\n")).unwrap().as_deref(),
        Some("\r\n")
    );
}

struct MockAccounts {
    address: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl MockAccounts {
    fn start() -> Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let thread = std::thread::Builder::new().name("accounts-api-mock".into()).spawn(move || {
            for index in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                if request.starts_with("STOP ") {
                    return;
                }
                let mut length = 0;
                loop {
                    // EOF or read timeout ends an incomplete request, including teardown.
                    let Some(header)=read_header(&mut reader).ok().flatten() else {return;};
                    if header == "\r\n" {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; length]).unwrap();
                lock(&seen).push(request);
                let (status, body) = match index {
                    0 => ("404 Not Found", "{}"),
                    1 => (
                        "200 OK",
                        r#"{"id":77,"passkeySessionID":"fixture-passkey","accountsUrl":"https://accounts.ente.io"}"#,
                    ),
                    2 => ("200 OK", r#"{"id":77}"#),
                    _ => unreachable!(),
                };
                write!(stream,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        })?;
        Ok(Self {
            address,
            requests,
            thread: Some(thread),
        })
    }
    fn finish(&mut self) -> Result<()> {
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| anyhow::anyhow!("mock accounts thread panicked"))?;
        }
        Ok(())
    }
}
impl Drop for MockAccounts {
    fn drop(&mut self) {
        // Wake accept on an early assertion failure, so the fixture cannot leak a thread.
        // The 2s read timeout plus this STOP bounds the join; never panic here so a
        // test failure is not replaced or escalated to an abort during unwinding.
        if self.thread.is_some()
            && let Ok(mut stop) = std::net::TcpStream::connect(self.address)
        {
            let _ = stop.write_all(b"STOP / HTTP/1.1\r\n\r\n");
        }
        if let Some(thread) = self.thread.take() {
            // reason: Drop must not panic; the normal path reports via `finish`.
            let _ = thread.join();
        }
    }
}

#[tokio::test]
async fn queued_deep_link_uses_original_live_challenge_after_poll_expiry() -> Result<()> {
    let mut api = MockAccounts::start()?;
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    runner.client = Arc::new(AccountsClient::new(
        AccountsClientConfig::new("io.ente.rune").with_origin(format!("http://{}", api.address)),
    )?);
    let (mut flow, step) = LoginFlow::prepare(&runner.client, "fixture@example.com".into()).await?;
    assert!(matches!(step, LoginStep::EmailCode));
    assert!(matches!(
        flow.submit_code(&runner.client, "123456").await?,
        LoginStep::SecondFactor { passkey: true, .. }
    ));
    runner.auth = AuthState::SecondFactor {
        totp: false,
        passkey_url: crate::auth::PasskeyUrl::parse(flow.passkey_url(&runner.client, "ente://app/passkeys/finish")?),
    };
    runner.flow = FlowState::Ready(Box::new(flow));
    let clock = FakeClock::new();
    runner.clock = clock.clone();
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let op = gate.clone();
    let barrier = Arc::new(Barrier::default());
    let fence = start(&mut runner, clock.clone(), barrier.clone(), async move {
        op.pass().await;
        Ok(Output::Answer(Answer::Resent))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the operation gate before poll expiry");
    clock.advance();
    tokio::time::timeout(Duration::from_secs(5), finish(&mut runner))
        .await
        .expect("worker finished after poll expiry");
    tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified())
        .await
        .expect("worker finished after poll expiry");
    assert!(
        matches!(drain(&runner).as_slice(),[Event::AuthResult{ticket,outcome:AuthOutcome::PasskeyPollExpired}] if *ticket==fence.ticket)
    );
    // No replacement flow or auth state: use exactly the challenge that survived expiry.
    let next = AuthTicket {
        generation: 1,
        attempt: 2,
    };
    runner
        .command(Command::Auth {
            ticket: next,
            deadline: clock.now() + Duration::from_secs(45),
            command: AuthCommand::PasskeyDeepLink(Zeroizing::new("ente://app/passkeys/finish".into())),
        })
        .await?;
    tokio::time::timeout(Duration::from_secs(5), finish(&mut runner))
        .await
        .expect("deep-link worker finished after poll expiry");
    assert!(
        matches!(drain(&runner).as_slice(),[Event::AuthResult{ticket,outcome:AuthOutcome::Challenge(AuthState::Password)}] if *ticket==next)
    );
    let requests = lock(&api.requests);
    assert_eq!(requests.len(), 3);
    assert!(requests[2].starts_with("GET /users/two-factor/passkeys/get-token?sessionID=fixture-passkey "));
    drop(requests);
    api.finish()?;
    Ok(())
}

/// Scripted loopback accounts API: one connection per `(status, body)` in order.
/// Labels every fixture as a mock; it never connects to the Ente service.
struct MockScript {
    address: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MockScript {
    fn start(script: Vec<(&'static str, String)>) -> Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let thread = std::thread::Builder::new()
            .name("mock-totp-accounts".into())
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
                    reader.read_exact(&mut vec![0; length]).unwrap();
                    lock(&seen).push(request.trim_end().to_string());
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

    fn finish(&mut self) -> Result<()> {
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| anyhow::anyhow!("mock TOTP accounts thread panicked"))?;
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

#[tokio::test]
async fn totp_mock_wrong_code_then_correction_reaches_the_password_screen() -> Result<()> {
    use ente_accounts::auth::{KeyDerivationStrength, generate_keys_with_strength};
    let keys = generate_keys_with_strength("fixture-password", KeyDerivationStrength::Interactive)?;
    let attributes = serde_json::to_string(&keys.key_attributes)?;
    let challenge = format!(r#"{{"id":77,"keyAttributes":{attributes},"twoFactorSessionID":"fixture-2fa-session"}}"#);
    let verified = format!(r#"{{"id":77,"keyAttributes":{attributes}}}"#);
    let mut api = MockScript::start(vec![
        ("404 Not Found", "{}".into()),
        ("200 OK", "{}".into()),
        ("200 OK", challenge),
        ("401 Unauthorized", r#"{"code":"INCORRECT_TOTP"}"#.into()),
        ("200 OK", verified),
    ])?;
    let client =
        AccountsClient::new(AccountsClientConfig::new("io.ente.rune").with_origin(format!("http://{}", api.address)))?;
    let (mut flow, step) = LoginFlow::start(&client, "fixture@example.com".into()).await?;
    assert!(matches!(step, LoginStep::EmailCode));
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::SecondFactor {
            totp: true,
            passkey: false
        }
    ));
    let Err(wrong) = flow.submit_code(&client, "000000").await else {
        panic!("a wrong TOTP code must fail");
    };
    // `vendor/ente/accounts/src/client.rs:428-438`: 401 maps to `IncorrectTotp`.
    assert!(matches!(wrong, ente_accounts::Error::IncorrectTotp), "{wrong:?}");
    // The failed verify left the challenge usable; the corrected code advances.
    assert!(matches!(
        flow.submit_code(&client, "654321").await?,
        LoginStep::Password
    ));
    let requests = lock(&api.requests);
    assert_eq!(requests.len(), 5, "{requests:?}");
    assert!(requests[3].starts_with("POST /users/two-factor/verify "));
    assert!(requests[4].starts_with("POST /users/two-factor/verify "));
    drop(requests);
    api.finish()?;
    Ok(())
}

#[tokio::test]
async fn totp_mock_expired_session_maps_to_second_factor_session_expired() -> Result<()> {
    use ente_accounts::auth::{KeyDerivationStrength, generate_keys_with_strength};
    let keys = generate_keys_with_strength("fixture-password", KeyDerivationStrength::Interactive)?;
    let attributes = serde_json::to_string(&keys.key_attributes)?;
    let challenge = format!(r#"{{"id":77,"keyAttributes":{attributes},"twoFactorSessionID":"fixture-2fa-session"}}"#);
    let mut api = MockScript::start(vec![
        ("404 Not Found", "{}".into()),
        ("200 OK", "{}".into()),
        ("200 OK", challenge),
        ("410 Gone", r#"{"code":"SESSION_EXPIRED"}"#.into()),
    ])?;
    let client =
        AccountsClient::new(AccountsClientConfig::new("io.ente.rune").with_origin(format!("http://{}", api.address)))?;
    let (mut flow, _) = LoginFlow::start(&client, "fixture@example.com".into()).await?;
    assert!(matches!(
        flow.submit_code(&client, "123456").await?,
        LoginStep::SecondFactor { totp: true, .. }
    ));
    let Err(expired) = flow.submit_code(&client, "654321").await else {
        panic!("an expired 2FA session must fail");
    };
    assert!(
        matches!(expired, ente_accounts::Error::SecondFactorSessionExpired),
        "{expired:?}"
    );
    api.finish()?;
    Ok(())
}
