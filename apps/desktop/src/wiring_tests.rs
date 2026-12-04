//! End-to-end wiring over the real app runtime and the real engine.
//!
//! The accounts API is the in-process loopback mock (`mock_accounts.rs`); no test logs in to
//! the Ente service. Waiting is a bounded integration spin on the headless runtime (the
//! engine and HTTP run on their own threads); deadline arbitration itself is pinned with the
//! controlled clock in `crates/ente-sync`.

use super::*;
use crate::startup::{app_with_engine, app_with_engine_wake};
use rune::{Env, Runtime};

const EMAIL: &str = "fixture@example.com";
const CODE: &str = "123456";
const PASSWORD: &str = "hunter2-wiring-sentinel";

/// A keyring that always fails like a headless machine, so the engine takes its durable
/// plaintext test fallback. Every operation fails (not just the first), because
/// `reserve_generation` reads the entry before a save writes it. The real OS keyring is
/// never touched.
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

fn config(dir: &std::path::Path, endpoint: String) -> Config {
    Config {
        endpoint,
        data_dir: dir.join("data"),
        cache_dir: dir.join("cache"),
        thumbnail_cache_bytes: 1024 * 1024,
        plaintext_session_fallback: true,
    }
}

fn runtime(config: Config) -> Runtime<State> {
    let mut rt = app_with_engine(&Options::default(), config).headless_runtime(
        space::WINDOW,
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.frame(0.0);
    rt
}

/// Bounded integration wait: the real engine and loopback server run on their own threads.
fn wait_until(rt: &mut Runtime<State>, what: &str, ready: impl Fn(&State) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        rt.frame(1.0 / 60.0);
        if ready(&rt.state) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}; auth={:?}; boot={}",
            rt.state.auth.auth(),
            match &rt.state.boot {
                BootState::Starting => "starting",
                BootState::Launching => "launching",
                BootState::Resuming(_) => "resuming",
                BootState::Ready(_) => "ready",
                BootState::Failed(_) => "failed",
                BootState::Unavailable => "unavailable",
                BootState::Fixture => "fixture",
            }
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Join the test engine before its profile lock is reused.
fn shutdown_engine(state: &mut State) {
    let boot = std::mem::replace(&mut state.boot, BootState::Fixture);
    match boot {
        BootState::Resuming(engine) | BootState::Ready(engine) | BootState::Failed(engine) => {
            let _ = engine.shutdown();
        }
        BootState::Starting | BootState::Launching | BootState::Unavailable | BootState::Fixture => {}
    }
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

/// Wait on the engine's own waker notification; the timeout is only a stalled-worker watchdog.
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

fn click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} missing"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn sign_in(rt: &mut Runtime<State>) {
    wait_until(rt, "email screen", |s| matches!(s.auth.auth(), AuthState::Email(_)));
    assert!(rt.find("auth-email-screen").is_some());
    rt.state.auth.email_edit_mut().replace_text(EMAIL);
    click(rt, "auth-primary");

    wait_until(rt, "code screen", |s| {
        matches!(s.auth.auth(), AuthState::EmailCode { .. })
    });
    assert!(rt.find("auth-code-screen").is_some());
    // Partial input is exposed as six labelled boxes in the accessibility tree.
    rt.state.auth.set_code("123");
    rt.frame(2.0 / 60.0);
    let tree = format!("{:?}", rt.accessibility_json());
    assert!(
        tree.contains("Verification code digit 1 of 6"),
        "partial OTP boxes missing from a11y: {tree}"
    );
    rt.state.auth.set_code(CODE);
    click(rt, "auth-primary");

    wait_until(rt, "password screen", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    assert!(rt.find("auth-password-screen").is_some());
    // The submitted code never lingers in the view or the accessibility tree.
    assert!(rt.state.auth.code().is_empty());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        !texts.iter().any(|t| t.contains(CODE)),
        "code leaked to a11y: {texts:?}"
    );

    rt.state.auth.set_password(PASSWORD);
    click(rt, "auth-primary");
    wait_until(rt, "signed in", |s| matches!(s.auth.auth(), AuthState::SignedIn(_)));
    assert_eq!(rt.state.root(), Root::Main);
    assert!(rt.find("auth-card").is_none());
    assert!(rt.find("root").is_some());
    // The submit moved the password into the command and wiped the editor.
    assert!(rt.state.auth.password_edit().text.is_empty());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        !texts.iter().any(|t| t.contains(PASSWORD)),
        "password leaked to a11y: {texts:?}"
    );
}

#[test]
fn the_engine_launches_only_after_a_drawn_frame() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), "https://test.invalid".into()));
    assert!(
        matches!(rt.state.boot, BootState::Starting),
        "a poll must not start the engine before a presented frame"
    );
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
    shutdown_engine(&mut rt.state);
}

#[test]
fn boot_email_code_password_signs_in_and_shows_the_gallery() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let mut rt = runtime(config(dir.path(), api.endpoint()));
    sign_in(&mut rt);

    {
        let requests = api.requests.lock().unwrap();
        assert!(
            requests[0].starts_with("GET /users/srp/attributes?email="),
            "{requests:?}"
        );
        assert!(requests[1].starts_with("POST /users/ott "), "{requests:?}");
        assert!(requests[2].starts_with("POST /users/verify-email "), "{requests:?}");
        assert!(
            requests.iter().any(|r| r.starts_with("POST /users/srp/setup ")),
            "login continues after the rejected SRP enrolment: {requests:?}"
        );
    }

    // The shell now shows the gallery: an empty flush against sync routes the mock does not
    // serve is the visible gallery failure, never the auth card.
    wait_until(&mut rt, "gallery after sign-in", |s| {
        matches!(s.gallery.screen(), ente_feature_gallery::Screen::Failed { .. })
    });
    assert!(rt.find("gallery-message").is_some());
    shutdown_engine(&mut rt.state);
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn a_stored_session_boots_straight_to_the_gallery() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let config = config(dir.path(), api.endpoint());
    let mut first = runtime(config.clone());
    sign_in(&mut first);
    // Before the engine answers, the auth machine is still Booting (the anti-flash state).
    assert!(matches!(first.state.boot, BootState::Ready(_)));
    shutdown_engine(&mut first.state);
    drop(first);

    let mut second = runtime(config);
    wait_until(&mut second, "resumed gallery", |s| {
        matches!(
            s.auth.auth(),
            AuthState::SignedIn(session) if session.resumed && session.user_id == 77
        )
    });
    assert_eq!(second.state.root(), Root::Main);
    assert!(
        second.find("auth-card").is_none(),
        "resume must not flash the login card"
    );
    assert!(matches!(
        second.state.auth.auth(),
        AuthState::SignedIn(session) if session.storage == Some(ente_sync::CredentialStorage::PlaintextFile)
    ));
    shutdown_engine(&mut second.state);
    drop(second);
    api.finish().unwrap();
}

#[test]
fn after_sign_in_and_quiet_sync_the_app_requests_zero_frames() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let mut rt = runtime(config(dir.path(), api.endpoint()));
    sign_in(&mut rt);
    wait_until(&mut rt, "quiet gallery", |s| {
        matches!(s.gallery.screen(), ente_feature_gallery::Screen::Failed { .. })
    });
    // Drain the answer's redraw and any half-frame, then idle.
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(!rt.frame(1.0 / 60.0), "idle frame still ran app work");
    // No auth/resend timer survives sign-in. The only remaining wake is the calendar's
    // next local midnight, which `refresh_calendar` owns; that wake is not a frame request.
    assert!(
        matches!(rt.state.resend, ResendTimer::Idle),
        "a resend cooldown survived sign-in"
    );
    assert!(rt.state.retires.is_empty(), "a passkey retirement stayed queued");
    shutdown_engine(&mut rt.state);
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn a_wrong_code_is_a_typed_incorrect_code_error() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let mut rt = runtime(config(dir.path(), api.endpoint()));
    wait_until(&mut rt, "email screen", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    rt.state.auth.email_edit_mut().replace_text(EMAIL);
    click(&mut rt, "auth-primary");
    wait_until(&mut rt, "code screen", |s| {
        matches!(s.auth.auth(), AuthState::EmailCode { .. })
    });
    rt.state.auth.set_code("000000");
    click(&mut rt, "auth-primary");
    wait_until(&mut rt, "failed code", |s| {
        matches!(s.auth.auth(), AuthState::Failed { .. })
    });
    match rt.state.auth.auth() {
        AuthState::Failed { error, .. } => {
            assert_eq!(error.kind(), ente_feature_auth::AuthErrorKind::IncorrectEmailCode)
        }
        other => panic!("expected typed code failure, got {other:?}"),
    }
    shutdown_engine(&mut rt.state);
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn gallery_loading_scene_is_snapshot_ready_without_an_engine() {
    // The scene is a deterministic fixture skeleton: the shell owns the engine, so the
    // old `Gallery::library`/`Connecting` form never settled and `--settle` timed out.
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
