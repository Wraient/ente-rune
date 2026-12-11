//! Password verification against a loopback session-validity mock (fixture
//! only): real key attributes generated for a known password, served over
//! HTTP. No credential leaves the test.
use super::*;
use crate::{Event, Events, session::Client};
use ente_accounts::auth::{KeyDerivationStrength, generate_keys_with_strength};
use ente_core::{
    Session,
    crypto::{Key, SecretKey},
    http::{Api, ApiConfig, Http},
};
use serde_json::json;
use std::{
    collections::VecDeque,
    io::{Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use zeroize::Zeroizing;

struct ValidityMock {
    origin: String,
    hits: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
}

impl ValidityMock {
    fn start(status: u16, body: String) -> anyhow::Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let origin = format!("http://{}", listener.local_addr()?);
        let hits = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_hits, thread_stop) = (hits.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("account-loopback".into())
            .spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            stream.set_nonblocking(false)?;
                            stream.set_read_timeout(Some(Duration::from_secs(10)))?;
                            stream.set_write_timeout(Some(Duration::from_secs(10)))?;
                            let mut head = Vec::new();
                            let mut byte = [0u8; 1];
                            while !head.ends_with(b"\r\n\r\n") && head.len() <= 64 * 1024 {
                                if stream.read(&mut byte)? == 0 {
                                    break;
                                }
                                head.push(byte[0]);
                            }
                            let first = String::from_utf8_lossy(&head);
                            let path = first.lines().next().unwrap_or_default().to_owned();
                            crate::lock(&thread_hits).push(path);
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
            hits,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for ValidityMock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn test_events() -> Events {
    Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| ()),
        drained: Arc::new(tokio::sync::Notify::new()),
    }
}

fn client(origin: &str) -> anyhow::Result<Arc<Client>> {
    Ok(Arc::new(Client {
        session: Session::new(
            ApiConfig::new(origin.into()),
            7,
            Key::generate(),
            Key::generate(),
            SecretKey::try_from_slice(&[4; 32])?,
        )?,
        thumbnails: Api::new(Http::new()?, ApiConfig::new(origin.into())),
        production: false,
        token: ente_core::crypto::SecretString::new("test-token".into()),
    }))
}

fn verified(events: &Events) -> Vec<(u64, bool)> {
    let mut answers = Vec::new();
    crate::lock(&events.queue).retain(|event| {
        if let Event::PasswordVerified { attempt, ok } = event {
            answers.push((*attempt, *ok));
        }
        false
    });
    answers
}

fn verify(attempt: u64, password: &str) -> AccountRequest {
    AccountRequest::VerifyPassword {
        attempt,
        password: Zeroizing::new(password.into()),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn right_password_verifies_and_wrong_password_does_not() -> anyhow::Result<()> {
    let generated = generate_keys_with_strength("correct-horse-battery", KeyDerivationStrength::Interactive)
        .map_err(anyhow::Error::from)?;
    let body = json!({
        "hasSetKeys": true,
        "keyAttributes": serde_json::to_value(&generated.key_attributes)?,
    })
    .to_string();
    let mock = ValidityMock::start(200, body)?;
    let events = test_events();
    let request = verify(3, "correct-horse-battery");
    assert!(
        !format!("{request:?}").contains("correct-horse"),
        "the password never reaches Debug output"
    );
    handle(Some(client(&mock.origin)?), &events, request).await;
    assert_eq!(
        verified(&events),
        vec![(3, true)],
        "the right password decrypts the stored key"
    );
    handle(Some(client(&mock.origin)?), &events, verify(4, "wrong-password")).await;
    assert_eq!(
        verified(&events),
        vec![(4, false)],
        "a wrong password cannot decrypt it"
    );
    assert_eq!(
        crate::lock(&mock.hits).len(),
        2,
        "each answer fetched session-validity once"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn verify_fails_closed_without_a_session_or_on_a_server_error() -> anyhow::Result<()> {
    let mock = ValidityMock::start(500, "{}".into())?;
    let events = test_events();
    handle(Some(client(&mock.origin)?), &events, verify(5, "any-password")).await;
    assert_eq!(verified(&events), vec![(5, false)], "a server error never verifies");
    handle(None, &events, verify(6, "any-password")).await;
    assert_eq!(verified(&events), vec![(6, false)], "signed out never verifies");
    assert_eq!(
        crate::lock(&mock.hits).len(),
        1,
        "the signed-out answer made no request"
    );
    Ok(())
}
