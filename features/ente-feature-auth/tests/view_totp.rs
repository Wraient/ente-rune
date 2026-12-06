//! TOTP view behaviour: six-digit auto-submit, paste, Enter, retained code, and the
//! `Failed`-over-`SecondFactor` retry chain (#65).

#![forbid(unsafe_code)]

use ente_feature_auth::{
    AuthEffect, AuthErrorKind, AuthEvent, AuthState, FlowPurpose, FormSnapshot, LoginView, ServerError,
};
use rune::{Key, KeyEvent};

fn key(key: Key) -> KeyEvent {
    KeyEvent::from(key)
}

fn digit_key(digit: char) -> KeyEvent {
    key(Key::Text(digit.to_string()))
}

fn totp_view() -> LoginView {
    use ente_feature_auth::{SecondFactorMethods, SecondFactorOptions};
    LoginView::new(AuthState::SecondFactor(SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::TotpOnly,
    }))
}

fn totp_failed_view() -> LoginView {
    use ente_feature_auth::SecondFactorOptions;
    let second_factor = FormSnapshot::SecondFactor(SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: ente_feature_auth::SecondFactorMethods::TotpOnly,
    });
    LoginView::new(AuthState::Failed {
        error: ente_feature_auth::AuthError::new(AuthErrorKind::IncorrectTotp),
        return_to: Box::new(second_factor),
    })
}

fn drain(view: &mut LoginView, events: Vec<AuthEvent>) -> Vec<AuthEffect> {
    let pending = view.dispatch_all(events);
    if pending.iter().any(|effect| matches!(effect, AuthEffect::ClearSecrets)) {
        view.clear_secrets();
    }
    pending
}

#[test]
fn totp_sixth_digit_autosubmits_and_keeps_the_code() {
    let mut view = totp_view();
    let mut focus = 0;
    for digit in "12345".chars() {
        let (events, next) = view.code_key(focus, &digit_key(digit));
        assert!(events.is_empty(), "five digits must not submit");
        focus = next;
    }
    let (events, _) = view.code_key(focus, &digit_key('6'));
    assert!(
        matches!(events.as_slice(), [AuthEvent::SubmitCode { is_six_digits: true }]),
        "{events:?}"
    );
    let effects = drain(&mut view, events);
    assert!(!effects.iter().any(|e| matches!(e, AuthEffect::ClearSecrets)));
    assert_eq!(view.code().expose(), "123456", "TOTP keeps its code for correction");
    assert!(matches!(view.auth(), AuthState::Busy { .. }));
}

#[test]
fn totp_paste_autosubmits_and_retains_the_code() {
    let mut view = totp_view();
    let (events, focus) = view.paste("654321");
    assert!(matches!(
        events.as_slice(),
        [AuthEvent::SubmitCode { is_six_digits: true }]
    ));
    assert_eq!(focus, Some(5));
    let effects = drain(&mut view, events);
    assert!(!effects.iter().any(|e| matches!(e, AuthEffect::ClearSecrets)));
    assert_eq!(view.code().expose(), "654321");
}

#[test]
fn totp_paste_after_a_wrong_code_retries_and_resubmits() {
    // The failed form retains a complete code (#65), so the live-screen
    // complete-to-complete guard would drop a correcting paste; it must chain
    // `Retry` and submit the pasted six digits instead.
    let mut view = totp_failed_view();
    view.set_code("000000");
    assert_eq!(view.server_error(), ServerError::Fresh);
    let (events, focus) = view.paste("654321");
    assert_eq!(
        events,
        vec![AuthEvent::Retry, AuthEvent::SubmitCode { is_six_digits: true }]
    );
    assert_eq!(focus, Some(5));
    assert_eq!(view.code().expose(), "654321");
    assert_eq!(view.server_error(), ServerError::Dismissed);
}

#[test]
fn totp_enter_submits_the_typed_code() {
    let mut view = totp_view();
    view.set_code("112233");
    let (events, _) = view.code_key(5, &key(Key::Enter));
    assert!(matches!(
        events.as_slice(),
        [AuthEvent::SubmitCode { is_six_digits: true }]
    ));
}

#[test]
fn totp_failed_primary_retries_and_resubmits_the_retained_code() {
    let mut view = totp_failed_view();
    view.set_code("123456");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::Retry, AuthEvent::SubmitCode { is_six_digits: true }]
    );
}

#[test]
fn totp_incomplete_enter_arms_required_and_redraws() {
    // `TwoFactorForm.tsx:28-32`: Enter on fewer than six digits sets the inline
    // `Required` hint and stays on the form.
    let mut view = totp_view();
    view.set_code("12345");
    let (events, _) = view.code_key(4, &key(Key::Enter));
    assert_eq!(events, vec![AuthEvent::SubmitCode { is_six_digits: false }]);
    let before = view.auth().clone();
    let effects = view.dispatch_all(events);
    assert_eq!(view.auth(), &before);
    assert!(
        effects.is_empty(),
        "the view consumes Redraw; the key callback rebuilds: {effects:?}"
    );
    assert_eq!(view.code_hint(), ente_feature_auth::CodeValidity::Incomplete);

    // The sixth digit clears the hint and auto-submits.
    let (events, _) = view.code_key(5, &digit_key('6'));
    assert!(matches!(
        events.as_slice(),
        [AuthEvent::SubmitCode { is_six_digits: true }]
    ));
    assert_eq!(view.code_hint(), ente_feature_auth::CodeValidity::Unchecked);
}

#[test]
fn totp_failed_screen_edit_dismisses_the_error_without_losing_the_code() {
    let mut view = totp_failed_view();
    view.set_code("123456");
    assert_eq!(view.server_error(), ServerError::Fresh);
    let (events, _) = view.code_key(5, &digit_key('7'));
    assert!(events.is_empty(), "editing a complete buffer does not auto-submit");
    assert_eq!(view.server_error(), ServerError::Dismissed);
    assert_eq!(view.code().expose(), "123457");
}
