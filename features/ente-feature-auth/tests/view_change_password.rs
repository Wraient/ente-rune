//! Reset-form view behaviour: confirm validation, strength gating data, secure buffers.

#![forbid(unsafe_code)]

use ente_feature_auth::{
    AuthEvent, AuthState, LoginView, NewPasswordValidity, PasswordShown, PasswordSlot, PasswordStrength,
    SignedInSession,
};

fn reset_view() -> LoginView {
    LoginView::new(AuthState::ChangePassword {
        email: "user@example.com".into(),
        session: SignedInSession {
            user_id: 7,
            resumed: false,
            storage: None,
        },
    })
}

#[test]
fn a_valid_pair_emits_one_reset_submit_and_keeps_the_buffers() {
    let mut view = reset_view();
    view.set_new_password("correct horse battery staple");
    view.set_confirm_password("correct horse battery staple");
    assert_eq!(view.new_password_strength(), PasswordStrength::Strong);
    let events = view.primary_events();
    assert_eq!(events, vec![AuthEvent::SubmitNewPassword { non_empty: true }]);
    // The form keeps both secure buffers while the command runs.
    assert_eq!(
        view.reset_password_edit(PasswordSlot::New).text,
        "correct horse battery staple"
    );
    assert_eq!(
        view.reset_password_edit(PasswordSlot::Confirm).text,
        "correct horse battery staple"
    );
    let copy = view.copy_new_password();
    assert_eq!(&*copy, "correct horse battery staple");
}

#[test]
fn an_empty_confirm_arms_required_and_sends_no_real_submit() {
    let mut view = reset_view();
    view.set_new_password("correct horse battery staple");
    let events = view.primary_events();
    assert_eq!(events, vec![AuthEvent::SubmitNewPassword { non_empty: false }]);
    assert_eq!(view.new_password_hint(), NewPasswordValidity::Required);
}

#[test]
fn a_mismatch_arms_the_copy_and_clears_on_the_next_confirm_edit() {
    let mut view = reset_view();
    view.set_new_password("correct horse battery staple");
    view.set_confirm_password("correct horse battery stapl");
    let events = view.primary_events();
    assert_eq!(events, vec![AuthEvent::SubmitNewPassword { non_empty: false }]);
    assert_eq!(view.new_password_hint(), NewPasswordValidity::Mismatch);
    view.reset_password_changed(PasswordSlot::Confirm);
    assert_eq!(view.new_password_hint(), NewPasswordValidity::Unchecked);
}

#[test]
fn weak_passwords_are_flagged_and_clear_secrets_wipes_everything() {
    let mut view = reset_view();
    view.set_new_password("password");
    assert_eq!(view.new_password_strength(), PasswordStrength::Weak);
    view.set_confirm_password("password");
    // The screen disables the primary while weak; Enter must emit nothing either.
    assert!(view.primary_events().is_empty());
    assert!(view.new_password_strength().is_weak());
    view.toggle_reset_password(PasswordSlot::Confirm);
    assert_eq!(view.reset_password_shown(PasswordSlot::Confirm), PasswordShown::Shown);
    view.clear_secrets();
    assert!(view.reset_password_edit(PasswordSlot::New).text.is_empty());
    assert!(view.reset_password_edit(PasswordSlot::Confirm).text.is_empty());
    assert_eq!(view.new_password_strength(), PasswordStrength::Weak);
    assert_eq!(view.reset_password_shown(PasswordSlot::Confirm), PasswordShown::Hidden);
}
