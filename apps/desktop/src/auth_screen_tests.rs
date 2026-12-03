//! Auth screen behaviour pins: footer links survive errors, incomplete submits
//! show `Required`, pastes submit, and disabled links emit nothing. Each drives
//! the production press/paste/key path through a headless runtime.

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
fn failed_code_screen_keeps_footer_links() {
    // The footer links render in every mode (`VerifyEmailForm.tsx:101-111`):
    // a server error must not hide Resend / Change email.
    let rt = headless_scene_rt("auth-code-error");
    assert!(rt.find("auth-code-screen").is_some());
    assert!(rt.find("auth-error").is_some());
    assert!(rt.find("auth-resend").is_some(), "resend link must survive the error");
    assert!(
        rt.find("auth-change-email").is_some(),
        "change-email link must survive the error"
    );
}

#[test]
fn incomplete_code_submit_shows_required() {
    // Pressing Verify with an incomplete code arms the inline hint through the
    // production press path (`VerifyEmailForm.tsx:32-36` shows `Required`).
    let mut rt = headless_scene_rt("auth-code");
    let (x, y) = rt.find("auth-primary").expect("verify button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::EmailCode { .. }),
        "incomplete submit stays on the code form"
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "Required"), "{texts:?}");
}

#[test]
fn pasting_a_full_code_on_the_auth_screen_submits_it() {
    // Cmd/Ctrl+V reaches the OTP boxes through the card root's `on_paste`
    // (command chords never reach a box's `on_key`); a completing paste
    // auto-submits (`VerifyEmailForm.tsx:47-57`).
    let mut rt = headless_scene_rt("auth-code");
    rt.paste("123456");
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(matches!(
        rt.state.auth.auth(),
        ente_feature_auth::AuthState::Busy { .. }
    ));
}

#[test]
fn failed_change_email_reaches_email_entry_in_one_click() {
    // The production link path: one click on Change email from the failed code
    // screen lands on email entry (not back on the code form).
    let mut rt = headless_scene_rt("auth-code-error");
    let (x, y) = rt.find("auth-change-email").expect("change-email link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
        other => panic!("change-email must return to Email, got {other:?}"),
    }
}

#[test]
fn cooldown_resend_press_does_nothing() {
    // The Sent!/cooldown link is disabled (`resend !== "enable"`): pressing it
    // emits nothing and the cooldown survives.
    let mut rt = headless_scene_rt("auth-code-cooldown");
    let (x, y) = rt.find("auth-resend").expect("resend link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(
        matches!(
            rt.state.auth.auth(),
            ente_feature_auth::AuthState::EmailCode {
                resend: ente_feature_auth::ResendPhase::Cooldown { .. },
                ..
            }
        ),
        "disabled resend must leave the cooldown alone"
    );
}

/// Rendered texts of every element, for asserting hints appear and clear.
/// Elements playing their exit transition are gone for lookups (`find`
/// treats them as gone), so they are excluded too.
fn texts(rt: &rune::Runtime<State>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect()
}

fn press(rt: &mut rune::Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
}

fn type_text(rt: &mut rune::Runtime<State>, field: &str, text: &str) {
    // Focus the field with a click, then type through the production key path.
    let (x, y) = rt.find(field).unwrap_or_else(|| panic!("{field}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    for c in text.chars() {
        rt.key(KeyEvent::from(Key::Text(c.to_string())));
    }
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
}

#[test]
fn empty_submit_then_typing_clears_required() {
    // Submitting the empty email shows `Required`; typing a valid address
    // through the production key path clears it without another submit.
    let mut rt = headless_scene_rt("auth-email");
    press(&mut rt, "auth-primary");
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
    type_text(&mut rt, "auth-email", "user@example.com");
    assert!(
        !texts(&rt).iter().any(|t| t == "Required"),
        "typing must clear Required: {:?}",
        texts(&rt)
    );
}

#[test]
fn back_from_code_scene_keeps_the_typed_email_visible() {
    // The code scenes seed the email editor with the address typed before
    // submit, so an interactive `Back` (Esc) shows the address instead of a
    // blank field.
    let mut rt = headless_scene_rt("auth-code");
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
        other => panic!("Esc on the code screen must return to Email, got {other:?}"),
    }
    assert_eq!(rt.state.auth.email_edit().text, "user@example.com");
    assert!(texts(&rt).iter().any(|t| t == "user@example.com"), "{:?}", texts(&rt));
}

#[test]
fn incomplete_submit_then_digit_clears_required() {
    // Submitting the empty code shows `Required`; typing one digit through
    // the production key path clears it without submitting.
    let mut rt = headless_scene_rt("auth-code");
    press(&mut rt, "auth-primary");
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
    type_text(&mut rt, "auth-code-0", "1");
    assert!(
        !texts(&rt).iter().any(|t| t == "Required"),
        "typing must clear Required: {:?}",
        texts(&rt)
    );
}

#[test]
fn failed_password_screen_keeps_footer_links_and_sign_in_label() {
    // Footer links survive the error (`CredentialsForm.tsx:36-43`); the button
    // keeps `Sign in` with the error under the field.
    let rt = headless_scene_rt("auth-password-error");
    assert!(rt.find("auth-password-screen").is_some());
    assert!(rt.find("auth-error").is_some());
    assert!(rt.find("auth-recover").is_some(), "forgot link must survive the error");
    assert!(
        rt.find("auth-change-email").is_some(),
        "change-email must survive the error"
    );
    assert!(texts(&rt).iter().any(|t| t == "Sign in"), "{:?}", texts(&rt));
}

#[test]
fn empty_password_submit_shows_required() {
    // Pressing Sign in empty arms the inline hint through the production press
    // path (`VerifyMasterPasswordForm.tsx:56-58`).
    let mut rt = headless_scene_rt("auth-password");
    press(&mut rt, "auth-primary");
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
}

#[test]
fn typing_a_password_clears_required() {
    let mut rt = headless_scene_rt("auth-password");
    press(&mut rt, "auth-primary");
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
    type_text(&mut rt, "auth-password", "hunter2");
    assert!(!texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
}

#[test]
fn pasting_into_the_password_field_inserts_it() {
    // Cmd/Ctrl+V reaches the focused password field through the card root's
    // `on_paste`; the buffer holds the pasted text for the next send.
    let mut rt = headless_scene_rt("auth-password");
    let (x, y) = rt.find("auth-password").expect("password field");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.paste("hunter2-hunter2");
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.auth.password().expose(), "hunter2-hunter2");
}

#[test]
fn password_toggle_flips_through_the_production_press() {
    let mut rt = headless_scene_rt("auth-password");
    assert_eq!(rt.state.auth.shown(), ente_feature_auth::PasswordShown::Hidden);
    press(&mut rt, "auth-password-toggle");
    assert_eq!(rt.state.auth.shown(), ente_feature_auth::PasswordShown::Shown);
    press(&mut rt, "auth-password-toggle");
    assert_eq!(rt.state.auth.shown(), ente_feature_auth::PasswordShown::Hidden);
}

#[test]
fn failed_password_change_email_reaches_email_entry() {
    let mut rt = headless_scene_rt("auth-password-error");
    press(&mut rt, "auth-change-email");
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
        other => panic!("change-email must return to Email, got {other:?}"),
    }
}
