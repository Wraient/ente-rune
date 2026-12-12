//! End-to-end wiring over the real app runtime and engine.
//!
//! The accounts API is the in-process loopback mock (`mock_accounts_tests`); no test logs in
//! to the Ente service. Boot/resume tests also write the engine's documented plaintext
//! fixture session, so they need no login.

use super::*;

mod album_link_tests;
mod passkey;
mod recovery;
mod totp;

#[path = "auth_change_password_tests.rs"]
mod change_password;

use crate::startup::app_with_engine_wake;
use ente_core::b64;
use ente_feature_auth::{AuthErrorKind, AuthState, ResendPhase};
use ente_sync::{Engine, Event as EngineEvent, Operation};
use rune::{Env, Runtime};

use crate::mock_accounts_tests::{DELETED_KEYRING_USERS, once_mock_keyring};

const EMAIL: &str = "fixture@example.com";
const CODE: &str = "123456";
const PASSWORD: &str = "hunter2-wiring-sentinel";

fn config(dir: &std::path::Path, endpoint: impl Into<String>) -> Config {
    Config {
        endpoint: endpoint.into(),
        data_dir: dir.join("data"),
        cache_dir: dir.join("cache"),
        thumbnail_cache_bytes: 1024 * 1024,
        plaintext_session_fallback: true,
    }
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
/// boot worker answered, so one frame drains it. The 60 s absolute deadline (never reset by a
/// wake) is a watchdog for a stalled worker, never the synchronization itself.
fn wait_for_signal(
    rt: &mut Runtime<State>,
    wake: &std::sync::mpsc::Receiver<()>,
    what: &str,
    ready: impl Fn(&State) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        rt.frame(1.0 / 60.0);
        if ready(&rt.state) {
            return;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            panic!("timed out waiting for {what}; auth={:?}", rt.state.auth.auth());
        }
        // A continuous stream of wakes must not extend the absolute watchdog.
        if wake.recv_timeout(remaining).is_err() {
            panic!("timed out waiting for {what}; auth={:?}", rt.state.auth.auth());
        }
    }
}

fn click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} missing"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn sign_in(rt: &mut Runtime<State>, wake: &std::sync::mpsc::Receiver<()>) {
    wait_for_signal(rt, wake, "email screen", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    assert!(rt.find("auth-email-screen").is_some());
    rt.state.auth.email_edit_mut().replace_text(EMAIL);
    click(rt, "auth-primary");

    wait_for_signal(rt, wake, "code screen", |s| {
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

    wait_for_signal(rt, wake, "password screen", |s| {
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
    wait_for_signal(rt, wake, "signed in", |s| {
        matches!(s.auth.auth(), AuthState::SignedIn(_))
    });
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
fn a_start_failure_shows_the_boot_failed_screen() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    // A file where the profile directory must be: `Engine::start` fails before any engine
    // exists. The failure path must leave the boot splash, not hang in `Launching`.
    std::fs::write(dir.path().join("data"), b"not a directory").unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), "https://test.invalid"));
    wait_for_signal(&mut rt, &wake, "boot failure", |s| {
        matches!(s.auth.auth(), AuthState::BootFailed { .. })
    });
    match rt.state.auth.auth() {
        AuthState::BootFailed { error } => assert_eq!(error.kind(), AuthErrorKind::EngineFatal),
        other => panic!("expected the boot failure screen, got {other:?}"),
    }
    assert!(matches!(rt.state.boot, BootState::Unavailable));
    assert!(
        rt.find("auth-boot-failed").is_some(),
        "BootFailed must render real error copy, not the later-PR placeholder"
    );
    rt.state.shutdown_engine();
}

#[test]
fn a_second_instance_shows_its_own_boot_failure_copy() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "https://test.invalid");
    // Hold the profile lock the way a first app instance would.
    let first = Engine::start(config.clone(), std::sync::Arc::new(|| {})).expect("first engine");
    let (mut rt, wake) = signal_runtime(config);
    wait_for_signal(&mut rt, &wake, "second-instance boot failure", |s| {
        matches!(s.auth.auth(), AuthState::BootFailed { .. })
    });
    match rt.state.auth.auth() {
        AuthState::BootFailed { error } => assert_eq!(error.kind(), AuthErrorKind::AlreadyRunning),
        other => panic!("expected the second-instance boot failure, got {other:?}"),
    }
    assert!(rt.find("auth-boot-failed").is_some());
    rt.state.shutdown_engine();
    first.shutdown().expect("first engine stop");
}

#[test]
fn a_worker_lost_after_boot_is_a_terminal_boot_failure() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), "https://test.invalid"));
    wait_for_signal(&mut rt, &wake, "email screen", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    assert!(matches!(rt.state.boot, BootState::Ready(_)));
    rt.state.test_event = Some(EngineEvent::Error {
        operation: Operation::Engine,
        message: "worker exited".into(),
    });
    rt.frame(1.0 / 60.0);
    assert!(
        matches!(rt.state.boot, BootState::Failed(_)),
        "the boot machine must keep the dead handle for a later restart"
    );
    match rt.state.auth.auth() {
        AuthState::BootFailed { error } => assert_eq!(error.kind(), AuthErrorKind::EngineFatal),
        other => panic!("expected the terminal boot failure, got {other:?}"),
    }
    assert!(rt.find("auth-boot-failed").is_some());
    rt.state.shutdown_engine();
}

#[test]
fn a_failed_boot_restarts_the_engine_from_the_real_button() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("data");
    std::fs::write(&blocker, b"not a directory").unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), "https://test.invalid"));
    wait_for_signal(&mut rt, &wake, "boot failure", |s| {
        matches!(s.auth.auth(), AuthState::BootFailed { .. })
    });
    // Clear the obstruction, then press the screen's Try again (RestartEngine).
    std::fs::remove_file(&blocker).unwrap();
    let (x, y) = rt.find("auth-restart").expect("boot-failure restart button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    wait_for_signal(&mut rt, &wake, "email after restart", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    assert!(matches!(rt.state.boot, BootState::Ready(_)));
    assert!(rt.find("auth-email-screen").is_some());
    rt.state.shutdown_engine();
}

#[test]
fn resend_runs_through_the_engine_and_arms_the_shell_timer() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    wait_for_signal(&mut rt, &wake, "email screen", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    rt.state.auth.email_edit_mut().replace_text(EMAIL);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "code screen", |s| {
        matches!(s.auth.auth(), AuthState::EmailCode { .. })
    });
    click(&mut rt, "auth-resend");
    wait_for_signal(&mut rt, &wake, "resend cooldown", |s| {
        matches!(
            s.auth.auth(),
            AuthState::EmailCode {
                resend: ResendPhase::Cooldown { .. },
                ..
            }
        )
    });
    assert!(
        matches!(rt.state.resend, ResendTimer::Armed { .. }),
        "the answer must arm the one-shot shell cooldown"
    );
    assert!(
        api.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.starts_with("POST /users/ott "))
            .count()
            >= 2,
        "the resend must reach the engine"
    );
    // Only the cooldown's own requested wake advances the runtime; no extra frames and no
    // wall-clock sleeps. The deadline must be the 3 s shell timer, not an unrelated wake.
    let armed_at = rt.clock;
    let due = rt.wake_deadline().expect("the armed cooldown must request a wake");
    assert!(
        due > armed_at && due - armed_at <= 3.1,
        "the cooldown requested {due} from {armed_at}, not its 3 s deadline"
    );
    rt.frame(due - armed_at);
    assert!(
        matches!(
            rt.state.auth.auth(),
            AuthState::EmailCode {
                resend: ResendPhase::Ready,
                ..
            }
        ),
        "the fired cooldown must re-enable resend: {:?}",
        rt.state.auth.auth()
    );
    assert!(matches!(rt.state.resend, ResendTimer::Idle));
    assert!(!rt.frame(1.0 / 60.0), "idle after the cooldown must request no frame");
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn a_corrupt_session_resumes_to_a_clean_login() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "https://test.invalid");
    write_fixture_session(&config);
    // A present-but-corrupt counter makes the real engine's resume fail loudly
    // (`Operation::Resume`, then `AuthChanged(SignedOut)`). Official
    // `web/packages/base/session-storage.ts:84-88` only warns in this case; the user gets
    // the ordinary login, never a generic failure screen.
    let stem = config.data_dir.join(format!("session-{}", hex(&config.endpoint)));
    std::fs::write(stem.with_extension("generation"), b"{").unwrap();
    let (mut rt, wake) = signal_runtime(config);
    wait_for_signal(&mut rt, &wake, "clean login after resume error", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    assert!(
        matches!(rt.state.boot, BootState::Ready(_)),
        "the SignedOut answer after a resume error must settle the boot machine"
    );
    assert!(rt.find("auth-email-screen").is_some());
    let tree = format!("{:?}", rt.accessibility_json());
    assert!(
        !tree.contains("Something went wrong"),
        "a resume error must not show the generic failure copy: {tree}"
    );
    rt.state.shutdown_engine();
}

#[test]
fn a_hidden_window_starts_the_engine_without_a_presented_frame() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut rt = app_with_engine_wake(&Options::default(), config(dir.path(), "https://test.invalid"), tx)
        .headless_runtime(
            space::WINDOW,
            Env {
                system_dark: true,
                scale: 1.0,
            },
        );
    // Electron syncs while hidden (`desktop/src/main.ts:178-186` @82415edd); a hidden window
    // never presents a frame, so boot must not wait for one.
    rt.set_live_visible(false);
    rt.frame(0.0);
    assert!(
        matches!(rt.state.boot, BootState::Launching),
        "a hidden window must launch the engine from its first poll"
    );
    rt.set_live_visible(true);
    wait_for_signal(&mut rt, &rx, "hidden-window resume answer", |s| {
        matches!(s.boot, BootState::Ready(_))
    });
    rt.state.shutdown_engine();
}

#[test]
fn boot_email_code_password_signs_in_and_shows_the_gallery() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    sign_in(&mut rt, &wake);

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
    wait_for_signal(&mut rt, &wake, "gallery after sign-in", |s| {
        matches!(s.gallery.screen(), ente_feature_gallery::Screen::Failed { .. })
    });
    assert!(rt.find("gallery-message").is_some());
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn a_stored_session_boots_straight_to_the_gallery() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let config = config(dir.path(), api.endpoint());
    let (mut first, first_wake) = signal_runtime(config.clone());
    sign_in(&mut first, &first_wake);
    // Before the engine answers, the auth machine is still Booting (the anti-flash state).
    assert!(matches!(first.state.boot, BootState::Ready(_)));
    first.state.shutdown_engine();
    drop(first);

    let (mut second, second_wake) = signal_runtime(config);
    wait_for_signal(&mut second, &second_wake, "resumed gallery", |s| {
        matches!(
            s.auth.auth(),
            AuthState::SignedIn(session)
                if session.resumed
                    && session.user_id == 77
                    && session.storage == Some(ente_sync::CredentialStorage::PlaintextFile)
        )
    });
    assert_eq!(second.state.root(), Root::Main);
    assert!(
        second.find("auth-card").is_none(),
        "resume must not flash the login card"
    );
    second.state.shutdown_engine();
    drop(second);
    api.finish().unwrap();
}

#[test]
fn after_sign_in_and_quiet_sync_the_app_requests_zero_frames() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    sign_in(&mut rt, &wake);
    wait_for_signal(&mut rt, &wake, "quiet gallery", |s| {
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
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn a_wrong_code_is_a_typed_incorrect_code_error() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    wait_for_signal(&mut rt, &wake, "email screen", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    rt.state.auth.email_edit_mut().replace_text(EMAIL);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "code screen", |s| {
        matches!(s.auth.auth(), AuthState::EmailCode { .. })
    });
    rt.state.auth.set_code("000000");
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "failed code", |s| {
        matches!(s.auth.auth(), AuthState::Failed { .. })
    });
    match rt.state.auth.auth() {
        AuthState::Failed { error, .. } => {
            assert_eq!(error.kind(), ente_feature_auth::AuthErrorKind::IncorrectEmailCode);
        }
        other => panic!("expected typed code failure, got {other:?}"),
    }
    // Codex P2: a wrong code must not discard the login challenge; Retry + a correct
    // code has to reach the password screen without starting over.
    rt.state.auth.set_code(CODE);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "password after retry", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

/// #77: before the splash is presented, boot asks for exactly the next frame (a zero wake),
/// so a window that presents nothing still lets the presented-frame read fire.
#[test]
fn boot_requests_the_next_frame_before_the_splash_is_presented() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let (rt, _wake) = signal_runtime(config(dir.path(), "https://test.invalid"));
    assert!(matches!(rt.state.boot, BootState::Starting));
    let deadline = rt.wake_deadline().expect("boot must ask for the next presented frame");
    assert!(
        deadline <= rt.clock,
        "the follow-up frame must be due now, not later: {deadline} > {}",
        rt.clock
    );
}

/// UI-only transitions do not wake the engine; drive a bounded number of frames.
fn frame_until(rt: &mut Runtime<State>, what: &str, ready: impl Fn(&State) -> bool) {
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
        if ready(&rt.state) {
            return;
        }
    }
    panic!("timed out waiting for {what}; auth={:?}", rt.state.auth.auth());
}

/// A durable `Logout` fence plus an unremovable session path, so startup cleanup fails.
fn write_stuck_logout_fence(config: &Config) -> std::path::PathBuf {
    std::fs::create_dir_all(&config.data_dir).unwrap();
    let stem = config.data_dir.join(format!("session-{}", hex(&config.endpoint)));
    let blocker = stem.with_extension("json");
    std::fs::create_dir_all(&blocker).unwrap();
    std::fs::write(
        config.data_dir.join(format!("signed-out-{}", hex(&config.endpoint))),
        b"",
    )
    .unwrap();
    blocker
}

#[test]
fn logout_from_the_rail_clears_the_session_and_returns_to_login() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let config = config(dir.path(), api.endpoint());
    let probe = config.clone();
    let (mut rt, wake) = signal_runtime(config);
    sign_in(&mut rt, &wake);
    assert_eq!(rt.state.root(), Root::Main);
    click(&mut rt, "account-sign-out");
    frame_until(&mut rt, "logout confirmation", |s| {
        matches!(s.auth.auth(), AuthState::SigningOutConfirm(_))
    });
    assert!(rt.find("auth-signout-dialog").is_some());
    click(&mut rt, "auth-signout-confirm");
    wait_for_signal(&mut rt, &wake, "signed out", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    assert!(rt.find("auth-email-screen").is_some());
    assert_eq!(rt.state.root(), Root::Auth);
    let entries: Vec<_> = std::fs::read_dir(&probe.data_dir)
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let names: Vec<String> = entries
        .iter()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !names
            .iter()
            .any(|name| { name.starts_with("session-") && (name.ends_with(".json") || name.ends_with(".tmp")) }),
        "a session or staging file survived logout: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name.starts_with("signed-out-")),
        "the logout fence or its staging file survived: {names:?}"
    );
    let identity = format!(
        "{}:{}",
        probe.endpoint,
        probe.data_dir.canonicalize().unwrap().display()
    );
    assert!(
        DELETED_KEYRING_USERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|user| user == &identity),
        "logout did not clear this profile's io.ente.rune credential"
    );
    let cache: Vec<String> = std::fs::read_dir(&probe.cache_dir)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .into_iter()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(cache, ["engine.lock"], "logout left cache data behind: {cache:?}");
    let replica = ente_store::Store::open(probe.data_dir.join("replica.sqlite3")).unwrap();
    let counts = replica.counts().unwrap();
    assert_eq!(
        (counts.collections, counts.files, counts.trash),
        (0, 0, 0),
        "the replica survived logout"
    );
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn a_stuck_boot_logout_fence_reaches_the_failure_dialog_and_retries() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "https://test.invalid");
    let blocker = write_stuck_logout_fence(&config);
    let (mut rt, wake) = signal_runtime(config);
    wait_for_signal(&mut rt, &wake, "boot sign-out failure", |s| {
        matches!(s.auth.auth(), AuthState::SignOutFailed)
    });
    assert!(matches!(rt.state.boot, BootState::Ready(_)));
    assert!(rt.find("auth-signout-failed").is_some());
    std::fs::remove_dir(&blocker).unwrap();
    click(&mut rt, "auth-signout-retry");
    wait_for_signal(&mut rt, &wake, "signed out after retry", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    assert!(rt.find("auth-email-screen").is_some());
    rt.state.shutdown_engine();
}

#[test]
fn a_partial_cache_wipe_shows_the_failure_dialog_and_retries() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap();
    let config = config(dir.path(), api.endpoint());
    let probe = config.clone();
    let (mut rt, wake) = signal_runtime(config);
    sign_in(&mut rt, &wake);
    let owner = probe.cache_dir.join("owner-stuck");
    std::fs::create_dir(&owner).unwrap();
    std::fs::write(owner.join("33.jpg"), b"jpeg").unwrap();
    // Replace the cache root with a file: `clear_cache` fails at `private_dir` regardless
    // of the runner's effective UID. Restore it to let the retry finish.
    let kept = probe.cache_dir.with_extension("kept");
    std::fs::rename(&probe.cache_dir, &kept).unwrap();
    std::fs::write(&probe.cache_dir, b"blocked").unwrap();
    click(&mut rt, "account-sign-out");
    frame_until(&mut rt, "logout confirmation", |s| {
        matches!(s.auth.auth(), AuthState::SigningOutConfirm(_))
    });
    click(&mut rt, "auth-signout-confirm");
    wait_for_signal(&mut rt, &wake, "cache-wipe failure", |s| {
        matches!(s.auth.auth(), AuthState::SignOutFailed)
    });
    assert!(rt.find("auth-signout-failed").is_some());
    std::fs::remove_file(&probe.cache_dir).unwrap();
    std::fs::rename(&kept, &probe.cache_dir).unwrap();
    click(&mut rt, "auth-signout-retry");
    wait_for_signal(&mut rt, &wake, "signed out after retry", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    assert!(!owner.exists(), "retry did not finish the cache wipe");
    assert!(rt.find("auth-email-screen").is_some());
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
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

/// Issue #189: regaining window focus pulls while signed in (official
/// `subscribeMainWindowFocus` -> silent `remotePull`,
/// `use-gallery-library.ts:228-233` at rev 82415edd), through the real
/// `App::on_focus` hook into the real engine against the loopback mock:
/// losing focus sends nothing, regaining it issues a collections diff.
/// Coalescing of a focus flurry is the scheduler's (`SyncPhase`), pinned in
/// `ente-sync`'s engine tests.
#[test]
fn window_refocus_pulls_while_signed_in() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let api = mock_accounts_tests::MockAccounts::start_with_empty_library(PASSWORD).unwrap();
    let cfg = config(dir.path(), api.endpoint());
    write_fixture_session(&cfg);
    let (mut rt, wake) = signal_runtime(cfg);
    wait_for_signal(&mut rt, &wake, "gallery live after resume", |s| {
        s.root() == Root::Main && s.gallery.model.feed == ente_feature_gallery::machine::FeedState::Live
    });
    let pulls = |api: &mock_accounts_tests::MockAccounts| {
        api.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.starts_with("GET /collections/v2?"))
            .count()
    };
    let before = pulls(&api);
    assert!(before >= 1, "the initial sync pulled: {before}");

    // Losing focus sends nothing.
    rt.window_focus(false);
    rt.frame(1.0 / 60.0);
    assert_eq!(pulls(&api), before, "focus loss must not pull");

    // Regaining focus pulls again while signed in.
    rt.window_focus(true);
    wait_for_signal(&mut rt, &wake, "focus pull", |_| pulls(&api) > before);
    rt.state.shutdown_engine();
}
