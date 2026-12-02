//! `LoginView` shell contract: `Esc` maps to `Back`, and `Redraw` never leaks to
//! the shell (Rune redraws on the state change).

#![forbid(unsafe_code)]

use ente_feature_auth::{
    AuthEffect, AuthEvent, AuthState, EngineAuthState, Field, FlowPurpose, LoginView, ResendPhase,
};

fn email_code() -> AuthState {
    AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Ready,
        wrong: 0,
    }
}

#[test]
fn back_event_on_email_code_preserves_email_where_restart_clears_it() {
    // `back_event()` must stay `Back`, not `Restart`: on `EmailCode` the two
    // diverge (`Back` keeps the typed address, `Restart` clears it), while on
    // `Booting` both are no-ops so testing there pins nothing.
    let mut view = LoginView::new(email_code());
    assert_eq!(view.back_event(), AuthEvent::Back);
    let effects = view.dispatch_all(vec![view.back_event()]);
    match view.auth() {
        AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
        other => panic!("Back on EmailCode must return to Email, got {other:?}"),
    }
    assert!(effects.contains(&AuthEffect::Focus(Field::Email)));

    let mut restarted = LoginView::new(email_code());
    restarted.dispatch(AuthEvent::Restart);
    match restarted.auth() {
        AuthState::Email(field) => assert!(field.text.is_empty(), "Restart clears the address"),
        other => panic!("Restart on EmailCode must return to Email, got {other:?}"),
    }
}

#[test]
fn repeated_back_goes_quiet() {
    // Regression scan for the app-level `Esc` fallback: hammering `Back`
    // reaches `Email` after one step and then stays quiet — no effects, no
    // timers, nothing re-armed.
    let mut view = LoginView::new(email_code());
    let mut total = 0;
    for _ in 0..1000 {
        total += view.dispatch_all(vec![AuthEvent::Back]).len();
    }
    assert!(matches!(view.auth(), AuthState::Email(_)));
    // First `Back` emits `ClearSecrets`, `DisarmResendCooldown` and `Focus`;
    // the remaining 999 are no-ops on `Email`.
    assert_eq!(total, 3, "repeated Back must go quiet after the first step");
}

#[test]
fn dispatch_consumes_redraw_and_returns_focus() {
    let mut view = LoginView::default();
    let effects = view.dispatch(AuthEvent::EngineAuthChanged {
        attempt: None,
        state: EngineAuthState::SignedOut,
    });
    assert!(matches!(view.auth(), AuthState::Email(_)));
    assert_eq!(effects, vec![AuthEffect::Focus(Field::Email)]);
}
