//! `LoginView` behaviour: keys and clicks map to `AuthEvent`s, submits happen only
//! when valid, the incomplete-code hint arms on submit, and `ClearSecrets` empties
//! the view buffer.

#![forbid(unsafe_code)]

use ente_feature_auth::{
    AuthEffect, AuthErrorKind, AuthEvent, AuthState, CodeValidity, CodeValidityEvent, EmailField, FlowPurpose,
    FormSnapshot, IdleResend, LoginView, ResendPhase, Secret, step_validity,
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
        ente_feature_auth::AuthError::new(AuthErrorKind::IncorrectEmailCode),
    )
}

fn failed_email_view() -> LoginView {
    failed_over(
        FormSnapshot::Email(EmailField::unchecked("user@example.com".into())),
        ente_feature_auth::AuthError::new(AuthErrorKind::NotRegistered),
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
    let mut view = email_view("user@example.com");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::EditEmail("user@example.com".into()), AuthEvent::SubmitEmail,]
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
}

#[test]
fn enter_submits_only_when_the_email_is_valid() {
    for (text, validity) in [
        ("", ente_feature_auth::EmailValidity::Empty),
        ("not-an-email", ente_feature_auth::EmailValidity::Invalid),
    ] {
        let mut view = email_view(text);
        let events = view.primary_events();
        let effects = view.dispatch_all(events);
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
fn empty_submit_then_typing_clears_required() {
    // Any edit resets the email validity (official formik clears the field
    // error on the next `setFieldValue`): submitting empty arms `Required`,
    // typing a valid address disarms it without another submit. The screens
    // read `email_validity`, which treats an unsubmitted edit as `Unchecked`.
    let mut view = email_view("");
    let events = view.primary_events();
    let effects = view.dispatch_all(events);
    assert!(
        matches!(view.auth(), AuthState::Email(field) if field.validity == ente_feature_auth::EmailValidity::Empty)
    );
    assert_eq!(view.email_validity(), ente_feature_auth::EmailValidity::Empty);
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendLoginStart { .. }))
    );
    view.email_edit_mut().replace_text("user@example.com");
    assert_eq!(view.email_validity(), ente_feature_auth::EmailValidity::Unchecked);
}

#[test]
fn invalid_submit_then_typing_clears_the_error() {
    let mut view = email_view("not-an-email");
    let events = view.primary_events();
    let _ = view.dispatch_all(events);
    assert!(
        matches!(view.auth(), AuthState::Email(field) if field.validity == ente_feature_auth::EmailValidity::Invalid)
    );
    assert_eq!(view.email_validity(), ente_feature_auth::EmailValidity::Invalid);
    view.email_edit_mut().replace_text("user@example.com");
    assert_eq!(view.email_validity(), ente_feature_auth::EmailValidity::Unchecked);
}

#[test]
fn back_from_a_restart_only_failure_clears_the_abandoned_address() {
    // `Back` from a non-retryable failure resets the machine to an empty
    // email; the editor must follow it there, or the next Login would
    // resubmit the abandoned visible address the machine discarded (the
    // editor is the single source of truth only while staying on `Email`).
    let mut view = failed_over(
        FormSnapshot::Email(EmailField::empty()),
        ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::SessionExpired),
    );
    view.email_edit_mut().replace_text("user@example.com");
    let _ = view.dispatch_all(vec![view.back_event()]);
    assert!(
        matches!(view.auth(), AuthState::Email(field) if field.text.is_empty()),
        "{:?}",
        view.auth()
    );
    assert!(
        view.email_edit().text.is_empty(),
        "editor must follow the machine reset, got {:?}",
        view.email_edit().text
    );
    // The following Login submits the (empty) editor, arming `Required`
    // instead of logging in with the discarded address.
    let events = view.primary_events();
    let effects = view.dispatch_all(events);
    assert!(
        matches!(view.auth(), AuthState::Email(field) if field.validity == ente_feature_auth::EmailValidity::Empty),
        "{:?}",
        view.auth()
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendLoginStart { .. })),
        "{effects:?}"
    );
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
    assert_eq!(view.code_hint(), CodeValidity::Unchecked);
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
}

#[test]
fn incomplete_code_submit_arms_the_required_hint() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123");
    assert_eq!(view.code_hint(), CodeValidity::Unchecked);
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::SubmitCode { is_six_digits: false }]
    );
    assert_eq!(view.code_hint(), CodeValidity::Incomplete);
    let events = view.primary_events();
    let effects = view.dispatch_all(events);
    assert!(matches!(view.auth(), AuthState::EmailCode { .. }), "{:?}", view.auth());
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendCode { .. })),
        "{effects:?}"
    );
    assert_eq!(view.code_hint(), CodeValidity::Incomplete);
}

#[test]
fn completing_the_code_after_a_hint_disarms_it() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("12345");
    let _ = view.primary_events();
    assert_eq!(view.code_hint(), CodeValidity::Incomplete);
    let (events, _) = view.code_key(5, &digit('6'));
    assert_eq!(events, vec![AuthEvent::SubmitCode { is_six_digits: true }]);
    assert_eq!(view.code_hint(), CodeValidity::Unchecked);
}

#[test]
fn editing_after_a_hint_clears_it() {
    // Any edit resets the hint (official formik clears the field error on the
    // next `setFieldValue`, `VerifyEmailForm.tsx:26-57`): typing a digit
    // after an incomplete submit disarms `Required` without submitting.
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123");
    let _ = view.primary_events();
    assert_eq!(view.code_hint(), CodeValidity::Incomplete);
    let (events, _) = view.code_key(3, &digit('4'));
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(view.code().expose(), "1234");
    assert_eq!(view.code_hint(), CodeValidity::Unchecked);
}

#[test]
fn deleting_every_digit_after_a_hint_clears_it() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123");
    let _ = view.primary_events();
    assert_eq!(view.code_hint(), CodeValidity::Incomplete);
    let mut focus = 2;
    for _ in 0..3 {
        let (events, next) = view.code_key(focus, &key(Key::Backspace));
        assert!(events.is_empty(), "{events:?}");
        focus = next;
    }
    assert!(view.code().is_empty());
    assert_eq!(view.code_hint(), CodeValidity::Unchecked);
}

#[test]
fn clearing_the_buffer_disarms_the_hint() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123");
    let _ = view.primary_events();
    assert_eq!(view.code_hint(), CodeValidity::Incomplete);
    view.clear_secrets();
    assert_eq!(view.code_hint(), CodeValidity::Unchecked);
}

#[test]
fn fixture_code_never_arms_the_hint() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("000");
    assert_eq!(view.code_hint(), CodeValidity::Unchecked);
}

#[test]
fn code_hint_transitions_are_total() {
    // Every state × event pair, named: reverting any arm breaks this. Any
    // edit resets to `Unchecked` (official formik clears the error on the
    // next change); only an incomplete submit arms `Incomplete`.
    let mut hint = CodeValidity::Unchecked;
    step_validity(&mut hint, CodeValidityEvent::Edited { complete: false });
    assert_eq!(hint, CodeValidity::Unchecked);
    step_validity(&mut hint, CodeValidityEvent::Edited { complete: true });
    assert_eq!(hint, CodeValidity::Unchecked);
    step_validity(&mut hint, CodeValidityEvent::Submitted { complete: true });
    assert_eq!(hint, CodeValidity::Unchecked);
    step_validity(&mut hint, CodeValidityEvent::Submitted { complete: false });
    assert_eq!(hint, CodeValidity::Incomplete);
    step_validity(&mut hint, CodeValidityEvent::Edited { complete: false });
    assert_eq!(hint, CodeValidity::Unchecked);
    step_validity(&mut hint, CodeValidityEvent::Submitted { complete: false });
    assert_eq!(hint, CodeValidity::Incomplete);
    step_validity(&mut hint, CodeValidityEvent::Edited { complete: true });
    assert_eq!(hint, CodeValidity::Unchecked);
    let mut hint = CodeValidity::Incomplete;
    step_validity(&mut hint, CodeValidityEvent::Submitted { complete: true });
    assert_eq!(hint, CodeValidity::Unchecked);
}

#[test]
fn verify_emits_nothing_while_a_resend_is_sending() {
    let mut view = code_view(ResendPhase::Sending { attempt: 3 });
    assert!(view.primary_events().is_empty());
}

#[test]
fn paste_during_resend_sending_suppresses_the_submit() {
    // The `auth-code-sending` preset: boxes stay live while a resend is in
    // flight, but a completing paste must not emit the submit the machine
    // would ignore — the digits wait for `Ready`, where Verify submits them.
    let mut view = code_view(ResendPhase::Sending { attempt: 3 });
    view.set_code("12");
    let (events, focus) = view.paste("345678");
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(focus, Some(5));
    assert_eq!(view.code().expose(), "345678");
    assert!(matches!(
        view.auth(),
        AuthState::EmailCode {
            resend: ResendPhase::Sending { .. },
            ..
        }
    ));
}

#[test]
fn sixth_digit_during_resend_sending_waits_for_ready() {
    // A submit completed while `Sending` is dropped, not queued: once the
    // resend lands and the cooldown elapses, the waiting code submits with
    // one Verify press (no second auto-submit edge fires on the phase
    // change, so the user stays in control).
    let mut view = code_view(ResendPhase::Sending { attempt: 3 });
    view.set_code("12345");
    let (events, _) = view.code_key(5, &digit('6'));
    assert!(events.is_empty(), "{events:?}");
    assert!(view.is_six_digits());
    view.dispatch(AuthEvent::EngineResendSent { attempt: 3 });
    assert!(
        matches!(
            view.auth(),
            AuthState::EmailCode {
                resend: ResendPhase::Cooldown { .. },
                ..
            }
        ),
        "{:?}",
        view.auth()
    );
    view.dispatch(AuthEvent::ResendTick { timer: 3 });
    assert!(
        matches!(
            view.auth(),
            AuthState::EmailCode {
                resend: ResendPhase::Ready,
                ..
            }
        ),
        "{:?}",
        view.auth()
    );
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::SubmitCode { is_six_digits: true }]
    );
    let events = view.primary_events();
    let effects = drain(&mut view, events);
    assert!(matches!(view.auth(), AuthState::Busy { .. }), "{:?}", view.auth());
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendCode { .. })),
        "{effects:?}"
    );
}

#[test]
fn repeated_submits_during_resend_sending_go_quiet() {
    // Regression scan: typing or pasting a completing code 1000 times while
    // `Sending` emits nothing the machine would ignore — no effects, no
    // phase change, the digits simply wait.
    let mut view = code_view(ResendPhase::Sending { attempt: 3 });
    view.set_code("12345");
    let mut total = 0;
    for _ in 0..1000 {
        let (key_events, _) = view.code_key(5, &digit('6'));
        assert!(key_events.is_empty(), "{key_events:?}");
        total += view.dispatch_all(key_events).len();
        let (paste_events, _) = view.paste("789012");
        assert!(paste_events.is_empty(), "{paste_events:?}");
        total += view.dispatch_all(paste_events).len();
    }
    assert!(
        matches!(
            view.auth(),
            AuthState::EmailCode {
                resend: ResendPhase::Sending { .. },
                ..
            }
        ),
        "{:?}",
        view.auth()
    );
    assert_eq!(total, 0, "submits during Sending must emit nothing");
}

#[test]
fn resend_is_enabled_only_when_ready_or_failed() {
    assert_eq!(
        code_view(ResendPhase::Ready).resend_event(),
        vec![AuthEvent::ResendCode]
    );
    assert_eq!(
        code_view(ResendPhase::Failed(AuthErrorKind::NetworkUnavailable)).resend_event(),
        vec![AuthEvent::ResendCode]
    );
    for resend in [ResendPhase::Sending { attempt: 3 }, ResendPhase::Cooldown { timer: 7 }] {
        assert!(code_view(resend).resend_event().is_empty(), "{resend:?}");
    }
    assert!(email_view("user@example.com").resend_event().is_empty());
}

#[test]
fn failed_code_resend_chains_retry_before_the_resend() {
    // The footer link stays live after an error: `Retry` restores the code form,
    // then `ResendCode` starts the resend.
    let mut view = failed_code_view();
    view.set_code("123456");
    assert_eq!(view.resend_event(), vec![AuthEvent::Retry, AuthEvent::ResendCode]);
    let resend = view.resend_event();
    let effects = drain(&mut view, resend);
    assert!(
        matches!(
            view.auth(),
            AuthState::EmailCode {
                resend: ResendPhase::Sending { .. },
                ..
            }
        ),
        "{:?}",
        view.auth()
    );
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendResend { .. })),
        "{effects:?}"
    );
}

#[test]
fn failed_email_has_no_resend_event() {
    assert!(failed_email_view().resend_event().is_empty());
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
fn paste_replaces_the_buffer_from_box_zero() {
    // A paste replaces from box 0 (`OTPField.tsx:150-169` writes from the
    // focused box; Rune routes command-paste to the tree root, which cannot
    // see box focus, so box 0 is the only focus-blind start that cannot
    // append past the end): typing `999` then pasting `123456` submits
    // `123456`, not `999123`.
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("999");
    let (events, focus) = view.paste("123456");
    assert_eq!(events, vec![AuthEvent::SubmitCode { is_six_digits: true }]);
    assert_eq!(focus, Some(5));
    assert_eq!(view.code().expose(), "123456");
}

#[test]
fn paste_filters_to_digits_and_truncates_to_six() {
    // Non-digits are filtered (deliberate difference: official
    // `OTPField.tsx:150-169` rejects the whole paste when any character is
    // not a digit, where filtering still accepts grouped `123 456` input).
    // Only the first six digits land.
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("12");
    let (events, focus) = view.paste("ab3456");
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(focus, Some(4));
    assert_eq!(view.code().expose(), "3456");

    let mut view = code_view(ResendPhase::Ready);
    let (events, _) = view.paste("12 34 56 78");
    assert_eq!(events, vec![AuthEvent::SubmitCode { is_six_digits: true }]);
    assert_eq!(view.code().expose(), "123456");
}

#[test]
fn paste_outside_the_code_form_does_nothing() {
    let mut view = email_view("user@example.com");
    assert_eq!(view.paste("123456"), (Vec::new(), None));
    assert!(view.code().is_empty());
    let mut busy = LoginView::new(AuthState::Busy {
        attempt: 1,
        return_to: Box::new(FormSnapshot::Email(EmailField::empty())),
    });
    assert_eq!(busy.paste("123456"), (Vec::new(), None));
    assert!(busy.code().is_empty());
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
    let events = view.primary_events();
    let effects = view.dispatch_all(events);
    assert!(matches!(view.auth(), AuthState::Busy { .. }), "{:?}", view.auth());
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, AuthEffect::SendCode { .. })),
        "{effects:?}"
    );
}

#[test]
fn change_email_reaches_email_entry_in_one_click() {
    // A retryable `Back` alone would only restore the failed code form; the
    // link chains `Retry` first so one click lands on email entry with the
    // address preserved (official change-email logs out to the login page).
    let mut view = failed_code_view();
    view.set_code("123456");
    assert_eq!(view.change_email_events(), vec![AuthEvent::Retry, AuthEvent::Back]);
    let events = view.change_email_events();
    let effects = view.dispatch_all(events);
    match view.auth() {
        AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
        other => panic!("change-email on failed code must return to Email, got {other:?}"),
    }
    assert!(effects.contains(&AuthEffect::Focus(ente_feature_auth::Field::Email)));
}

#[test]
fn change_email_is_a_single_back_outside_failure() {
    assert_eq!(
        code_view(ResendPhase::Ready).change_email_events(),
        vec![AuthEvent::Back]
    );
    assert_eq!(
        failed_email_view().change_email_events(),
        vec![AuthEvent::Retry, AuthEvent::Back]
    );
}

#[test]
fn restart_only_failure_offers_start_over() {
    let mut view = failed_over(
        FormSnapshot::Email(EmailField::empty()),
        ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::SessionExpired),
    );
    assert_eq!(view.primary_events(), vec![AuthEvent::Restart]);
}

#[test]
fn failed_email_retry_keeps_the_users_edits() {
    let mut view = failed_email_view();
    view.email_edit_mut().replace_text("fixed@example.com");
    assert_eq!(
        view.primary_events(),
        vec![
            AuthEvent::Retry,
            AuthEvent::EditEmail("fixed@example.com".into()),
            AuthEvent::SubmitEmail,
        ]
    );
    let events = view.primary_events();
    let effects = view.dispatch_all(events);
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
fn repeated_incomplete_submits_stay_on_the_code_form_with_no_send() {
    // Regression scan: hammering an incomplete submit never sends, arms no timer,
    // and leaves the machine untouched — each attempt is `Redraw` only.
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123");
    let mut total = 0;
    for _ in 0..1000 {
        let events = view.primary_events();
        total += view.dispatch_all(events).len();
    }
    assert!(matches!(view.auth(), AuthState::EmailCode { .. }), "{:?}", view.auth());
    assert_eq!(total, 0, "incomplete submits must emit Redraw only");
    assert_eq!(view.code_hint(), CodeValidity::Incomplete);
}

#[test]
fn repeated_resend_starts_exactly_one_send() {
    // Regression scan: the first `ResendCode` sends; the rest arrive while
    // `Sending` and change nothing — one `SendResend`, no timer storm.
    let mut view = code_view(ResendPhase::Ready);
    let mut sends = 0;
    for _ in 0..1000 {
        let resend = view.resend_event();
        sends += view
            .dispatch_all(resend)
            .iter()
            .filter(|effect| matches!(effect, AuthEffect::SendResend { .. }))
            .count();
    }
    assert!(
        matches!(
            view.auth(),
            AuthState::EmailCode {
                resend: ResendPhase::Sending { .. },
                ..
            }
        ),
        "{:?}",
        view.auth()
    );
    assert_eq!(sends, 1, "exactly one resend send for 1000 clicks");
}

#[test]
fn back_event_on_email_code_preserves_email_where_restart_clears_it() {
    // `Back` (Esc, change-email) keeps the typed address; `Restart` clears it.
    let mut view = code_view(ResendPhase::Ready);
    assert_eq!(view.back_event(), AuthEvent::Back);
    let effects = view.dispatch_all(vec![view.back_event()]);
    match view.auth() {
        AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
        other => panic!("Back on EmailCode must return to Email, got {other:?}"),
    }
    assert!(effects.contains(&AuthEffect::Focus(ente_feature_auth::Field::Email)));

    let mut restarted = code_view(ResendPhase::Ready);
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
    let mut view = code_view(ResendPhase::Ready);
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
        state: ente_feature_auth::EngineAuthState::SignedOut,
    });
    assert!(matches!(view.auth(), AuthState::Email(_)));
    assert_eq!(effects, vec![AuthEffect::Focus(ente_feature_auth::Field::Email)]);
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
fn secrets_never_print_through_debug() {
    let mut view = code_view(ResendPhase::Ready);
    view.set_code("123456");
    assert_eq!(format!("{:?}", view.code()), "[REDACTED]");
    let mut replaced = Secret::new("old-sentinel".into());
    replaced.set("new-sentinel".into());
    assert_eq!(replaced.expose(), "new-sentinel");
    assert_eq!(format!("{replaced:?}"), "[REDACTED]");
}
