//! `LoginView` editor and buffer resync pins: `Retry` never wipes the typed
//! email, plain `Back` on `Email` keeps unsubmitted typing, and a digit-less
//! paste never wipes the OTP buffer. Split from `view.rs` by capability (the
//! 800-line file cap).

#![forbid(unsafe_code)]

use ente_feature_auth::{
    AuthEffect, AuthErrorKind, AuthEvent, AuthState, CodeValidity, EmailField, FlowPurpose, FormSnapshot, LoginView,
    ResendPhase,
};

fn email_view(text: &str) -> LoginView {
    LoginView::email(text)
}

fn code_view(resend: ResendPhase) -> LoginView {
    LoginView::new(AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend,
        wrong: 0,
    })
}

fn failed_over(snapshot: FormSnapshot, error: ente_feature_auth::AuthError) -> LoginView {
    LoginView::new(AuthState::Failed {
        error,
        return_to: Box::new(snapshot),
    })
}

#[test]
fn retry_from_an_empty_email_snapshot_keeps_the_editor_text() {
    // `Failed{Transient, return_to: Email(empty)}` restores an empty snapshot
    // on `Retry`; the editor must keep the typed address through it. Wiping
    // there shows a blank disabled field on the busy screen while the typed
    // address is sent, and a following retryable failure leaves the address
    // invisible while the next Login sends empty.
    let mut view = failed_over(
        FormSnapshot::Email(EmailField::empty()),
        ente_feature_auth::AuthError::new(AuthErrorKind::Transient),
    );
    view.email_edit_mut().replace_text("user@example.com");
    assert_eq!(
        view.primary_events(),
        vec![
            AuthEvent::Retry,
            AuthEvent::EditEmail("user@example.com".into()),
            AuthEvent::SubmitEmail,
        ]
    );
    let events = view.primary_events();
    let effects = view.dispatch_all(events);
    assert!(matches!(view.auth(), AuthState::Busy { .. }), "{:?}", view.auth());
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            AuthEffect::SendLoginStart { email, .. } if email == "user@example.com"
        )),
        "{effects:?}"
    );
    assert_eq!(view.email_edit().text, "user@example.com");
}

#[test]
fn repeated_retry_over_an_empty_email_snapshot_goes_quiet() {
    // Regression scan: hammering `Retry` restores the empty email once and
    // then stays quiet — no effects, no timers, nothing re-armed.
    let mut view = failed_over(
        FormSnapshot::Email(EmailField::empty()),
        ente_feature_auth::AuthError::new(AuthErrorKind::Transient),
    );
    view.email_edit_mut().replace_text("user@example.com");
    let mut total = 0;
    for _ in 0..1000 {
        total += view.dispatch_all(vec![AuthEvent::Retry]).len();
    }
    assert!(matches!(view.auth(), AuthState::Email(_)), "{:?}", view.auth());
    // The first `Retry` restores the form (`Focus`); the remaining 999 are
    // no-ops on `Email`.
    assert_eq!(total, 1, "repeated Retry must go quiet after the first step");
    assert_eq!(view.email_edit().text, "user@example.com");
}

#[test]
fn back_on_email_keeps_unsubmitted_typing() {
    // Plain Esc (`Back`) on `Email` is ignored by the machine, and the reset
    // only fires for `Back` out of another state (and `Restart`), so
    // unsubmitted typing survives.
    let mut view = email_view("");
    view.email_edit_mut().replace_text("user@example.com");
    let _ = view.dispatch_all(vec![view.back_event()]);
    assert!(matches!(view.auth(), AuthState::Email(_)), "{:?}", view.auth());
    assert_eq!(view.email_edit().text, "user@example.com");
}

#[test]
fn paste_without_digits_keeps_the_buffer() {
    // A paste with no digits is rejected like the official whole-paste
    // rejection (`OTPField.tsx:150-169` returns when any character is not a
    // digit): `123` + paste `hello` stays `123`, emits nothing, moves no
    // focus, and leaves an armed `Required` alone — no edit happened.
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123");
    let _ = view.primary_events();
    assert_eq!(view.code_hint(), CodeValidity::Incomplete);
    for _ in 0..1000 {
        let (events, focus) = view.paste("hello");
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(focus, None);
    }
    assert_eq!(view.code().expose(), "123");
    assert_eq!(view.code_hint(), CodeValidity::Incomplete);
}
