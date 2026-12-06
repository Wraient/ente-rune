//! Sign-out dialog behaviour pins: confirmation, Enter activation, refusal with its
//! return path, progress and failure. Each drives the production press/key path through
//! a headless runtime.

use super::*;
use rune::{Env, Key, KeyEvent};

fn headless_scene_rt(scene: &str) -> rune::Runtime<State> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        rune: vec!["--scene".into(), scene.into(), "--snap".into(), "out.png".into()],
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    let (_, apply_scene) = spec()
        .scenes
        .iter()
        .find(|(name, _)| *name == scene)
        .unwrap_or_else(|| panic!("{scene} scene"));
    apply_scene(&mut rt.state);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt
}

#[test]
fn sign_out_confirmation_cancels_and_confirms_through_the_dialog() {
    let mut rt = headless_scene_rt("auth-signout-confirm");
    assert!(rt.find("auth-signout-dialog").is_some());
    assert_eq!(
        focused_key(&rt).as_deref(),
        Some("auth-signout-confirm"),
        "the official continue button takes the dialog's initial focus"
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts.iter().any(|t| t == "Are you sure you want to logout?"),
        "{texts:?}"
    );
    let expected = match rt.state.auth.auth() {
        ente_feature_auth::AuthState::SigningOutConfirm(session) => *session,
        other => panic!("expected the confirmation state, got {other:?}"),
    };
    // Cancel restores the exact signed-in session (lossless snapshot).
    let (x, y) = rt.find("auth-signout-cancel").expect("cancel button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert_eq!(rt.state.auth.auth(), &ente_feature_auth::AuthState::SignedIn(expected));
    assert_eq!(rt.state.root(), Root::Main);

    // Confirm queues the logout; the fixture has no engine, so the command is not
    // admitted and the still-valid session stays returnable.
    let mut rt = headless_scene_rt("auth-signout-confirm");
    let (x, y) = rt.find("auth-signout-confirm").expect("logout button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(matches!(
        rt.state.auth.auth(),
        ente_feature_auth::AuthState::SignOutNotAdmitted(_)
    ));
    assert!(rt.find("auth-signout-not-admitted").is_some());
}

/// `Return` presses the focused confirmation button, as a native dialog's
/// auto-focused MUI continue button does: both dialog buttons opt into
/// `press_on_return`, so the dialog is fully keyboard-drivable.
#[test]
fn sign_out_confirmation_answers_return_on_the_focused_button() {
    let mut confirm = headless_scene_rt("auth-signout-confirm");
    assert_eq!(
        focused_key(&confirm).as_deref(),
        Some("auth-signout-confirm"),
        "Logout starts focused"
    );
    confirm.key(KeyEvent::from(Key::Enter));
    confirm.frame(2.0 / 60.0);
    confirm.frame(3.0 / 60.0);
    assert!(
        matches!(
            confirm.state.auth.auth(),
            ente_feature_auth::AuthState::SignOutNotAdmitted(_)
        ),
        "Return on Logout must confirm, not leave the dialog open"
    );

    let mut cancel = headless_scene_rt("auth-signout-confirm");
    let expected = match cancel.state.auth.auth() {
        ente_feature_auth::AuthState::SigningOutConfirm(session) => *session,
        other => panic!("expected the confirmation state, got {other:?}"),
    };
    cancel.key(KeyEvent::from(Key::Tab));
    cancel.frame(1.0 / 60.0);
    assert_eq!(
        focused_key(&cancel).as_deref(),
        Some("auth-signout-cancel"),
        "Tab must reach Cancel inside the trapped dialog"
    );
    cancel.key(KeyEvent::from(Key::Enter));
    cancel.frame(1.0 / 60.0);
    assert_eq!(
        cancel.state.auth.auth(),
        &ente_feature_auth::AuthState::SignedIn(expected),
        "Return on Cancel must restore the session"
    );
    assert_eq!(cancel.state.root(), Root::Main);
}

/// A refused first logout never started cleanup: the dialog returns the still-valid
/// session on Escape and offers Try again, unlike the failure dialog.
#[test]
fn sign_out_not_admitted_offers_the_session_back() {
    let mut rt = headless_scene_rt("auth-signout-not-admitted");
    assert!(rt.find("auth-signout-not-admitted").is_some());
    assert_eq!(
        focused_key(&rt).as_deref(),
        Some("auth-signout-keep-signed-in"),
        "the safe action takes the dialog's initial focus"
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts
            .iter()
            .any(|t| t == "Ente couldn't start logging out. Your session is still active."),
        "{texts:?}"
    );
    let expected = match rt.state.auth.auth() {
        ente_feature_auth::AuthState::SignOutNotAdmitted(session) => *session,
        other => panic!("expected the not-admitted state, got {other:?}"),
    };
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert_eq!(
        rt.state.auth.auth(),
        &ente_feature_auth::AuthState::SignedIn(expected),
        "Escape must keep the session that was never asked to log out"
    );
    assert_eq!(rt.state.root(), Root::Main);
}

/// Try again resubmits; the fixture has no engine, so it is refused again and the
/// return path stays available instead of degrading into a failure claim.
#[test]
fn sign_out_not_admitted_retry_resubmits() {
    let mut rt = headless_scene_rt("auth-signout-not-admitted");
    let before = rt.state.auth_logout_requests;
    rt.key(KeyEvent::from(Key::Tab));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        focused_key(&rt).as_deref(),
        Some("auth-signout-not-admitted-retry"),
        "Tab must reach Try again"
    );
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert_eq!(
        rt.state.auth_logout_requests,
        before + 1,
        "Try again must submit a new logout request"
    );
    assert!(matches!(
        rt.state.auth.auth(),
        ente_feature_auth::AuthState::SignOutNotAdmitted(_)
    ));
    assert!(rt.find("auth-signout-not-admitted").is_some());
}

#[test]
fn logout_progress_and_failure_render_their_dialogs() {
    let progress = headless_scene_rt("auth-signing-out");
    assert!(progress.find("auth-signing-out").is_some());
    assert!(progress.find("auth-signout-confirm").is_none());
    assert_eq!(
        focused_key(&progress).as_deref(),
        Some("auth-signing-out"),
        "focus stays inside the non-cancelable progress dialog"
    );
    let failed = headless_scene_rt("auth-signout-failed");
    assert!(failed.find("auth-signout-failed").is_some());
    assert!(failed.find("auth-signout-retry").is_some());
    assert!(
        failed.find("auth-signout-cancel").is_none() && failed.find("auth-signout-keep-signed-in").is_none(),
        "a failure after cleanup may have begun must not offer a return to SignedIn"
    );
    assert_eq!(
        focused_key(&failed).as_deref(),
        Some("auth-signout-retry"),
        "Try again takes the failure dialog's focus"
    );
}

fn focused_key(rt: &rune::Runtime<State>) -> Option<String> {
    rt.elements()
        .into_iter()
        .filter(|element| !element.exiting)
        .find(|element| element.focused)
        .and_then(|element| element.key)
}
