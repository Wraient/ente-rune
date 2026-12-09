//! `SignedIn`, sign-out, and fatal-boot transitions (`docs/design/auth.md` §3.1, §3.5).
//!
//! Official behaviour: sign-out confirmation modal (`Sidebar.tsx:193-206`,
//! `MiniDialog.tsx:184-210`), durable-tombstone-first logout
//! (`services/logout.ts:23-160`, `desktop/src/main/services/logout.ts:10-39`).

use crate::machine::{
    AuthEffect, AuthEvent, AuthState, EmailField, EngineAuthState, Field, SignOutStart, SignedInSession,
};

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn signed_in(session: SignedInSession, event: &AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        AuthEvent::RequestSignOut => (AuthState::SigningOutConfirm(session), vec![AuthEffect::Redraw]),
        AuthEvent::SessionStorage(storage) if session.storage.is_none() => (
            AuthState::SignedIn(SignedInSession {
                storage: Some(*storage),
                ..session
            }),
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
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::SubmitNewPassword { .. }
        | AuthEvent::LogoutNotAdmitted => (AuthState::SignedIn(session), vec![]),
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn signing_out_confirm(session: SignedInSession, event: &AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        AuthEvent::ConfirmSignOut => (
            AuthState::SigningOutInProgress(SignOutStart::First(session)),
            vec![AuthEffect::SendLogout, AuthEffect::Redraw],
        ),
        AuthEvent::CancelSignOut | AuthEvent::Back => (AuthState::SignedIn(session), vec![AuthEffect::Redraw]),
        AuthEvent::SessionStorage(storage) if session.storage.is_none() => (
            AuthState::SigningOutConfirm(SignedInSession {
                storage: Some(*storage),
                ..session
            }),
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
        | AuthEvent::Retry
        | AuthEvent::Restart
        | AuthEvent::RequestSignOut
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::SubmitNewPassword { .. }
        | AuthEvent::LogoutNotAdmitted => (AuthState::SigningOutConfirm(session), vec![]),
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn signing_out_in_progress(start: SignOutStart, event: &AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        // The engine refused the command, so no logout ran. Only a first attempt may return
        // to the signed-in screen; after a failure, cleanup may already have begun.
        AuthEvent::LogoutNotAdmitted => match start {
            SignOutStart::First(session) => (AuthState::SignOutNotAdmitted(session), vec![AuthEffect::Redraw]),
            SignOutStart::Retry => (AuthState::SignOutFailed, vec![AuthEffect::Redraw]),
        },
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
            state: EngineAuthState::SignOutFailed,
        } => (AuthState::SignOutFailed, vec![AuthEffect::Redraw]),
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
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::SubmitNewPassword { .. }
        | AuthEvent::CancelSignOut => (AuthState::SigningOutInProgress(start), vec![]),
    }
}

/// A refused first logout: nothing ran, so the engine still holds the session and the user
/// can keep it or retry. No failure path here claims anything was removed.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn sign_out_not_admitted(session: SignedInSession, event: &AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        AuthEvent::CancelSignOut | AuthEvent::Back => (AuthState::SignedIn(session), vec![AuthEffect::Redraw]),
        AuthEvent::ConfirmSignOut | AuthEvent::Retry => (
            AuthState::SigningOutInProgress(SignOutStart::First(session)),
            vec![AuthEffect::SendLogout, AuthEffect::Redraw],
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
        // A real engine failure is authoritative even here: some admitted logout cleaned.
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignOutFailed,
        } => (AuthState::SignOutFailed, vec![AuthEffect::Redraw]),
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
        | AuthEvent::Restart
        | AuthEvent::RequestSignOut
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::SubmitNewPassword { .. }
        | AuthEvent::LogoutNotAdmitted => (AuthState::SignOutNotAdmitted(session), vec![]),
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn sign_out_failed(event: &AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        AuthEvent::ConfirmSignOut | AuthEvent::Retry => (
            AuthState::SigningOutInProgress(SignOutStart::Retry),
            vec![AuthEffect::SendLogout, AuthEffect::Redraw],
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
        | AuthEvent::Restart
        | AuthEvent::RequestSignOut
        | AuthEvent::CancelSignOut
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::SubmitNewPassword { .. }
        | AuthEvent::LogoutNotAdmitted => (AuthState::SignOutFailed, vec![]),
    }
}

/// PR-1 addition over the merged design (`docs/design/auth.md` §3): a fatal boot error
/// (engine worker exited) lands here, and the only action restarts the engine — never
/// `Retry`, which cannot execute on a dead worker. Live command deadlines belong to
/// the wiring runner; restarting is required after the worker itself exits.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn boot_failed(error: &crate::error::AuthError, event: &AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    match event {
        AuthEvent::Restart => (AuthState::Booting, vec![AuthEffect::RestartEngine, AuthEffect::Redraw]),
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
        | AuthEvent::RequestSignOut
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut
        | AuthEvent::EnginePasswordChanged { .. }
        | AuthEvent::SubmitNewPassword { .. }
        | AuthEvent::LogoutNotAdmitted => (AuthState::BootFailed { error: error.clone() }, vec![]),
    }
}
