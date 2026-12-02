//! `LoginView` behaviour: keys and clicks map to `AuthEvent`s, submits happen only
//! when valid, and `ClearSecrets` empties the view buffers.

#![forbid(unsafe_code)]

use ente_feature_auth::{
    AuthEffect, AuthEvent, AuthState, EmailField, FlowPurpose, FormSnapshot, IdleResend, LoginView, PasswordEntry,
    PasswordEntryEvent, PasswordShown, PasswordShownEvent, ResendPhase, Secret, step_entry, step_shown,
};
use rune::{Key, KeyEvent};

fn key(key: Key) -> KeyEvent {
    KeyEvent::from(key)
}

fn digit(digit: char) -> KeyEvent {
    key(Key::Text(digit.to_string()))
}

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

fn password_view() -> LoginView {
    LoginView::new(AuthState::Password {
        email: "user@example.com".into(),
    })
}

fn failed_over(snapshot: FormSnapshot, error: ente_feature_auth::AuthError) -> LoginView {
    LoginView::new(AuthState::Failed {
        error,
        return_to: Box::new(snapshot),
    })
}

fn failed_code_view() -> LoginView {
    failed_over(
        FormSnapshot::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: IdleResend::Ready,
            wrong: 1,
        },
        ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::IncorrectEmailCode),
    )
}

/// Dispatch like the shell: run the events, then execute `ClearSecrets` last.
fn drain(view: &mut LoginView, events: Vec<AuthEvent>) -> Vec<AuthEffect> {
    let pending = view.dispatch_all(events);
    if pending.iter().any(|effect| matches!(effect, AuthEffect::ClearSecrets)) {
        view.clear_secrets();
    }
    pending
}

#[test]
fn login_click_submits_the_typed_email() {
    let view = email_view("user@example.com");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::EditEmail("user@example.com".into()), AuthEvent::SubmitEmail,]
    );
    let mut view = view;
    let effects = view.dispatch_all(view.primary_events());
    assert!(matches!(view.auth(), AuthState::Busy { .. }), "{:?}", view.auth());
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            AuthEffect::SendLoginStart { email, .. } if email == "user@example.com"
        )),
        "{effects:?}"
    );
}

#[test]
fn enter_submits_only_when_the_email_is_valid() {
    for (text, validity) in [
        ("", ente_feature_auth::EmailValidity::Empty),
        ("not-an-email", ente_feature_auth::EmailValidity::Invalid),
    ] {
        let mut view = email_view(text);
        let effects = view.dispatch_all(view.primary_events());
        assert!(
            matches!(view.auth(), AuthState::Email(field) if field.validity == validity),
            "{text:?}: {:?}",
            view.auth()
        );
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, AuthEffect::SendLoginStart { .. })),
            "{text:?}: {effects:?}"
        );
    }
}

#[test]
fn typing_the_sixth_digit_auto_submits_the_code() {
    let mut view = code_view(ResendPhase::Ready);
    for (index, numeral) in (0..6).zip(['1', '2', '3', '4', '5', '6']) {
        let (events, focus) = view.code_key(index, &digit(numeral));
        if index < 5 {
            assert!(events.is_empty(), "digit {index}: {events:?}");
            assert_eq!(focus, index + 1);
        } else {
            assert_eq!(events, vec![AuthEvent::SubmitCode { is_six_digits: true }]);
        }
    }
    assert!(view.is_six_digits());
    let events = view.primary_events();
    let effects = drain(&mut view, events);
    assert!(matches!(view.auth(), AuthState::Busy { .. }), "{:?}", view.auth());
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendCode { .. })),
        "{effects:?}"
    );
    // The submit's `ClearSecrets` empties the view buffer.
    assert!(view.code().is_empty());
}

#[test]
fn sends_read_secrets_before_clear_secrets() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123456");
    let pending = view.dispatch(AuthEvent::SubmitCode { is_six_digits: true });
    let send = pending
        .iter()
        .position(|effect| matches!(effect, AuthEffect::SendCode { .. }))
        .unwrap_or_else(|| panic!("no SendCode in {pending:?}"));
    let clear = pending
        .iter()
        .position(|effect| matches!(effect, AuthEffect::ClearSecrets))
        .unwrap_or_else(|| panic!("no ClearSecrets in {pending:?}"));
    assert!(send < clear, "{pending:?}");
    // The buffer stays full until the shell runs the clear.
    assert_eq!(view.code().expose(), "123456");
    view.clear_secrets();
    assert!(view.code().is_empty());

    let mut view = password_view();
    view.set_password("hunter2-hunter2");
    let pending = view.dispatch(AuthEvent::SubmitPassword { non_empty: true });
    let send = pending
        .iter()
        .position(|effect| matches!(effect, AuthEffect::SendPassword { .. }))
        .unwrap_or_else(|| panic!("no SendPassword in {pending:?}"));
    let clear = pending
        .iter()
        .position(|effect| matches!(effect, AuthEffect::ClearSecrets))
        .unwrap_or_else(|| panic!("no ClearSecrets in {pending:?}"));
    assert!(send < clear, "{pending:?}");
    assert_eq!(view.password().expose(), "hunter2-hunter2");
    view.clear_secrets();
    assert!(view.password().is_empty());
    assert_eq!(view.password_caret(), 0);
}

#[test]
fn incomplete_code_verify_does_not_submit() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::SubmitCode { is_six_digits: false }]
    );
    let effects = view.dispatch_all(view.primary_events());
    assert!(matches!(view.auth(), AuthState::EmailCode { .. }), "{:?}", view.auth());
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendCode { .. })),
        "{effects:?}"
    );
}

#[test]
fn verify_emits_nothing_while_a_resend_is_sending() {
    let view = code_view(ResendPhase::Sending { attempt: 3 });
    assert!(view.primary_events().is_empty());
}

#[test]
fn resend_is_enabled_only_when_ready_or_failed() {
    assert_eq!(
        code_view(ResendPhase::Ready).resend_event(),
        Some(AuthEvent::ResendCode)
    );
    assert_eq!(
        code_view(ResendPhase::Failed(
            ente_feature_auth::AuthErrorKind::NetworkUnavailable
        ))
        .resend_event(),
        Some(AuthEvent::ResendCode)
    );
    for resend in [ResendPhase::Sending { attempt: 3 }, ResendPhase::Cooldown { timer: 7 }] {
        assert_eq!(code_view(resend).resend_event(), None, "{resend:?}");
    }
    assert_eq!(email_view("user@example.com").resend_event(), None);
    assert_eq!(password_view().resend_event(), None);
}

#[test]
fn backspace_clears_the_focused_digit_and_steps_back() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123");
    let (events, focus) = view.code_key(2, &key(Key::Backspace));
    assert!(events.is_empty());
    assert_eq!(focus, 1);
    assert_eq!(view.code().expose(), "12");
    // Backspace on an empty box only moves.
    let (_, focus) = view.code_key(2, &key(Key::Backspace));
    assert_eq!(focus, 1);
    assert_eq!(view.code().expose(), "12");
}

#[test]
fn typing_in_a_full_code_replaces_without_resubmitting() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123456");
    let (events, focus) = view.code_key(1, &digit('9'));
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(focus, 2);
    assert_eq!(view.code().expose(), "193456");
}

#[test]
fn typing_in_a_partial_code_replaces_the_focused_digit() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123");
    let (events, focus) = view.code_key(1, &digit('9'));
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(focus, 2);
    assert_eq!(view.code().expose(), "193");
    // Typing past the end appends.
    let (events, _) = view.code_key(5, &digit('4'));
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(view.code().expose(), "1934");
}

#[test]
fn paste_completing_the_code_auto_submits() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("12");
    let (events, focus) = view.paste("ab3456");
    assert_eq!(events, vec![AuthEvent::SubmitCode { is_six_digits: true }]);
    assert_eq!(focus, Some(5));
    assert_eq!(view.code().expose(), "123456");
}

#[test]
fn paste_fills_from_the_first_empty_box() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("12");
    let (events, focus) = view.paste("34");
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(focus, Some(4));
    assert_eq!(view.code().expose(), "1234");
}

#[test]
fn password_paste_inserts_at_the_caret_and_strips_controls() {
    let mut view = password_view();
    view.set_password("ab");
    view.password_focus_event(ente_feature_auth::PasswordEntryEvent::Focused);
    let _ = view.password_key(&key(Key::Left));
    let (events, focus) = view.paste("X\nY");
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(focus, None);
    assert_eq!(view.password().expose(), "aXYb");
    assert_eq!(view.password_caret(), 3);
}

#[test]
fn paste_outside_secret_fields_does_nothing() {
    let mut view = email_view("user@example.com");
    assert_eq!(view.paste("123456"), (Vec::new(), None));
    assert!(view.code().is_empty());
    assert!(view.password().is_empty());
}

#[test]
fn non_digits_never_reach_the_code_buffer() {
    let mut view = code_view(ResendPhase::Ready);
    for text in ["a", " ", "12", ""] {
        let (events, _) = view.code_key(0, &key(Key::Text(text.into())));
        assert!(events.is_empty());
    }
    assert!(view.code().is_empty());
}

#[test]
fn failed_code_chains_retry_before_the_resubmit() {
    let mut view = failed_code_view();
    view.set_code("654321");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::Retry, AuthEvent::SubmitCode { is_six_digits: true }]
    );
    let effects = view.dispatch_all(view.primary_events());
    assert!(matches!(view.auth(), AuthState::Busy { .. }), "{:?}", view.auth());
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendCode { .. })),
        "{effects:?}"
    );
}

#[test]
fn restart_only_failure_offers_start_over() {
    let view = failed_over(
        FormSnapshot::Email(EmailField::empty()),
        ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::SessionExpired),
    );
    assert_eq!(view.primary_events(), vec![AuthEvent::Restart]);
}

#[test]
fn failed_email_retry_keeps_the_users_edits() {
    let mut view = failed_over(
        FormSnapshot::Email(EmailField::unchecked("user@example.com".into())),
        ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::NotRegistered),
    );
    view.email_edit_mut().replace_text("fixed@example.com");
    assert_eq!(
        view.primary_events(),
        vec![
            AuthEvent::Retry,
            AuthEvent::EditEmail("fixed@example.com".into()),
            AuthEvent::SubmitEmail,
        ]
    );
    let effects = view.dispatch_all(view.primary_events());
    assert!(matches!(view.auth(), AuthState::Busy { .. }), "{:?}", view.auth());
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            AuthEffect::SendLoginStart { email, .. } if email == "fixed@example.com"
        )),
        "{effects:?}"
    );
}

#[test]
fn password_enter_submits_only_when_non_empty() {
    let mut view = password_view();
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::SubmitPassword { non_empty: false }]
    );
    let effects = view.dispatch_all(view.primary_events());
    assert!(matches!(view.auth(), AuthState::Password { .. }), "{:?}", view.auth());
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendPassword { .. })),
        "{effects:?}"
    );

    let mut view = password_view();
    view.set_password("hunter2-hunter2");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::SubmitPassword { non_empty: true }]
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
    assert!(view.password().is_empty());
    assert_eq!(view.password_caret(), 0);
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
fn password_focus_mirror_tracks_rune_focus() {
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
    assert_eq!(view.password().expose(), "héllo-世界");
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
}

#[test]
fn restart_clears_the_email_field() {
    let mut view = email_view("user@example.com");
    let _ = view.dispatch(AuthEvent::Restart);
    assert!(
        matches!(view.auth(), AuthState::Email(field) if field.text.is_empty()),
        "{:?}",
        view.auth()
    );
    assert!(view.email_edit().text.is_empty());
}

#[test]
fn escape_requests_back() {
    assert_eq!(email_view("").back_event(), AuthEvent::Back);
    assert_eq!(code_view(ResendPhase::Ready).back_event(), AuthEvent::Back);
    assert_eq!(password_view().recover_event(), AuthEvent::RecoverAccount);
}

#[test]
fn secrets_never_print_through_debug() {
    let mut view = password_view();
    view.set_code("123456");
    view.set_password("s3cr3t-sentinel");
    assert_eq!(format!("{:?}", view.code()), "[REDACTED]");
    assert_eq!(format!("{:?}", view.password()), "[REDACTED]");
    let mut replaced = Secret::new("old-sentinel".into());
    replaced.set("new-sentinel".into());
    assert_eq!(replaced.expose(), "new-sentinel");
    assert_eq!(format!("{replaced:?}"), "[REDACTED]");
}
