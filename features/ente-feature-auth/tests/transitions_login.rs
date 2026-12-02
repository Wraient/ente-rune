#![forbid(unsafe_code)]

//! One test per §3.1 row for `Booting` / `Email` / `EmailCode` / `Password`.

use ente_feature_auth::{
    AuthEffect, AuthEvent, AuthState, EmailField, EngineAuthState, Field, FlowPurpose, FormSnapshot, IdleResend,
    ResendPhase, SignedInSession, step,
};

fn run(mut state: AuthState, event: AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    let fx = step(&mut state, event);
    (state, fx)
}

fn email() -> AuthState {
    AuthState::Email(EmailField::unchecked("user@example.com".into()))
}

fn code(resend: ResendPhase) -> AuthState {
    AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend,
        wrong: 0,
    }
}

fn signed_in() -> EngineAuthState {
    EngineAuthState::SignedIn {
        user_id: 7,
        resumed: true,
    }
}

fn has(fx: &[AuthEffect], want: &AuthEffect) -> bool {
    fx.contains(want)
}

fn has_send(fx: &[AuthEffect]) -> bool {
    fx.iter().any(|e| {
        matches!(
            e,
            AuthEffect::SendLoginStart { .. }
                | AuthEffect::SendPassword { .. }
                | AuthEffect::SendCode { .. }
                | AuthEffect::SendResend { .. }
                | AuthEffect::SendPollPasskey { .. }
                | AuthEffect::SendPasskeyDeepLink { .. }
                | AuthEffect::SendStartAccountRecovery { .. }
                | AuthEffect::SendStartTwoFactorRecovery { .. }
                | AuthEffect::SendRecovery { .. }
                | AuthEffect::SendLogout
        )
    })
}

#[test]
fn booting_resumed_sign_in_skips_login() {
    let (next, fx) = run(
        AuthState::Booting,
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: signed_in(),
        },
    );
    assert_eq!(
        next,
        AuthState::SignedIn(SignedInSession {
            user_id: 7,
            resumed: true,
            storage: None,
        })
    );
    assert_eq!(fx, vec![AuthEffect::Redraw]);
}

#[test]
fn booting_signed_out_shows_email() {
    let (next, fx) = run(
        AuthState::Booting,
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedOut,
        },
    );
    assert_eq!(next, AuthState::Email(EmailField::empty()));
    assert!(has(&fx, &AuthEffect::Focus(Field::Email)));
}

#[test]
fn booting_sign_out_failed_is_terminal_for_login() {
    let (next, _) = run(
        AuthState::Booting,
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignOutFailed,
        },
    );
    assert_eq!(next, AuthState::SignOutFailed);
}

#[test]
fn booting_fatal_engine_error_is_terminal_boot_failed() {
    let error = ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::EngineFatal);
    let (next, fx) = run(
        AuthState::Booting,
        AuthEvent::EngineError {
            attempt: None,
            error: error.clone(),
        },
    );
    assert_eq!(next, AuthState::BootFailed { error });
    assert_eq!(
        fx,
        vec![
            AuthEffect::DisarmResendCooldown,
            AuthEffect::ClearSecrets,
            AuthEffect::Redraw
        ]
    );
}

#[test]
fn booting_nonfatal_error_fails_to_fresh_email() {
    let error = ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::Transient);
    let (next, _) = run(
        AuthState::Booting,
        AuthEvent::EngineError {
            attempt: None,
            error: error.clone(),
        },
    );
    assert_eq!(
        next,
        AuthState::Failed {
            error,
            return_to: Box::new(FormSnapshot::Email(EmailField::empty())),
        }
    );
}

#[test]
fn booting_ignores_form_input() {
    let (next, fx) = run(AuthState::Booting, AuthEvent::SubmitEmail);
    assert_eq!(next, AuthState::Booting);
    assert!(fx.is_empty());
}

#[test]
fn edit_email_resets_validity() {
    // reason: editing must clear a previous `Invalid`, not just change the text.
    let invalid = AuthState::Email(EmailField {
        text: "not-an-email".into(),
        validity: ente_feature_auth::EmailValidity::Invalid,
    });
    let (next, fx) = run(invalid, AuthEvent::EditEmail("a@b.co".into()));
    assert_eq!(next, AuthState::Email(EmailField::unchecked("a@b.co".into())));
    assert_eq!(fx, vec![AuthEffect::Redraw]);
}

#[test]
fn submit_valid_email_starts_login() {
    let (next, fx) = run(email(), AuthEvent::SubmitEmail);
    match next {
        AuthState::Busy { attempt, return_to } => {
            assert!(attempt > 0);
            assert!(matches!(*return_to, FormSnapshot::Email(_)));
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendLoginStart { attempt: a, email }
                if *a == attempt && email == "user@example.com"
            )));
            assert!(has(&fx, &AuthEffect::ClearSecrets));
        }
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn submit_empty_email_marks_required() {
    let (next, fx) = run(AuthState::Email(EmailField::empty()), AuthEvent::SubmitEmail);
    match next {
        AuthState::Email(field) => {
            assert_eq!(field.validity, ente_feature_auth::EmailValidity::Empty);
        }
        other => panic!("expected Email, got {other:?}"),
    }
    assert!(has(&fx, &AuthEffect::Focus(Field::Email)));
    assert!(!has_send(&fx));
}

#[test]
fn submit_malformed_email_marks_invalid() {
    for bad in [
        "no-at-sign",
        "a@b",
        "@b.co",
        "a@b.",
        "a @b.co",
        "user@example..com",
        "a@.b.co",
        "a@b.co.",
        "first..last@example.com",
        "user@-example.com",
        "user@example.123",
        "user@exam_ple.com",
    ] {
        let (next, fx) = run(
            AuthState::Email(EmailField::unchecked(bad.into())),
            AuthEvent::SubmitEmail,
        );
        match next {
            AuthState::Email(field) => assert_eq!(field.validity, ente_feature_auth::EmailValidity::Invalid, "{bad}"),
            other => panic!("expected Email, got {other:?}"),
        }
        assert!(!has_send(&fx), "{bad}");
    }
}

#[test]
fn zod_shaped_addresses_start_login() {
    // reason: pins the documented zod superset — single-letter TLDs and hyphenated
    // local parts submit; the server judges unknown domains, not the form.
    for good in [
        "user@example.com",
        "x@y.z",
        "user-@example.com",
        "user+tag@example.com",
        "first.last@sub.example.com",
        "user@example-.com",
    ] {
        let (next, fx) = run(
            AuthState::Email(EmailField::unchecked(good.into())),
            AuthEvent::SubmitEmail,
        );
        assert!(matches!(next, AuthState::Busy { .. }), "{good} should start login");
        assert!(has_send(&fx), "{good}");
    }
}

#[test]
fn email_restart_clears() {
    let (next, fx) = run(email(), AuthEvent::Restart);
    assert_eq!(next, AuthState::Email(EmailField::empty()));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn resumed_sign_in_wins_over_email() {
    let (next, fx) = run(
        email(),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: signed_in(),
        },
    );
    assert!(matches!(next, AuthState::SignedIn(_)));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn submit_six_digit_code_preserves_cooldown() {
    let timer = 41;
    let (next, fx) = run(
        code(ResendPhase::Cooldown { timer }),
        AuthEvent::SubmitCode { is_six_digits: true },
    );
    match next {
        AuthState::Busy { attempt, return_to } => {
            assert!(attempt > 0);
            assert!(matches!(
                *return_to,
                FormSnapshot::EmailCode {
                    resend: IdleResend::Cooldown { timer: t },
                    ..
                } if t == timer
            ));
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendCode { attempt: a } if *a == attempt
            )));
            assert!(has(&fx, &AuthEffect::ClearSecrets));
        }
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn submit_short_code_sends_nothing() {
    let (next, fx) = run(code(ResendPhase::Ready), AuthEvent::SubmitCode { is_six_digits: false });
    assert_eq!(next, code(ResendPhase::Ready));
    assert_eq!(fx, vec![AuthEffect::Redraw]);
    assert!(!has_send(&fx));
}

#[test]
fn submit_while_resend_sending_is_ignored() {
    let sending = code(ResendPhase::Sending { attempt: 9 });
    let (next, fx) = run(sending.clone(), AuthEvent::SubmitCode { is_six_digits: true });
    assert_eq!(next, sending);
    assert!(fx.is_empty());
}

#[test]
fn resend_from_ready_sends() {
    let (next, fx) = run(code(ResendPhase::Ready), AuthEvent::ResendCode);
    match next {
        AuthState::EmailCode {
            resend: ResendPhase::Sending { attempt },
            ..
        } => {
            assert!(attempt > 0);
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendResend { attempt: a } if *a == attempt
            )));
        }
        other => panic!("expected Sending, got {other:?}"),
    }
}

#[test]
fn resend_from_failed_resends() {
    let from = code(ResendPhase::Failed(
        ente_feature_auth::AuthErrorKind::NetworkUnavailable,
    ));
    let (next, fx) = run(from, AuthEvent::ResendCode);
    match next {
        AuthState::EmailCode {
            resend: ResendPhase::Sending { attempt },
            ..
        } => {
            assert!(attempt > 0);
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendResend { attempt: a } if *a == attempt
            )));
        }
        other => panic!("expected Sending, got {other:?}"),
    }
}

#[test]
fn resend_while_sending_or_cooldown_sends_nothing() {
    for from in [
        code(ResendPhase::Sending { attempt: 9 }),
        code(ResendPhase::Cooldown { timer: 9 }),
    ] {
        let (next, fx) = run(from.clone(), AuthEvent::ResendCode);
        assert_eq!(next, from);
        assert!(fx.is_empty());
        assert!(!has_send(&fx));
    }
}

#[test]
fn matching_resend_sent_arms_cooldown() {
    let (next, fx) = run(
        code(ResendPhase::Sending { attempt: 9 }),
        AuthEvent::EngineResendSent { attempt: 9 },
    );
    assert_eq!(next, code(ResendPhase::Cooldown { timer: 9 }));
    assert!(has(&fx, &AuthEffect::ArmResendCooldown { timer: 9, secs: 3 }));
}

#[test]
fn stale_resend_sent_is_ignored() {
    let sending = code(ResendPhase::Sending { attempt: 9 });
    for attempt in [8, 10] {
        let (next, fx) = run(sending.clone(), AuthEvent::EngineResendSent { attempt });
        assert_eq!(next, sending);
        assert!(fx.is_empty());
    }
}

#[test]
fn retryable_resend_error_surfaces_inline_and_reenables_resend() {
    let (next, fx) = run(
        code(ResendPhase::Sending { attempt: 9 }),
        AuthEvent::EngineError {
            attempt: Some(9),
            error: ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::IncorrectEmailCode),
        },
    );
    // reason: unlike official `verify.tsx:144-149` (no try/catch, stuck at "Sending..."),
    // the resend failure is shown inline and `ResendCode` works again at once.
    assert_eq!(
        next,
        AuthState::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: ResendPhase::Failed(ente_feature_auth::AuthErrorKind::IncorrectEmailCode),
            wrong: 1,
        }
    );
    assert_eq!(fx, vec![AuthEffect::Redraw]);
}

#[test]
fn nonretryable_resend_error_fails_to_fresh_email() {
    let error = ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::SessionExpired);
    let (next, fx) = run(
        code(ResendPhase::Sending { attempt: 9 }),
        AuthEvent::EngineError {
            attempt: Some(9),
            error: error.clone(),
        },
    );
    assert_eq!(
        next,
        AuthState::Failed {
            error,
            return_to: Box::new(FormSnapshot::Email(EmailField::empty())),
        }
    );
    assert!(has(&fx, &AuthEffect::ClearSecrets));
    assert!(has(&fx, &AuthEffect::DisarmResendCooldown));
}

#[test]
fn matching_resend_tick_ends_cooldown() {
    let (next, fx) = run(
        code(ResendPhase::Cooldown { timer: 9 }),
        AuthEvent::ResendTick { timer: 9 },
    );
    assert_eq!(next, code(ResendPhase::Ready));
    assert_eq!(fx, vec![AuthEffect::Redraw]);
}

#[test]
fn stale_resend_tick_is_ignored() {
    let cooling = code(ResendPhase::Cooldown { timer: 9 });
    let (next, fx) = run(cooling.clone(), AuthEvent::ResendTick { timer: 8 });
    assert_eq!(next, cooling);
    assert!(fx.is_empty());
}

#[test]
fn email_code_back_preserves_email_and_disarms() {
    let (next, fx) = run(code(ResendPhase::Cooldown { timer: 9 }), AuthEvent::Back);
    assert_eq!(next, AuthState::Email(EmailField::unchecked("user@example.com".into())));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
    assert!(has(&fx, &AuthEffect::DisarmResendCooldown));
    assert!(has(&fx, &AuthEffect::Focus(Field::Email)));
}

#[test]
fn email_code_restart_clears_and_disarms() {
    let (next, fx) = run(code(ResendPhase::Ready), AuthEvent::Restart);
    assert_eq!(next, AuthState::Email(EmailField::empty()));
    assert!(has(&fx, &AuthEffect::DisarmResendCooldown));
}

#[test]
fn incorrect_code_during_cooldown_survives_retry() {
    // reason: returning via `Retry`/`Back` after a wrong code must not reset the 3s
    // cooldown early, and a stale tick must not end the new window early.
    let cooling = code(ResendPhase::Cooldown { timer: 9 });
    let (busy, _) = run(cooling, AuthEvent::SubmitCode { is_six_digits: true });
    let busy_attempt = match &busy {
        AuthState::Busy { attempt, .. } => *attempt,
        other => panic!("expected Busy, got {other:?}"),
    };
    let (failed, _) = run(
        busy,
        AuthEvent::EngineError {
            attempt: Some(busy_attempt),
            error: ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::IncorrectEmailCode),
        },
    );
    match &failed {
        AuthState::Failed { return_to, .. } => assert!(matches!(
            **return_to,
            FormSnapshot::EmailCode {
                resend: IdleResend::Cooldown { timer: 9 },
                wrong: 1,
                ..
            }
        )),
        other => panic!("expected Failed, got {other:?}"),
    }
    let (back, _) = run(failed, AuthEvent::Retry);
    assert!(matches!(
        back,
        AuthState::EmailCode {
            resend: ResendPhase::Cooldown { timer: 9 },
            ..
        }
    ));
    let (ticked, fx) = run(back.clone(), AuthEvent::ResendTick { timer: 8 });
    assert_eq!(ticked, back, "a stale tick never ends a new cooldown early");
    assert!(fx.is_empty());
    let (ready, _) = run(back, AuthEvent::ResendTick { timer: 9 });
    assert_eq!(
        ready,
        AuthState::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: ResendPhase::Ready,
            wrong: 1,
        }
    );
}

#[test]
fn leaving_email_code_for_password_disarms() {
    let cooling = code(ResendPhase::Cooldown { timer: 9 });
    let (busy, _) = run(cooling, AuthEvent::SubmitCode { is_six_digits: true });
    let busy_attempt = match &busy {
        AuthState::Busy { attempt, .. } => *attempt,
        other => panic!("expected Busy, got {other:?}"),
    };
    let (next, fx) = run(
        busy,
        AuthEvent::EngineAuthChanged {
            attempt: Some(busy_attempt),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert!(matches!(next, AuthState::Password { .. }));
    assert!(has(&fx, &AuthEffect::DisarmResendCooldown));
}

#[test]
fn submit_password_sends() {
    let (next, fx) = run(
        AuthState::Password {
            email: "user@example.com".into(),
        },
        AuthEvent::SubmitPassword { non_empty: true },
    );
    match next {
        AuthState::Busy { attempt, .. } => {
            assert!(attempt > 0);
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendPassword { attempt: a } if *a == attempt
            )));
            assert!(has(&fx, &AuthEffect::ClearSecrets));
        }
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn submit_empty_password_sends_nothing() {
    let from = AuthState::Password {
        email: "user@example.com".into(),
    };
    let (next, fx) = run(from.clone(), AuthEvent::SubmitPassword { non_empty: false });
    assert_eq!(next, from);
    assert!(!has_send(&fx));
}

#[test]
fn forgot_password_starts_account_recovery() {
    let (next, fx) = run(
        AuthState::Password {
            email: "user@example.com".into(),
        },
        AuthEvent::RecoverAccount,
    );
    match next {
        AuthState::Busy { attempt, .. } => {
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendStartAccountRecovery { attempt: a } if *a == attempt
            )));
        }
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn password_back_restores_email() {
    let (next, fx) = run(
        AuthState::Password {
            email: "user@example.com".into(),
        },
        AuthEvent::Back,
    );
    assert_eq!(next, AuthState::Email(EmailField::unchecked("user@example.com".into())));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}
