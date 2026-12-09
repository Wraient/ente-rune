//! `Booting`, `Email`, `EmailCode`, `Password` transitions (`docs/design/auth.md` §3.1).
//!
//! Official behaviour: email entry and validation (`LoginContents.tsx:51-118`,
//! `LoginForm.tsx:13-80`), OTT verify + 3s resend (`verify.tsx:49-225`,
//! `VerifyEmailForm.tsx:17-127`), SRP password (`credentials.tsx:79-380`,
//! `CredentialsForm.tsx:15-91`), account-recovery start (`recover.tsx:25-85`).

use crate::machine::{
    AuthEffect, AuthEvent, AuthState, EmailField, EmailValidity, EngineAuthState, Field, FormSnapshot, IdleResend,
    ResendPhase, SignedInSession, email_validity, next_attempt,
};
use crate::step::{RESEND_COOLDOWN_SECS, resumed_signed_in};

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn booting(event: AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    match event {
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        } => (
            AuthState::SignedIn(SignedInSession {
                user_id,
                resumed: true,
                storage: None,
            }),
            vec![AuthEffect::Redraw],
        ),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedOut,
        } => (
            AuthState::Email(EmailField::empty()),
            vec![AuthEffect::Redraw, AuthEffect::Focus(Field::Email)],
        ),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignOutFailed,
        } => (AuthState::SignOutFailed, vec![AuthEffect::Redraw]),
        // A second instance owns the profile (`AlreadyRunning`): terminal like a dead
        // worker, but with its own copy (`is_boot_fatal`). The official desktop focuses the
        // first instance instead (`desktop/src/main.ts:42-46,62-66` @82415edd).
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(&error),
        AuthEvent::EngineError { attempt: None, error } => (
            AuthState::Failed {
                error,
                return_to: Box::new(FormSnapshot::Email(EmailField::empty())),
            },
            vec![AuthEffect::Redraw],
        ),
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
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::SubmitNewPassword { .. }
        | AuthEvent::LogoutNotAdmitted => (AuthState::Booting, vec![]),
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn email(field: &EmailField, event: AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(&error),
        AuthEvent::EditEmail(text) => (AuthState::Email(EmailField::unchecked(text)), vec![AuthEffect::Redraw]),
        AuthEvent::SubmitEmail if !field.text.is_empty() && email_validity(&field.text) == EmailValidity::Unchecked => {
            let attempt = next_attempt();
            (
                AuthState::Busy {
                    attempt,
                    return_to: Box::new(FormSnapshot::Email(field.clone())),
                },
                vec![
                    AuthEffect::SendLoginStart {
                        attempt,
                        email: field.text.clone(),
                    },
                    AuthEffect::ClearSecrets,
                    AuthEffect::Redraw,
                ],
            )
        }
        AuthEvent::SubmitEmail => (
            AuthState::Email(EmailField {
                text: field.text.clone(),
                validity: email_validity(&field.text),
            }),
            vec![AuthEffect::Redraw, AuthEffect::Focus(Field::Email)],
        ),
        AuthEvent::Restart => (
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
        } => resumed_signed_in(user_id, false),
        AuthEvent::EngineAuthChanged { .. }
        | AuthEvent::EngineResendSent { .. }
        | AuthEvent::EnginePasskeyPending { .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { .. }
        | AuthEvent::EngineError { .. }
        | AuthEvent::SessionStorage(_)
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
        | AuthEvent::RequestSignOut
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::SubmitNewPassword { .. }
        | AuthEvent::LogoutNotAdmitted => (AuthState::Email(field.clone()), vec![]),
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn email_code(
    email: &str,
    purpose: crate::machine::FlowPurpose,
    resend: ResendPhase,
    wrong: u32,
    event: AuthEvent,
) -> (AuthState, Vec<AuthEffect>) {
    let here = || AuthState::EmailCode {
        email: email.into(),
        purpose,
        resend,
        wrong,
    };
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(&error),
        AuthEvent::SubmitCode { is_six_digits: true } if IdleResend::from_phase(resend).is_some() => {
            let attempt = next_attempt();
            // reason: the guard proves `from_phase` is `Some`; `Sending` can never be
            // stored because submit and resend are mutually exclusive.
            let stored = IdleResend::from_phase(resend).unwrap_or(IdleResend::Ready);
            (
                AuthState::Busy {
                    attempt,
                    return_to: Box::new(FormSnapshot::EmailCode {
                        email: email.into(),
                        purpose,
                        resend: stored,
                        wrong,
                    }),
                },
                vec![
                    AuthEffect::SendCode { attempt },
                    AuthEffect::ClearSecrets,
                    AuthEffect::Redraw,
                ],
            )
        }
        AuthEvent::SubmitCode { is_six_digits: false } if !matches!(resend, ResendPhase::Sending { .. }) => {
            (here(), vec![AuthEffect::Redraw])
        }
        AuthEvent::ResendCode if matches!(resend, ResendPhase::Ready | ResendPhase::Failed(_)) => {
            let attempt = next_attempt();
            (
                AuthState::EmailCode {
                    email: email.into(),
                    purpose,
                    resend: ResendPhase::Sending { attempt },
                    wrong,
                },
                vec![AuthEffect::SendResend { attempt }, AuthEffect::Redraw],
            )
        }
        AuthEvent::EngineResendSent { attempt } if matches!(resend, ResendPhase::Sending { attempt: e } if e == attempt) => {
            (
                AuthState::EmailCode {
                    email: email.into(),
                    purpose,
                    resend: ResendPhase::Cooldown { timer: attempt },
                    wrong,
                },
                vec![
                    AuthEffect::ArmResendCooldown {
                        timer: attempt,
                        secs: RESEND_COOLDOWN_SECS,
                    },
                    AuthEffect::Redraw,
                ],
            )
        }
        AuthEvent::EngineError {
            attempt: Some(a),
            error,
        } if matches!(resend, ResendPhase::Sending { attempt: e } if e == a) => {
            if error.retryable() {
                let kind = error.kind();
                (
                    AuthState::EmailCode {
                        email: email.into(),
                        purpose,
                        resend: ResendPhase::Failed(kind),
                        wrong: if crate::step::bumps_wrong(kind) {
                            wrong + 1
                        } else {
                            wrong
                        },
                    },
                    vec![AuthEffect::Redraw],
                )
            } else {
                (
                    AuthState::Failed {
                        error,
                        return_to: Box::new(FormSnapshot::Email(EmailField::empty())),
                    },
                    vec![
                        AuthEffect::ClearSecrets,
                        AuthEffect::DisarmResendCooldown,
                        AuthEffect::Redraw,
                    ],
                )
            }
        }
        AuthEvent::ResendTick { timer } if matches!(resend, ResendPhase::Cooldown { timer: t } if t == timer) => (
            AuthState::EmailCode {
                email: email.into(),
                purpose,
                resend: ResendPhase::Ready,
                wrong,
            },
            vec![AuthEffect::Redraw],
        ),
        AuthEvent::Back => (
            AuthState::Email(EmailField::unchecked(email.into())),
            vec![
                AuthEffect::ClearSecrets,
                AuthEffect::DisarmResendCooldown,
                AuthEffect::Redraw,
                AuthEffect::Focus(Field::Email),
            ],
        ),
        AuthEvent::Restart => (
            AuthState::Email(EmailField::empty()),
            vec![
                AuthEffect::ClearSecrets,
                AuthEffect::DisarmResendCooldown,
                AuthEffect::Redraw,
                AuthEffect::Focus(Field::Email),
            ],
        ),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        } => resumed_signed_in(user_id, true),
        AuthEvent::SubmitCode { .. }
        | AuthEvent::ResendCode
        | AuthEvent::EngineResendSent { .. }
        | AuthEvent::EngineError { .. }
        | AuthEvent::ResendTick { .. } => {
            // reason: `SubmitCode` is disabled while a resend is in flight and `ResendCode`
            // while `Sending`/`Cooldown`; a stale or mismatched engine answer or tick for a
            // timer this state no longer holds changes nothing.
            (here(), vec![])
        }
        AuthEvent::EngineAuthChanged { .. }
        | AuthEvent::EnginePasskeyPending { .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { .. }
        | AuthEvent::SessionStorage(_)
        | AuthEvent::EditEmail(_)
        | AuthEvent::SubmitEmail
        | AuthEvent::SubmitPassword { .. }
        | AuthEvent::OpenPasskey
        | AuthEvent::CheckPasskeyStatus
        | AuthEvent::PasskeyPollExpired { .. }
        | AuthEvent::PasskeyDeepLinkArrived
        | AuthEvent::RecoverAccount
        | AuthEvent::RecoverTwoFactor(_)
        | AuthEvent::SubmitRecovery { .. }
        | AuthEvent::ShowNoRecoveryKeyHelp
        | AuthEvent::DismissHelp
        | AuthEvent::Retry
        | AuthEvent::RequestSignOut
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::SubmitNewPassword { .. }
        | AuthEvent::LogoutNotAdmitted => (here(), vec![]),
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn password(email: &str, event: &AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        AuthEvent::SubmitPassword { non_empty: true } => {
            let attempt = next_attempt();
            (
                AuthState::Busy {
                    attempt,
                    return_to: Box::new(FormSnapshot::Password { email: email.into() }),
                },
                vec![
                    AuthEffect::SendPassword { attempt },
                    AuthEffect::ClearSecrets,
                    AuthEffect::Redraw,
                ],
            )
        }
        AuthEvent::SubmitPassword { non_empty: false } => {
            (AuthState::Password { email: email.into() }, vec![AuthEffect::Redraw])
        }
        AuthEvent::RecoverAccount => {
            let attempt = next_attempt();
            (
                AuthState::Busy {
                    attempt,
                    return_to: Box::new(FormSnapshot::Password { email: email.into() }),
                },
                vec![
                    AuthEffect::SendStartAccountRecovery { attempt },
                    AuthEffect::ClearSecrets,
                    AuthEffect::Redraw,
                ],
            )
        }
        AuthEvent::Back => (
            AuthState::Email(EmailField::unchecked(email.into())),
            vec![
                AuthEffect::ClearSecrets,
                AuthEffect::Redraw,
                AuthEffect::Focus(Field::Email),
            ],
        ),
        AuthEvent::Restart => (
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
        | AuthEvent::EngineResendSent { .. }
        | AuthEvent::EnginePasskeyPending { .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { .. }
        | AuthEvent::EngineError { .. }
        | AuthEvent::SessionStorage(_)
        | AuthEvent::EditEmail(_)
        | AuthEvent::SubmitEmail
        | AuthEvent::SubmitCode { .. }
        | AuthEvent::ResendCode
        | AuthEvent::ResendTick { .. }
        | AuthEvent::OpenPasskey
        | AuthEvent::CheckPasskeyStatus
        | AuthEvent::PasskeyPollExpired { .. }
        | AuthEvent::PasskeyDeepLinkArrived
        | AuthEvent::RecoverTwoFactor(_)
        | AuthEvent::SubmitRecovery { .. }
        | AuthEvent::ShowNoRecoveryKeyHelp
        | AuthEvent::DismissHelp
        | AuthEvent::Retry
        | AuthEvent::RequestSignOut
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::SubmitNewPassword { .. }
        | AuthEvent::LogoutNotAdmitted => (AuthState::Password { email: email.into() }, vec![]),
    }
}
