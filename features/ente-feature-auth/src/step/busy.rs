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
        AuthEvent::EnginePasswordChanged { attempt: a }
            if a == attempt && matches!(return_to, FormSnapshot::ChangePassword { .. }) =>
        {
            // The reset updated the SRP verifier and key attributes; the saved recovery
            // session becomes the app's signed-in session.
            if let FormSnapshot::ChangePassword { session, .. } = return_to {
                (
                    AuthState::SignedIn(*session),
                    vec![AuthEffect::ClearSecrets, AuthEffect::Redraw],
                )
            } else {
                (here(), vec![])
            }
        }
        AuthEvent::EngineError {
            attempt: Some(a),
            error,
        } if a == attempt => {
            // Other restart-only errors keep the empty-email reset.
            if error.kind().restores_form() {
                let mut snapshot = return_to.clone();
                if let FormSnapshot::EmailCode { wrong, .. } = &mut snapshot
                    && bumps_wrong(error.kind())
                {
                    *wrong += 1;
                }
                // reason: the TOTP screen keeps its code for correction (#65), so a
                // retryable error there neither clears the buffer nor loses focus; the
                // error is shown under the boxes with the last digit focused, matching
                // `OTPField.tsx:76-93` (which selects it) as far as Rune focus goes.
                // The recovery-key screen keeps its key the same way: official
                // formik retains the value (`RecoveryForm.tsx:80-93`), and a
                // 24-word key must survive a correctable `Incorrect recovery key`
                // for editing. Every other retryable failure wipes the buffer.
                let keeps_secret_for_correction = error.retryable()
                    && matches!(
                        return_to,
                        FormSnapshot::SecondFactor(_)
                            | FormSnapshot::Recovery { .. }
                            | FormSnapshot::ChangePassword { .. }
                    );
                let mut fx = Vec::new();
                if !keeps_secret_for_correction {
                    fx.push(AuthEffect::ClearSecrets);
                }
                fx.push(AuthEffect::Redraw);
                if matches!(return_to, FormSnapshot::SecondFactor(_)) {
                    fx.push(AuthEffect::Focus(Field::Code));
                } else if matches!(return_to, FormSnapshot::Recovery { .. }) {
                    fx.push(AuthEffect::Focus(Field::RecoveryKey));
                }
                (
                    AuthState::Failed {
                        error,
                        return_to: Box::new(snapshot),
                    },
                    fx,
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
        // Still-pending deep-link check: restore the waiting form it came from.
        AuthEvent::EnginePasskeyPending { attempt: a }
            if a == attempt && matches!(return_to, FormSnapshot::PasskeyWaiting { .. }) =>
        {
            let (next, focus) = restore(return_to);
            let mut fx = vec![AuthEffect::Redraw];
            if let Some(field) = focus {
                fx.push(AuthEffect::Focus(field));
            }
            (next, fx)
        }
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        } => resumed_signed_in(user_id, matches!(return_to, FormSnapshot::EmailCode { .. })),
        AuthEvent::EngineAuthChanged { .. }
        | AuthEvent::EnginePasswordChanged { .. }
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
        | AuthEvent::SubmitNewPassword { .. }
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
        | AuthEvent::CancelSignOut
        | AuthEvent::LogoutNotAdmitted => (here(), vec![]),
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
        AuthEvent::Retry | AuthEvent::Back if error.kind().restores_form() => {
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
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::EngineResendSent { .. }
        | AuthEvent::EnginePasskeyPending { .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { .. }
        | AuthEvent::EngineError { .. }
        | AuthEvent::SessionStorage(_)
        | AuthEvent::EditEmail(_)
        | AuthEvent::SubmitEmail
        | AuthEvent::SubmitCode { .. }
        | AuthEvent::SubmitPassword { .. }
        | AuthEvent::SubmitNewPassword { .. }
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
        | AuthEvent::CancelSignOut
        | AuthEvent::LogoutNotAdmitted => (here(), vec![]),
    }
}
