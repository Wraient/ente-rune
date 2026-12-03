//! Password view behaviour: keys and clicks map to `AuthEvent`s, empty submits arm
//! `Required`, `ClearSecrets` empties the buffer and resets visibility.

#![forbid(unsafe_code)]

use ente_feature_auth::{
    AuthEffect, AuthEvent, AuthState, FormSnapshot, LoginView, PasswordEntry, PasswordEntryEvent, PasswordShown,
    PasswordShownEvent, PasswordValidity, PasswordValidityEvent, step_entry, step_password_validity, step_shown,
};
use rune::{Key, KeyEvent};

fn key(key: Key) -> KeyEvent {
    KeyEvent::from(key)
}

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
    let _ = view.password_key(&key(Key::Text("a".into())));
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
    assert_eq!(view.password().expose(), "a");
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
    assert!(view.password().is_empty());
    assert_eq!(view.password_caret(), 0);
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
    assert_eq!(view.password().expose(), "hunter2-hunter2");
    view.clear_secrets();
    assert!(view.password().is_empty());
}

#[test]
fn clear_secrets_resets_visibility_hint_and_caret() {
    let mut view = password_view();
    let _ = view.primary_events();
    assert_eq!(view.password_hint(), PasswordValidity::Empty);
    view.toggle_password();
    assert_eq!(view.shown(), PasswordShown::Shown);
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
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
    assert_eq!(view.password_caret(), 0);
    assert!(view.password().is_empty());
}

#[test]
fn fixture_password_never_arms_the_hint() {
    let mut view = password_view();
    view.set_password("hunter2");
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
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
    let mut entry = PasswordEntry::Idle;
    assert!(step_entry(&mut entry, PasswordEntryEvent::Blurred).is_empty());
    assert_eq!(entry, PasswordEntry::Idle);
    assert!(step_entry(&mut entry, PasswordEntryEvent::Focused).is_empty());
    assert_eq!(entry, PasswordEntry::Editing);
    assert!(step_entry(&mut entry, PasswordEntryEvent::Focused).is_empty());
    assert_eq!(entry, PasswordEntry::Editing);
    assert!(step_entry(&mut entry, PasswordEntryEvent::Blurred).is_empty());
    assert_eq!(entry, PasswordEntry::Idle);
}

#[test]
fn password_edits_move_by_char_over_unicode() {
    let mut view = password_view();
    view.set_password("héllo-世界");
    assert_eq!(view.password_caret(), "héllo-世界".len());
    let _ = view.password_key(&key(Key::Left));
    let _ = view.password_key(&key(Key::Left));
    let _ = view.password_key(&key(Key::Backspace));
    assert_eq!(view.password().expose(), "héllo世界");
    let _ = view.password_key(&key(Key::Text("X".into())));
    assert_eq!(view.password().expose(), "hélloX世界");
    let _ = view.password_key(&key(Key::Home));
    let _ = view.password_key(&key(Key::Delete));
    assert_eq!(view.password().expose(), "élloX世界");
    let _ = view.password_key(&key(Key::End));
    assert_eq!(view.password_caret(), view.password().expose().len());
}

#[test]
fn control_text_never_reaches_the_password() {
    let mut view = password_view();
    let _ = view.password_key(&key(Key::Text("\n".into())));
    let _ = view.password_key(&key(Key::Text("".into())));
    assert!(view.password().is_empty());
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
}

#[test]
fn password_paste_inserts_at_the_caret_and_strips_controls() {
    let mut view = password_view();
    view.set_password("ab");
    view.password_focus_event(PasswordEntryEvent::Focused);
    let _ = view.password_key(&key(Key::Left));
    let (events, focus) = view.paste("X\nY");
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(focus, None);
    assert_eq!(view.password().expose(), "aXYb");
    assert_eq!(view.password_caret(), 3);
}

#[test]
fn password_enter_submits_only_via_the_machine_gate() {
    // Empty `Enter` arms `Required` without sending; non-empty `Enter` sends.
    let mut view = password_view();
    let events = view.password_key(&key(Key::Enter));
    assert_eq!(events, vec![AuthEvent::SubmitPassword { non_empty: false }]);
    assert_eq!(view.password_hint(), PasswordValidity::Empty);
    let effects = view.dispatch_all(events);
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendPassword { .. }))
    );

    let mut view = password_view();
    view.set_password("hunter2");
    let events = view.password_key(&key(Key::Enter));
    assert_eq!(events, vec![AuthEvent::SubmitPassword { non_empty: true }]);
    let effects = drain(&mut view, events);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendPassword { .. }))
    );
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

#[test]
fn deleting_the_password_after_a_hint_clears_it() {
    // Arm `Required` with an empty submit, type one char (clears via edit),
    // delete it again: the buffer empties without re-arming until the next submit.
    let mut view = password_view();
    let _ = view.primary_events();
    assert_eq!(view.password_hint(), PasswordValidity::Empty);
    let _ = view.password_key(&key(Key::Text("a".into())));
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
    assert_eq!(view.password().expose(), "a");
    let _ = view.password_key(&key(Key::Backspace));
    assert!(view.password().is_empty());
    assert_eq!(view.password_hint(), PasswordValidity::Unchecked);
}

#[test]
fn secrets_never_print_through_debug() {
    let mut view = password_view();
    view.set_password("s3cr3t-sentinel");
    assert_eq!(format!("{:?}", view.password()), "[REDACTED]");
}
