//! Post-recovery password reset (`docs/design/auth.md` §2.1, §3.6).
//!
//! Official `web/packages/accounts/pages/recover.tsx:71` routes a successful account
//! recovery to `/change-password?op=reset`; `change-password.tsx:77-88` renders
//! `NewPasswordForm` with the `SetPasswordForm` presentation and only leaves for the
//! gallery after `changePassword` succeeds. The form has no back action.

use crate::machine::{
    AuthEffect, AuthEvent, AuthState, EmailField, EngineAuthState, Field, FormSnapshot, SignedInSession, next_attempt,
};
use crate::step::resumed_signed_in;

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn change_password(
    email: &str,
    session: SignedInSession,
    event: &AuthEvent,
) -> (AuthState, Vec<AuthEffect>) {
    let here = || AuthState::ChangePassword {
        email: email.into(),
        session,
    };
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        AuthEvent::SubmitNewPassword { non_empty: true } => {
            let attempt = next_attempt();
            (
                AuthState::Busy {
                    attempt,
                    return_to: Box::new(FormSnapshot::ChangePassword {
                        email: email.into(),
                        session,
                    }),
                },
                // reason: the new password stays in the view's secure buffer while the
                // command runs, so a retryable failure can be corrected without losing
                // the typed value (official formik retains it, `NewPasswordForm.tsx:62-80`).
                vec![AuthEffect::SendNewPassword { attempt }, AuthEffect::Redraw],
            )
        }
        AuthEvent::SubmitNewPassword { non_empty: false } => (
            here(),
            // reason: an incomplete submit only arms the view-owned `Required` hint.
            vec![AuthEffect::Redraw],
        ),
        AuthEvent::SessionStorage(storage) if session.storage.is_none() => (
            AuthState::ChangePassword {
                email: email.into(),
                session: SignedInSession {
                    storage: Some(*storage),
                    ..session
                },
            },
            vec![AuthEffect::Redraw],
        ),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedOut,
        } => (
            AuthState::Email(EmailField::empty()),
            vec![
                AuthEffect::ClearSecrets,
                AuthEffect::Redraw,
                AuthEffect::Focus(Field::Email),
            ],
        ),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        } => resumed_signed_in(*user_id, false),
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
        | AuthEvent::ResendCode
        | AuthEvent::ResendTick { .. }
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
