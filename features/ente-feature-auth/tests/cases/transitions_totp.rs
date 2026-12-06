//! TOTP second-factor Busy transitions (slice 98a): correction retention, expiry,
//! and leaving the stage for the password screen.

#![forbid(unsafe_code)]

use crate::common::{has, run, totp_opts};
use ente_feature_auth::{
    AuthEffect, AuthError, AuthErrorKind, AuthEvent, AuthState, EmailField, EngineAuthState, Field, FormSnapshot,
};

fn busy(return_to: FormSnapshot, attempt: u64) -> AuthState {
    AuthState::Busy {
        attempt,
        return_to: Box::new(return_to),
    }
}

#[test]
fn incorrect_totp_keeps_the_code_and_refocuses() {
    // #65: a wrong TOTP code returns to its screen with the code still in the view's
    // zeroizing buffer, so the failing submit must not emit `ClearSecrets`; the error
    // is shown under the boxes with the last digit focused (`OTPField.tsx:76-93`).
    let attempt = ente_feature_auth::next_attempt();
    let from = busy(FormSnapshot::SecondFactor(totp_opts()), attempt);
    let (next, fx) = run(
        from,
        AuthEvent::EngineError {
            attempt: Some(attempt),
            error: AuthError::new(AuthErrorKind::IncorrectTotp),
        },
    );
    match next {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::IncorrectTotp);
            assert!(matches!(return_to.as_ref(), FormSnapshot::SecondFactor(_)));
        }
        other => panic!("expected Failed over SecondFactor, got {other:?}"),
    }
    assert_eq!(fx, [AuthEffect::Redraw, AuthEffect::Focus(Field::Code)]);
}

#[test]
fn rate_limited_totp_keeps_the_code_and_stays_retryable() {
    // A 429 leaves the vendored `LoginFlow` in `State::SecondFactor`, so Electron shows
    // `generic_error` and leaves the form submittable (`TwoFactorForm.tsx:37-45`,
    // `verify.tsx:55-61`): the code stays for a correction-free retry.
    let attempt = ente_feature_auth::next_attempt();
    let from = busy(FormSnapshot::SecondFactor(totp_opts()), attempt);
    let (next, fx) = run(
        from,
        AuthEvent::EngineError {
            attempt: Some(attempt),
            error: AuthError::new(AuthErrorKind::TotpRateLimited),
        },
    );
    match &next {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::TotpRateLimited);
            assert!(error.retryable());
            assert_eq!(error.kind().copy(), "Something went wrong");
            assert!(matches!(return_to.as_ref(), FormSnapshot::SecondFactor(_)));
        }
        other => panic!("expected Failed over SecondFactor, got {other:?}"),
    }
    assert_eq!(fx, [AuthEffect::Redraw, AuthEffect::Focus(Field::Code)]);
    assert!(!has(&fx, &AuthEffect::ClearSecrets));

    // One Verify press chains Retry and resubmits the retained six digits.
    let mut view = ente_feature_auth::LoginView::new(next);
    view.set_code("123456");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::Retry, AuthEvent::SubmitCode { is_six_digits: true }]
    );
}

#[test]
fn expired_totp_session_is_restart_only_and_clears_the_code() {
    let attempt = ente_feature_auth::next_attempt();
    let from = busy(FormSnapshot::SecondFactor(totp_opts()), attempt);
    let (next, fx) = run(
        from,
        AuthEvent::EngineError {
            attempt: Some(attempt),
            error: AuthError::new(AuthErrorKind::SessionExpired),
        },
    );
    match &next {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::SessionExpired);
            assert!(!error.retryable());
            assert!(matches!(
                return_to.as_ref(),
                FormSnapshot::Email(field) if field.text.is_empty()
            ));
        }
        other => panic!("expected the restart-only failure, got {other:?}"),
    }
    assert!(has(&fx, &AuthEffect::ClearSecrets));
    // The only action is Start over; it lands on the empty email form.
    let (restart, _) = run(next, AuthEvent::Restart);
    assert!(matches!(restart, AuthState::Email(EmailField { text, .. }) if text.is_empty()));
}

#[test]
fn totp_password_challenge_drops_the_retained_code() {
    // The email-OTT + TOTP path continues at the password screen; a code kept for
    // correction must not survive that stage change.
    let attempt = ente_feature_auth::next_attempt();
    let (next, fx) = run(
        busy(FormSnapshot::SecondFactor(totp_opts()), attempt),
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert!(matches!(next, AuthState::Password { .. }));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
    assert!(has(&fx, &AuthEffect::Focus(Field::Password)));
}
