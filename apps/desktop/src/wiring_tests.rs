//! Boot/resume wiring over the real app runtime and engine.
//!
//! No real service is used: the resume test writes the engine's documented plaintext
//! fixture session, and the fresh-login test proves the slice's explicit terminal answer.

use super::*;
use crate::startup::app_with_engine_wake;
use ente_core::b64;
use ente_feature_auth::{AuthErrorKind, AuthState};
use rune::{Env, Runtime};

fn config(dir: &std::path::Path, endpoint: &str) -> Config {
    Config {
        endpoint: endpoint.into(),
        data_dir: dir.join("data"),
        cache_dir: dir.join("cache"),
        thumbnail_cache_bytes: 1024 * 1024,
        plaintext_session_fallback: true,
    }
}

/// A keyring that always fails like a headless machine, so the engine takes its durable
/// plaintext test fallback. The real OS keyring is never touched.
struct NoKeyring;
struct BrokenCredential;

fn no_keyring() -> keyring::Error {
    keyring::Error::PlatformFailure("test: no OS keyring".into())
}

impl keyring::credential::CredentialBuilderApi for NoKeyring {
    fn build(&self, _target: Option<&str>, _service: &str, _user: &str) -> keyring::Result<Box<keyring::Credential>> {
        Ok(Box::new(BrokenCredential))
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
        Err(no_keyring())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn once_mock_keyring() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        keyring::set_default_credential_builder(Box::new(NoKeyring));
    });
}

fn hex(text: &str) -> String {
    text.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// Write the engine's documented plaintext session layout so resume has a durable session
/// without a login (this slice cannot log in yet).
fn write_fixture_session(config: &Config) {
    use serde_json::json;
    std::fs::create_dir_all(&config.data_dir).unwrap();
    let epoch = "0123456789abcdef0123456789abcdef".to_string();
    let stem = config.data_dir.join(format!("session-{}", hex(&config.endpoint)));
    let session = json!({
        "origin": config.endpoint,
        "user_id": 77,
        "token": b64::encode_url_safe(&[9u8; 32]),
        "master_key": vec![1u8; 32],
        "secret_key": vec![2u8; 32],
        "recovery_key": vec![3u8; 32],
        "generation": 1u64,
        "epoch": epoch,
    });
    std::fs::write(stem.with_extension("json"), session.to_string()).unwrap();
    std::fs::write(
        stem.with_extension("generation"),
        json!({"epoch": epoch, "generation": 1u64}).to_string(),
    )
    .unwrap();
}

fn signal_runtime(config: Config) -> (Runtime<State>, std::sync::mpsc::Receiver<()>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut rt = app_with_engine_wake(&Options::default(), config, tx).headless_runtime(
        space::WINDOW,
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.frame(0.0);
    (rt, rx)
}

/// Wait on the engine's own waker notification: each signal means an event was queued or the
/// boot worker answered, so one frame drains it. `recv_timeout` is a watchdog for a stalled
/// worker, never the synchronization itself.
fn wait_for_signal(
    rt: &mut Runtime<State>,
    wake: &std::sync::mpsc::Receiver<()>,
    what: &str,
    ready: impl Fn(&State) -> bool,
) {
    loop {
        rt.frame(1.0 / 60.0);
        if ready(&rt.state) {
            return;
        }
        wake.recv_timeout(std::time::Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("timed out waiting for {what}; auth={:?}", rt.state.auth.auth()));
    }
}

#[test]
fn the_engine_launches_only_after_a_drawn_frame() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), "https://test.invalid"));
    // The first poll ran inside `frame(0.0)` before the frame was drawn; the presented-frame read
    // has set the signal, but the poll must not have consumed it yet.
    assert!(
        matches!(rt.state.boot, BootState::Starting),
        "a poll must not start the engine before a presented frame"
    );
    // Frame 0 draws the splash; the presented-frame read reports it during a later frame.
    for _ in 0..4 {
        if matches!(rt.state.boot, BootState::Launching) {
            break;
        }
        rt.frame(1.0 / 60.0);
    }
    assert!(
        matches!(rt.state.boot, BootState::Launching),
        "the poll after a presented frame must launch the engine"
    );
    wait_for_signal(&mut rt, &wake, "resume answer", |s| {
        matches!(s.boot, BootState::Ready(_))
    });
    rt.state.shutdown_engine();
}

#[test]
fn a_stored_session_boots_straight_to_the_gallery() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "https://test.invalid");
    write_fixture_session(&config);
    let (mut rt, wake) = signal_runtime(config);
    // The presented-frame read reports the splash on a later frame, then the engine starts.
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
        if !matches!(rt.state.boot, BootState::Starting) {
            break;
        }
    }
    assert!(!matches!(rt.state.boot, BootState::Starting), "engine did not launch");
    wait_for_signal(&mut rt, &wake, "resumed gallery", |s| {
        matches!(
            s.auth.auth(),
            AuthState::SignedIn(session) if session.resumed && session.user_id == 77
        )
    });
    assert_eq!(rt.state.root(), Root::Main);
    assert!(rt.find("auth-card").is_none(), "resume must not flash the login card");
    rt.state.shutdown_engine();
}

#[test]
fn a_fresh_login_submit_terminates_as_unavailable() {
    // Until the interactive slice lands, a submit must leave Busy visible, never wait for a
    // producer that does not exist.
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        rune: vec!["--scene".into(), "auth-email".into(), "--snap".into(), "out.png".into()],
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    let (_, apply_scene) = spec()
        .scenes
        .iter()
        .find(|(name, _)| *name == "auth-email")
        .expect("auth-email scene");
    apply_scene(&mut rt.state);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.state.auth.email_edit_mut().replace_text("fixture@example.com");
    let (x, y) = rt.find("auth-primary").expect("login button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    match rt.state.auth.auth() {
        AuthState::Failed { error, .. } => {
            assert_eq!(error.kind(), AuthErrorKind::Unsupported);
            assert!(!error.retryable());
        }
        other => panic!("a fresh-login submit must terminate as Unsupported, got {other:?}"),
    }
}

#[test]
fn gallery_loading_scene_is_snapshot_ready_without_an_engine() {
    // The scene is a deterministic fixture skeleton: the shell owns the engine, so the old
    // `Gallery::library`/`Connecting` form never settled and `--settle` timed out.
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        fixture: Some(100),
        rune: vec![
            "--scene".into(),
            "gallery-loading".into(),
            "--snap".into(),
            "out.png".into(),
        ],
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    let (_, apply_scene) = spec()
        .scenes
        .iter()
        .find(|(name, _)| *name == "gallery-loading")
        .expect("gallery-loading scene");
    apply_scene(&mut rt.state);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert!(matches!(
        rt.state.gallery.screen(),
        ente_feature_gallery::Screen::Starting
    ));
    assert!(ready(&rt.state), "the loading scene must not wait for an engine");
    assert!(rt.find("gallery-skeleton").is_some());
}
