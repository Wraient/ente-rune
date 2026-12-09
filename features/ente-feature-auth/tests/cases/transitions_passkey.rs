//! Passkey waiting transitions (slice 98b): deep-link pending restore and the
//! failed-screen retry chain.

#![forbid(unsafe_code)]

use crate::common::{both_opts, passkey_only_opts, run};
use ente_feature_auth::{AuthEffect, AuthError, AuthErrorKind, AuthEvent, AuthState, FormSnapshot, PasskeyPhase};

fn waiting() -> AuthState {
    AuthState::PasskeyWaiting {
        prior: both_opts(),
        phase: PasskeyPhase::Waiting,
    }
}

#[test]
fn failed_waiting_retry_then_check_starts_the_poll() {
    // The waiting screen's buttons chain `Retry` before their action on a
    // `Failed` over the waiting form; the chain must land in `Checking` with
    // exactly one poll send.
    let failed = AuthState::Failed {
        error: AuthError::new(AuthErrorKind::NetworkUnavailable),
        return_to: Box::new(FormSnapshot::PasskeyWaiting {
            prior: both_opts(),
            phase: PasskeyPhase::Waiting,
        }),
    };
    let (restored, _) = run(failed.clone(), AuthEvent::Retry);
    assert_eq!(restored, waiting());
    let (checking, fx) = run(restored, AuthEvent::CheckPasskeyStatus);
    assert!(matches!(
        checking,
        AuthState::PasskeyWaiting {
            phase: PasskeyPhase::Checking { .. },
            ..
        }
    ));
    assert_eq!(
        fx.iter()
            .filter(|e| matches!(e, AuthEffect::SendPollPasskey { .. }))
            .count(),
        1,
        "{fx:?}"
    );
    // Without the chain, the bare action on `Failed` is ignored (the bug this pins).
    let (still, fx) = run(failed, AuthEvent::CheckPasskeyStatus);
    assert!(matches!(still, AuthState::Failed { .. }));
    assert!(fx.is_empty(), "{fx:?}");
}

#[test]
fn deep_link_pending_answer_restores_the_waiting_form() {
    // The deep-link check re-polls server-side; a still-pending answer must
    // restore the waiting snapshot instead of stranding the form in `Busy`.
    let (busy, _) = run(waiting(), AuthEvent::PasskeyDeepLinkArrived);
    let attempt = match &busy {
        AuthState::Busy { attempt, .. } => *attempt,
        other => panic!("expected Busy, got {other:?}"),
    };
    let (next, fx) = run(busy, AuthEvent::EnginePasskeyPending { attempt });
    assert_eq!(next, waiting(), "{fx:?}");
    // A pending answer for another attempt changes nothing.
    let (again, fx) = run(
        AuthState::Busy {
            attempt,
            return_to: Box::new(FormSnapshot::PasskeyWaiting {
                prior: passkey_only_opts(),
                phase: PasskeyPhase::Waiting,
            }),
        },
        AuthEvent::EnginePasskeyPending { attempt: attempt + 1 },
    );
    assert!(matches!(again, AuthState::Busy { attempt: live, .. } if live == attempt));
    assert!(fx.is_empty(), "a stale pending answer is silent: {fx:?}");
}

#[test]
fn deep_link_on_failed_waiting_form_rechecks() {
    // A finish link landing on an error over the waiting form restores the form
    // and launches the check instead of dropping the payload silently.
    let failed = AuthState::Failed {
        error: AuthError::new(AuthErrorKind::NetworkUnavailable),
        return_to: Box::new(FormSnapshot::PasskeyWaiting {
            prior: both_opts(),
            phase: PasskeyPhase::Waiting,
        }),
    };
    let (next, fx) = run(failed, AuthEvent::PasskeyDeepLinkArrived);
    assert!(matches!(next, AuthState::Busy { .. }), "{fx:?}");
    assert!(
        fx.iter().any(|e| matches!(e, AuthEffect::SendPasskeyDeepLink { .. })),
        "{fx:?}"
    );
    assert!(
        !fx.iter().any(|e| matches!(e, AuthEffect::DropDeepLink)),
        "the payload is consumed by the check, not dropped: {fx:?}"
    );
}
