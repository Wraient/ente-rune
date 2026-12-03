//! Password view behaviour: submits map to `AuthEvent`s, empty submits arm
//! `Required`, `ClearSecrets` wipes the secure buffer and resets visibility.
//! Typing, caret motion and paste live in Rune's secure `TextEdit`; the view
//! only records their effects through `password_changed` (wired to the field's
//! `on_input_change`), so unit tests drive that hook while headless screen
//! tests drive the production key path.

#![forbid(unsafe_code)]

use ente_feature_auth::{
    AuthEffect, AuthEvent, AuthState, FormSnapshot, LoginView, PasswordShown, PasswordShownEvent, PasswordValidity,
    PasswordValidityEvent, ServerError, ServerErrorEvent, step_password_validity, step_server_error, step_shown,
};

fn password_view() -> LoginView {
    LoginView::new(AuthState::Password {
        email: "user@example.com".into(),
    })
}

fn failed_password_view() -> LoginView {
    LoginView::new(AuthState::Failed {
        error: ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::IncorrectPassword),
        return_to: Box::new(FormSnapshot::Password {
            email: "user@example.com".into(),
        }),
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
fn empty_submit_arms_required_and_edit_clears_it() {
    let mut view = password_view();
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::SubmitPassword { non_empty: false }]
    );
    assert_eq!(view.password_hint(), PasswordValidity::Empty);
    let events = view.primary_events();
    let effects = view.dispatch_all(events);
    assert!(matches!(view.auth(), AuthState::Password { .. }), "{:?}", view.auth());
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendPassword { .. })),
        "{effects:?}"
    );
    // An edit (reported through the field's `on_input_change`) clears the hint.
    view.password_changed();
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
}

#[test]
fn non_empty_submit_sends_and_clears() {
    let mut view = password_view();
    view.set_password("hunter2-hunter2");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::SubmitPassword { non_empty: true }]
    );
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
    let events = view.primary_events();
    let effects = drain(&mut view, events);
    assert!(matches!(view.auth(), AuthState::Busy { .. }), "{:?}", view.auth());
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendPassword { .. })),
        "{effects:?}"
    );
    assert!(view.password_edit().text.is_empty());
    assert_eq!(view.password_edit().anchor, 0);
    assert_eq!(view.password_edit().focus, 0);
}

#[test]
fn sends_read_password_before_clear() {
    let mut view = password_view();
    view.set_password("hunter2-hunter2");
    let pending = view.dispatch(AuthEvent::SubmitPassword { non_empty: true });
    let send = pending
        .iter()
        .position(|effect| matches!(effect, AuthEffect::SendPassword { .. }))
        .unwrap();
    let clear = pending
        .iter()
        .position(|effect| matches!(effect, AuthEffect::ClearSecrets))
        .unwrap();
    assert!(send < clear, "{pending:?}");
    assert_eq!(view.password_edit().text, "hunter2-hunter2");
    view.clear_secrets();
    assert!(view.password_edit().text.is_empty());
}

#[test]
fn clear_secrets_wipes_the_buffer_and_hides() {
    let mut view = password_view();
    let _ = view.primary_events();
    assert_eq!(view.password_hint(), PasswordValidity::Empty);
    view.toggle_password();
    assert_eq!(view.shown(), PasswordShown::Shown);
    assert!(view.password_edit().is_revealed());
    view.set_password("s3cr3t");
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
    // Re-reveal after typing: `ClearSecrets` must hide it again.
    if view.shown() == PasswordShown::Hidden {
        view.toggle_password();
    }
    assert_eq!(view.shown(), PasswordShown::Shown);
    view.clear_secrets();
    assert_eq!(
        view.shown(),
        PasswordShown::Hidden,
        "a revealed password must not stay revealed"
    );
    assert!(!view.password_edit().is_revealed(), "the model must hide too");
    assert!(view.password_edit().text.is_empty());
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
    assert!(view.password_edit().is_secure(), "clearing must keep secure mode");
}

#[test]
fn fixture_password_never_arms_the_hint() {
    let mut view = password_view();
    view.set_password("hunter2");
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
    // The fixture lands the caret at the end, ready to submit.
    assert_eq!(view.password_edit().text, "hunter2");
    assert_eq!(view.password_edit().anchor, view.password_edit().text.len());
    assert_eq!(view.password_edit().focus, view.password_edit().text.len());
}

#[test]
fn password_model_is_secure_and_single_line() {
    let view = password_view();
    assert!(view.password_edit().is_secure());
    assert!(view.password_edit().is_single_line());
}

#[test]
fn toggle_keeps_the_model_reveal_in_sync() {
    let mut view = password_view();
    view.toggle_password();
    assert_eq!(view.shown(), PasswordShown::Shown);
    assert!(view.password_edit().is_revealed());
    view.toggle_password();
    assert_eq!(view.shown(), PasswordShown::Hidden);
    assert!(!view.password_edit().is_revealed());
}

#[test]
fn unicode_fixture_survives_verbatim() {
    let mut view = password_view();
    view.set_password("héllo-世界");
    assert_eq!(view.password_edit().text, "héllo-世界");
    assert_eq!(view.password_edit().focus, "héllo-世界".len());
}

#[test]
fn secure_buffer_never_prints_through_debug() {
    let mut view = password_view();
    view.set_password("s3cr3t-sentinel");
    let debug = format!("{:?}", view.password_edit());
    assert!(!debug.contains("s3cr3t-sentinel"), "Debug leaked the secret: {debug}");
    assert!(debug.contains("[redacted]"), "{debug}");
}

#[test]
fn password_hint_transitions_are_total() {
    let mut hint = PasswordValidity::Unchecked;
    step_password_validity(&mut hint, PasswordValidityEvent::Edited { non_empty: false });
    assert_eq!(hint, PasswordValidity::Unchecked);
    step_password_validity(&mut hint, PasswordValidityEvent::Submitted { non_empty: true });
    assert_eq!(hint, PasswordValidity::Unchecked);
    step_password_validity(&mut hint, PasswordValidityEvent::Submitted { non_empty: false });
    assert_eq!(hint, PasswordValidity::Empty);
    step_password_validity(&mut hint, PasswordValidityEvent::Edited { non_empty: true });
    assert_eq!(hint, PasswordValidity::Unchecked);
    let mut hint = PasswordValidity::Empty;
    step_password_validity(&mut hint, PasswordValidityEvent::Submitted { non_empty: true });
    assert_eq!(hint, PasswordValidity::Unchecked);
}

#[test]
fn password_toggle_flips_visibility_twice() {
    let mut view = password_view();
    assert_eq!(view.shown(), PasswordShown::Hidden);
    view.toggle_password();
    assert_eq!(view.shown(), PasswordShown::Shown);
    view.toggle_password();
    assert_eq!(view.shown(), PasswordShown::Hidden);
}

#[test]
fn password_machines_are_total() {
    let mut shown = PasswordShown::Hidden;
    assert!(step_shown(&mut shown, PasswordShownEvent::Toggle).is_empty());
    assert_eq!(shown, PasswordShown::Shown);
    let mut visibility = ServerError::Dismissed;
    step_server_error(&mut visibility, ServerErrorEvent::Arrived);
    assert_eq!(visibility, ServerError::Fresh);
    step_server_error(&mut visibility, ServerErrorEvent::Edited);
    assert_eq!(visibility, ServerError::Dismissed);
    step_server_error(&mut visibility, ServerErrorEvent::Edited);
    assert_eq!(visibility, ServerError::Dismissed);
    let mut visibility = ServerError::Fresh;
    step_server_error(&mut visibility, ServerErrorEvent::Arrived);
    assert_eq!(visibility, ServerError::Fresh);
}

#[test]
fn entering_failed_arms_the_server_error() {
    // A view built directly over `Failed` shows its message; the machine path
    // arms it the same way when a send fails.
    assert_eq!(failed_password_view().server_error(), ServerError::Fresh);
    let mut view = password_view();
    view.password_changed();
    assert_eq!(view.server_error(), ServerError::Dismissed);
    view.set_password("hunter2");
    let events = view.primary_events();
    let _ = view.dispatch_all(events);
    let attempt = match view.auth() {
        AuthState::Busy { attempt, .. } => *attempt,
        other => panic!("submit must busy, got {other:?}"),
    };
    // Submitting does not arm: only arriving at `Failed` does.
    assert_eq!(view.server_error(), ServerError::Dismissed);
    let _ = view.dispatch(AuthEvent::EngineError {
        attempt: Some(attempt),
        error: ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::IncorrectPassword),
    });
    assert!(matches!(view.auth(), AuthState::Failed { .. }), "{:?}", view.auth());
    assert_eq!(view.server_error(), ServerError::Fresh);
}

#[test]
fn any_form_edit_dismisses_the_server_error() {
    let mut view = failed_password_view();
    view.password_changed();
    assert_eq!(view.server_error(), ServerError::Dismissed);
    let mut view = failed_password_view();
    view.email_changed();
    assert_eq!(view.server_error(), ServerError::Dismissed);
}

#[test]
fn failed_password_chains_retry_before_the_resubmit() {
    let mut view = failed_password_view();
    view.set_password("hunter2");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::Retry, AuthEvent::SubmitPassword { non_empty: true }]
    );
    let events = view.primary_events();
    let effects = drain(&mut view, events);
    assert!(matches!(view.auth(), AuthState::Busy { .. }), "{:?}", view.auth());
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendPassword { .. })),
        "{effects:?}"
    );
}

#[test]
fn recover_events_stay_live_after_an_error() {
    assert_eq!(password_view().recover_events(), vec![AuthEvent::RecoverAccount]);
    assert_eq!(
        failed_password_view().recover_events(),
        vec![AuthEvent::Retry, AuthEvent::RecoverAccount]
    );
    let busy = LoginView::new(AuthState::Busy {
        attempt: 1,
        return_to: Box::new(FormSnapshot::Password {
            email: "user@example.com".into(),
        }),
    });
    assert!(busy.recover_events().is_empty(), "no dead clicks while busy");
}

#[test]
fn repeated_empty_submits_stay_quiet_with_hint() {
    let mut view = password_view();
    let mut total = 0;
    for _ in 0..1000 {
        let events = view.primary_events();
        total += view.dispatch_all(events).len();
    }
    assert!(matches!(view.auth(), AuthState::Password { .. }), "{:?}", view.auth());
    // Each empty submit emits `Redraw` only, which `dispatch` consumes.
    assert_eq!(total, 0, "empty submits must stay Redraw-only");
    assert_eq!(view.password_hint(), PasswordValidity::Empty);
}
