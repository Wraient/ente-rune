//! Account-recovery screen behaviour pins: every control renders in every state,
//! footer links navigate, the help dialog opens from the live and failed forms,
//! and long keys scroll inside the fixed box. Split from `auth_screen_tests.rs` by
//! capability (the 800-line file cap). Each drives the production press/type path
//! through a headless runtime.

use super::auth_screen_tests::{headless_scene_rt, press, type_text};

#[test]
fn forgot_password_starts_account_recovery() {
    // Forgot password now sends a real `StartAccountRecovery` command (#99):
    // the press leaves the password screen for `Busy`, and the scene/headless
    // mode (no engine) settles the attempt terminally instead of staying busy
    // (issue #28 wiring contract). The password form is kept so the user can
    // retry; the email is never reset.
    let mut rt = headless_scene_rt("auth-password");
    let (x, y) = rt.find("auth-recover").expect("forgot-password link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), ente_feature_auth::AuthErrorKind::Transient);
            assert!(error.retryable());
            assert!(matches!(
                return_to.as_ref(),
                ente_feature_auth::FormSnapshot::Password { email }
                    if email == "user@example.com"
            ));
        }
        other => panic!("forgot password must settle terminally in scene mode, got {other:?}"),
    }
    assert!(rt.find("auth-password-screen").is_some(), "the password form must stay");
    assert!(rt.find("auth-email-screen").is_none(), "the email must not reset");
    // The restored form is usable: pressing Sign in returns to Password (Retry) rather
    // than silently doing nothing or restarting at email.
    let (x, y) = rt.find("auth-primary").expect("password Sign in button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(matches!(
        rt.state.auth.auth(),
        ente_feature_auth::AuthState::Password { .. }
    ));
}

/// Rendered texts of every element, for asserting hints appear and clear.
/// Elements playing their exit transition are gone for lookups (`find`
#[test]
fn recovery_screen_shows_every_control() {
    // Every official control exists on the live form (`RecoveryForm.tsx:84-172`):
    // title, subtitle, labelled textarea with placeholder, Recover button and
    // both footer links. No placeholder screen (checklist #7).
    let rt = headless_scene_rt("auth-recover");
    assert!(rt.find("auth-recover-screen").is_some());
    assert!(rt.find("auth-placeholder").is_none(), "no developer placeholder");
    assert!(rt.find("auth-primary").is_some(), "Recover button");
    assert!(rt.find("auth-recovery-help").is_some(), "No recovery key? link");
    assert!(rt.find("auth-recovery-back").is_some(), "Go back link");
    assert!(rt.find("auth-recovery").is_some(), "recovery textarea");
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    for copy in [
        "Recover account",
        "Enter the recovery key you saved when you created your account.",
        "Recovery key",
        "Recover",
        "No recovery key?",
        "Go back",
    ] {
        assert!(shown.iter().any(|t| t == copy), "missing {copy:?}: {shown:?}");
    }
    // The empty textarea carries the official placeholder instead of a value
    // (visible in the `auth-recover` snapshot; the placeholder is not element
    // text in the accessibility tree, so the render pins it).
    assert!(shown.iter().all(|t| !t.contains("abandon")), "{shown:?}");
}

#[test]
fn recovery_screen_busy_error_and_empty_states_render() {
    // UI parity in every state (checklist #7): busy, error and empty screens
    // keep every control instead of hiding links behind progress.
    for scene in ["auth-recover-busy", "auth-recover-error", "auth-recover-empty"] {
        let rt = headless_scene_rt(scene);
        assert!(rt.find("auth-recover-screen").is_some(), "{scene}");
        assert!(
            rt.find("auth-placeholder").is_none(),
            "{scene}: no developer placeholder"
        );
        assert!(rt.find("auth-primary").is_some(), "{scene}: Recover button stays");
        assert!(rt.find("auth-recovery-help").is_some(), "{scene}: help link stays");
        assert!(rt.find("auth-recovery-back").is_some(), "{scene}: back link stays");
    }
    let rt = headless_scene_rt("auth-recover-error");
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        shown.iter().any(|t| t == "Incorrect recovery key"),
        "the field error must show under the textarea: {shown:?}"
    );
    // The wrong key stays for correction; a fixture 24-word key wraps the box.
    assert!(shown.iter().any(|t| t.contains("abandon")), "{shown:?}");
}

#[test]
fn recovery_help_dialog_dismisses_to_the_form() {
    // The Sorry dialog (`RecoverAccountForm.tsx:26-61`) renders as a modal page
    // with its copy and a single OK; dismissing restores the recovery form.
    let mut rt = headless_scene_rt("auth-recover-help");
    assert!(rt.find("auth-recovery-help").is_some());
    assert!(rt.find("auth-recover-screen").is_none(), "the dialog replaces the form");
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().any(|t| t == "Sorry"), "{shown:?}");
    assert!(shown.iter().any(|t| t.contains("cannot be decrypted")), "{shown:?}");
    let (x, y) = rt.find("auth-recovery-help-ok").expect("OK button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Recovery { .. }),
        "OK must dismiss back to the recovery form"
    );
    assert!(rt.find("auth-recover-screen").is_some());
}

#[test]
fn recovery_footer_links_navigate() {
    // Production paths: `Go back` is `router.back()` (`recover.tsx:81`) and
    // `No recovery key?` opens the Sorry dialog (`RecoveryForm.tsx:23-62`).
    let mut rt = headless_scene_rt("auth-recover");
    let (x, y) = rt.find("auth-recovery-back").expect("Go back link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Password { .. }),
        "Go back must restore the password form"
    );
    let mut rt = headless_scene_rt("auth-recover");
    let (x, y) = rt.find("auth-recovery-help").expect("No recovery key? link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::RecoveryHelp { .. }),
        "the help link must open the dialog"
    );
    assert!(rt.find("auth-recovery-help").is_some());
}

#[test]
fn recovery_empty_submit_shows_required() {
    // Pressing Recover with an empty key arms the inline `Required` through the
    // production press path (`RecoveryForm.tsx:80-93` sets the field error).
    let mut rt = headless_scene_rt("auth-recover");
    let (x, y) = rt.find("auth-primary").expect("Recover button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Recovery { .. }),
        "empty submit stays on the recovery form"
    );
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().any(|t| t == "Required"), "{shown:?}");
}

#[test]
fn recovery_long_key_scrolls_inside_the_fixed_box() {
    // A key longer than the 5-row box must scroll inside it instead of pushing
    // the form down (round-1 review): the input is content-sized so the scroll
    // range covers every laid-out line, while the viewport box stays fixed.
    let mut rt = headless_scene_rt("auth-recover");
    let (_, before_y) = rt.find("auth-primary").expect("Recover button");
    // Ten wrapped lines: spaces wrap like a pasted key; newlines would submit.
    let long_key = "abandon ".repeat(48);
    type_text(&mut rt, "auth-recovery", &long_key);
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        shown.iter().any(|t| t.contains("abandon abandon")),
        "the whole key must reach the buffer: {shown:?}"
    );
    let elements = rt.elements();
    let rect = |key: &str| {
        elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} missing"))
            .rect
    };
    // The viewport box keeps the official 112 px; the content-sized input
    // grows past it, so the excess scrolls instead of pushing the form down.
    assert!(
        (rect("auth-recovery-box")[3] - 112.0).abs() < 1.0,
        "{:?}",
        rect("auth-recovery-box")
    );
    assert!(rect("auth-recovery")[3] > 112.0, "{:?}", rect("auth-recovery"));
    let (_, after_y) = rt.find("auth-primary").expect("Recover button");
    assert!(
        (after_y - before_y).abs() < 1.0,
        "growth must scroll inside the box, not move the form: {before_y} -> {after_y}"
    );
    press(&mut rt, "auth-primary");
    // Scene mode has no engine, so the submit settles terminally instead of
    // staying Busy (issue #28 wiring contract) — which still proves the long
    // buffer submitted through the production press path.
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Failed { .. }),
        "the long key must still submit"
    );
}

#[test]
fn recovery_help_stays_live_after_a_wrong_key() {
    // After `Incorrect recovery key` the `No recovery key?` link must still
    // open the Sorry dialog (round-1 review): the press chains `Retry` first,
    // restoring the form before opening help.
    let mut rt = headless_scene_rt("auth-recover-error");
    let (x, y) = rt.find("auth-recovery-help").expect("No recovery key? link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::RecoveryHelp { .. }),
        "help must open from the failed form"
    );
    assert!(rt.find("auth-recovery-help").is_some());
}

#[test]
fn recovery_submit_keeps_the_key_for_correction() {
    // Production press path (`screen::run` → `dispatch_and_run` →
    // `run_effects`, executing every effect in order): typing a key and
    // pressing Recover must leave the buffer intact — official formik retains
    // the value on a field error (`RecoveryForm.tsx:80-93`), so a correctable
    // `Incorrect recovery key` needs no retyping. Only leaving the form
    // clears the buffer.
    let mut rt = headless_scene_rt("auth-recover");
    type_text(&mut rt, "auth-recovery", "abandon abandon art");
    press(&mut rt, "auth-primary");
    assert_eq!(
        rt.state.auth.recovery_edit().text,
        "abandon abandon art",
        "submit must not wipe the key buffer"
    );
    // Scene/headless mode has no engine, so the submit settles terminally
    // (issue #28 wiring contract); the failed form still holds the key and
    // the primary button chains Retry before the resubmit.
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Failed { .. }),
        "submit must leave Busy terminally in scene mode"
    );
    assert_eq!(rt.state.auth.recovery_edit().text, "abandon abandon art");
    assert_eq!(
        rt.state.auth.primary_events(),
        vec![
            ente_feature_auth::AuthEvent::Retry,
            ente_feature_auth::AuthEvent::SubmitRecovery { non_empty: true }
        ]
    );
}

#[test]
fn two_factor_recovery_screen_uses_the_second_factor_copy() {
    // `two-factor/recover.tsx:108-114` renders `RecoverTwoFactorForm`: same form
    // and footer, its own title and subtitle.
    let rt = headless_scene_rt("auth-recover-2fa");
    assert!(rt.find("auth-recover-screen").is_some());
    assert!(rt.find("auth-placeholder").is_none());
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    for copy in [
        "Recover two-factor",
        "Enter your recovery key to regain access to your account.",
        "Recovery key",
        "Recover",
        "No recovery key?",
        "Go back",
    ] {
        assert!(shown.iter().any(|t| t == copy), "missing {copy:?}: {shown:?}");
    }
    assert!(
        shown.iter().all(|t| t != "Recover account"),
        "the account copy must not leak onto the 2FA form: {shown:?}"
    );
}

#[test]
fn two_factor_recovery_help_shows_contact_support() {
    // `two-factor/recover.tsx:24-73`: `No recovery key?` opens the contact-support
    // dialog (title, support address), and OK dismisses back to the key form.
    let mut rt = headless_scene_rt("auth-recover-2fa-help");
    assert!(rt.find("auth-recovery-help").is_some());
    assert!(rt.find("auth-recover-screen").is_none(), "the dialog replaces the form");
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().any(|t| t == "Contact support"), "{shown:?}");
    assert!(
        shown
            .iter()
            .any(|t| t.contains("support@ente.com") && t.contains("registered email")),
        "{shown:?}"
    );
    assert!(
        shown.iter().all(|t| t != "Sorry"),
        "the account dialog copy must not leak: {shown:?}"
    );
    let (x, y) = rt.find("auth-recovery-help-ok").expect("OK button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(matches!(
        rt.state.auth.auth(),
        ente_feature_auth::AuthState::Recovery {
            kind: ente_feature_auth::RecoveryKind::TwoFactor(_),
            ..
        }
    ));
    assert!(rt.find("auth-recover-screen").is_some());
}
