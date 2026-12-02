//! `LoginView` shell contract: `Esc` maps to `Back`, and `Redraw` never leaks to
//! the shell (Rune redraws on the state change).

#![forbid(unsafe_code)]

use ente_feature_auth::{AuthEffect, AuthEvent, AuthState, EngineAuthState, Field, LoginView};

#[test]
fn back_on_booting_changes_nothing() {
    let mut view = LoginView::default();
    assert!(matches!(view.auth(), AuthState::Booting));
    let effects = view.dispatch_all(vec![view.back_event()]);
    assert!(matches!(view.auth(), AuthState::Booting));
    assert!(effects.is_empty());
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
