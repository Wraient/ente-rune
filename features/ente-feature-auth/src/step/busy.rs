//! `Busy` and `Failed` transitions (`docs/design/auth.md` §3.1).
//!
//! Official behaviour: inline field errors on wrong/expired/rate-limited codes
//! (`VerifyEmailForm.tsx`, `TwoFactorForm.tsx:43`, `CredentialsForm.tsx`),
//! session-expired restart (`dialog.ts:8`), save-failure copy (§3.4).

use crate::error::AuthError;
use crate::machine::{Attempt, AuthEffect, AuthEvent, AuthState, EmailField, EngineAuthState, Field, FormSnapshot};
use crate::step::{
    arrival, bumps_wrong, fresh_email_effects, restore, resumed_signed_in, tick_snapshot, two_factor_origin,
};

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn busy(attempt: Attempt, return_to: &FormSnapshot, event: AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    let here = || AuthState::Busy {
        attempt,
        return_to: Box::new(return_to.clone()),
    };
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(&error),
        AuthEvent::EngineAuthChanged {
            attempt: Some(a),
            state: engine,
        } if a == attempt => arrival(return_to, &engine),
        AuthEvent::EngineTwoFactorRecoveryReady { attempt: a, kind } if a == attempt => {
            // reason: entering `Recovery` leaves the email-code stage, so an armed
            // resend timer is disarmed (`docs/design/auth.md` §3.2).
            let mut fx = Vec::new();
            if matches!(return_to, FormSnapshot::EmailCode { .. }) {
                fx.push(AuthEffect::DisarmResendCooldown);
            }
            fx.push(AuthEffect::Redraw);
            fx.push(AuthEffect::Focus(Field::RecoveryKey));
            (
                AuthState::Recovery {
                    email: return_to.email().into(),
                    kind: crate::machine::RecoveryKind::TwoFactor(kind),
                    origin: two_factor_origin(return_to),
                },
                fx,
            )
        }
        AuthEvent::EngineError {
            attempt: Some(a),
            error,
        } if a == attempt => {
            // An unsupported action (Forgot password) returns to the form it came from with
            // the fixed message; clearing to an empty email would discard the email/code
            // progress and strand the user. Other restart-only errors keep the email reset.
            if error.retryable() || error.kind() == crate::error::AuthErrorKind::Unsupported {
                let mut snapshot = return_to.clone();
                if let FormSnapshot::EmailCode { wrong, .. } = &mut snapshot
                    && bumps_wrong(error.kind())
                {
                    *wrong += 1;
                }
                (
                    AuthState::Failed {
                        error,
                        return_to: Box::new(snapshot),
                    },
                    vec![AuthEffect::ClearSecrets, AuthEffect::Redraw],
                )
            } else {
                (
                    AuthState::Failed {
                        error,
                        return_to: Box::new(FormSnapshot::Email(EmailField::empty())),
                    },
                    fresh_email_effects(return_to),
                )
            }
        }
        AuthEvent::ResendTick { timer } => match tick_snapshot(return_to, timer) {
            Some(snapshot) => (
                AuthState::Busy {
                    attempt,
                    return_to: Box::new(snapshot),
                },
                vec![],
            ),
            None => (here(), vec![]),
        },
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        } => resumed_signed_in(user_id, matches!(return_to, FormSnapshot::EmailCode { .. })),
        AuthEvent::EngineAuthChanged { .. }
        | AuthEvent::EngineResendSent { .. }
        | AuthEvent::EnginePasskeyPending { .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { .. }
        | AuthEvent::EngineError { .. } => {
            // reason: a stale completion (wrong attempt) or an `attempt: None` change
            // other than a resumed sign-in changes nothing.
            (here(), vec![])
        }
        AuthEvent::SessionStorage(_)
        | AuthEvent::EditEmail(_)
        | AuthEvent::SubmitEmail
        | AuthEvent::SubmitCode { .. }
        | AuthEvent::SubmitPassword { .. }
        | AuthEvent::ResendCode
        | AuthEvent::OpenPasskey
        | AuthEvent::CheckPasskeyStatus
        | AuthEvent::PasskeyPollExpired { .. }
        | AuthEvent::PasskeyDeepLinkArrived
        | AuthEvent::RecoverAccount
        | AuthEvent::RecoverTwoFactor(_)
        | AuthEvent::SubmitRecovery { .. }
        | AuthEvent::ShowNoRecoveryKeyHelp
        | AuthEvent::DismissHelp
        | AuthEvent::Back
        | AuthEvent::Retry
        | AuthEvent::Restart
        | AuthEvent::RequestSignOut
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut => (here(), vec![]),
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn failed(error: &AuthError, return_to: &FormSnapshot, event: &AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    let here = || AuthState::Failed {
        error: error.clone(),
        return_to: Box::new(return_to.clone()),
    };
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        AuthEvent::Retry | AuthEvent::Back if error.retryable() => {
            let (next, focus) = restore(return_to);
            let mut fx = vec![AuthEffect::Redraw];
            if let Some(field) = focus {
                fx.push(AuthEffect::Focus(field));
            }
            (next, fx)
        }
        AuthEvent::Back | AuthEvent::Restart => (AuthState::Email(EmailField::empty()), fresh_email_effects(return_to)),
        AuthEvent::ResendTick { timer } => match tick_snapshot(return_to, *timer) {
            Some(snapshot) => (
                AuthState::Failed {
                    error: error.clone(),
                    return_to: Box::new(snapshot),
                },
                vec![],
            ),
            None => (here(), vec![]),
        },
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        } => resumed_signed_in(*user_id, matches!(return_to, FormSnapshot::EmailCode { .. })),
        AuthEvent::Retry => {
            // reason: `Retry` on a restart-only error is disabled (the flow ended
            // server-side); only `Back`/`Restart` to a fresh email can proceed.
            (here(), vec![])
        }
        AuthEvent::EngineAuthChanged { .. }
        | AuthEvent::EngineResendSent { .. }
        | AuthEvent::EnginePasskeyPending { .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { .. }
        | AuthEvent::EngineError { .. }
        | AuthEvent::SessionStorage(_)
        | AuthEvent::EditEmail(_)
        | AuthEvent::SubmitEmail
        | AuthEvent::SubmitCode { .. }
        | AuthEvent::SubmitPassword { .. }
        | AuthEvent::ResendCode
        | AuthEvent::OpenPasskey
        | AuthEvent::CheckPasskeyStatus
        | AuthEvent::PasskeyPollExpired { .. }
        | AuthEvent::PasskeyDeepLinkArrived
        | AuthEvent::RecoverAccount
        | AuthEvent::RecoverTwoFactor(_)
        | AuthEvent::SubmitRecovery { .. }
        | AuthEvent::ShowNoRecoveryKeyHelp
        | AuthEvent::DismissHelp
        | AuthEvent::RequestSignOut
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut => (here(), vec![]),
    }
}
