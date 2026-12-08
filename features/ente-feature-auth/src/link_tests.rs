//! Engine-adapter pins: the typed failure taxonomy keeps upstream copy, and the resend timer
//! is one-shot (armed only by a resend answer, disarms as it fires).

use super::*;

#[test]
fn typed_engine_failures_keep_the_upstream_error_copy() {
    // Upstream: verify.tsx:133 (code), verify-master-password.ts:63 (password).
    for (kind, expected) in [
        (AuthFailureKind::IncorrectPassword, AuthErrorKind::IncorrectPassword),
        (AuthFailureKind::IncorrectEmailCode, AuthErrorKind::IncorrectEmailCode),
        (AuthFailureKind::EmailCodeExpired, AuthErrorKind::EmailCodeExpired),
        (AuthFailureKind::EmailRateLimited, AuthErrorKind::EmailRateLimited),
        (AuthFailureKind::IncorrectTotp, AuthErrorKind::IncorrectTotp),
        (AuthFailureKind::TotpRateLimited, AuthErrorKind::TotpRateLimited),
        // Official `recover.tsx:60-78` surfaces every recovery failure as the
        // field error (`incorrect_recovery_key`), never a generic page.
        (
            AuthFailureKind::IncorrectRecoveryKey,
            AuthErrorKind::IncorrectRecoveryKey,
        ),
        (AuthFailureKind::SessionExpired, AuthErrorKind::SessionExpired),
        (AuthFailureKind::NotRegistered, AuthErrorKind::NotRegistered),
        (AuthFailureKind::SignupIncomplete, AuthErrorKind::SignupIncomplete),
        (AuthFailureKind::Network, AuthErrorKind::NetworkUnavailable),
        (AuthFailureKind::SaveFailed, AuthErrorKind::SaveFailed),
        (AuthFailureKind::Other, AuthErrorKind::Transient),
    ] {
        assert_eq!(classify(kind), expected);
    }
    assert!(AuthErrorKind::EmailCodeExpired.is_retryable());
    assert!(!AuthErrorKind::SessionExpired.is_retryable());
    // A 429 leaves the vendored `LoginFlow` in `State::SecondFactor`, so the form stays
    // retryable like Electron (`TwoFactorForm.tsx:37-45`); only the session end is final.
    assert!(AuthErrorKind::TotpRateLimited.is_retryable());
    assert!(!AuthErrorKind::SaveFailed.is_retryable());
}

#[test]
fn the_resend_timer_is_one_shot() {
    let mut timer = ResendTimer::Idle;
    assert!(timer_step(&mut timer, TimerEvent::Arm { timer: 4, secs: 3 }, 10.0).is_none());
    assert_eq!(timer_due(&timer), Some(13.0));
    assert!(timer_step(&mut timer, TimerEvent::Poll, 12.9).is_none());
    assert!(matches!(
        timer_step(&mut timer, TimerEvent::Poll, 13.0),
        Some(AuthEvent::ResendTick { timer: 4 })
    ));
    assert_eq!(timer_due(&timer), None, "a fired cooldown stays disarmed");
    assert!(timer_step(&mut timer, TimerEvent::Disarm, 14.0).is_none());
}
