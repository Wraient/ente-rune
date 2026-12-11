//! Engine adapter: tagged answers, typed failures and the one-shot resend machine.

use crate::{
    Attempt, AuthError, AuthErrorKind, AuthEvent, AuthRequest, EngineAuthState, LoginView, SecondFactorMethods,
    SecondFactorOptions,
};
use ente_sync::auth::{AuthState as EngineAuth, TwoFactorType};
use ente_sync::{
    AuthFailureKind, AuthOutcome, AuthRefusal, AuthTicket, Command, EngineHandle, Event as EngineEvent, Operation,
};

/// Translate one engine event into zero or more feature events.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn events(view: &LoginView, event: &EngineEvent) -> Vec<AuthEvent> {
    match event {
        EngineEvent::AuthResult { ticket, outcome } => answer(view, ticket.attempt, outcome),
        EngineEvent::AuthChanged(state) => match state {
            EngineAuth::SignedOut => vec![untagged(EngineAuthState::SignedOut)],
            EngineAuth::SignedIn { user_id, resumed } => vec![untagged(EngineAuthState::SignedIn {
                user_id: *user_id,
                resumed: *resumed,
            })],
            EngineAuth::SignOutFailed => vec![untagged(EngineAuthState::SignOutFailed)],
            // Challenge states are published as tagged `AuthResult`s; an untagged challenge
            // is the runner's internal bookkeeping, not an answer the UI is waiting for.
            EngineAuth::Busy
            | EngineAuth::EmailCode
            | EngineAuth::Password
            | EngineAuth::SecondFactor { .. }
            | EngineAuth::TwoFactorRecoveryReady { .. }
            | EngineAuth::AccountRecoveryReady => Vec::new(),
        },
        EngineEvent::SessionStorage(storage) => vec![AuthEvent::SessionStorage(*storage)],
        EngineEvent::Error { operation, message } => match operation {
            Operation::Engine => vec![AuthEvent::EngineError {
                attempt: None,
                error: AuthError::new(AuthErrorKind::EngineFatal),
            }],
            // Official web/packages/base/session-storage.ts:84-88 only warns when the saved
            // session cannot be restored; a clean login follows. Never show a generic error.
            Operation::Resume | Operation::ResumeReplica => {
                log::warn!("resume failed: {message}");
                Vec::new()
            }
            Operation::Cache
            | Operation::Timeline
            | Operation::Auth
            | Operation::RecordReplicaOwner
            | Operation::SaveSession
            | Operation::Sync
            | Operation::SyncWorker
            | Operation::MediaWorker
            | Operation::Thumbnail
            | Operation::Logout
            | Operation::RevokeSession
            | Operation::LogoutStorage
            | Operation::LogoutReplica
            | Operation::LogoutCache => Vec::new(),
        },
        EngineEvent::Upload(_)
        | EngineEvent::Mutate(_)
        | EngineEvent::PasswordVerified { .. }
        | EngineEvent::Viewer(_)
        | EngineEvent::ViewerProgress { .. }
        | EngineEvent::ViewerWake { .. }
        | EngineEvent::QueryAnswer { .. }
        | EngineEvent::SyncProgress(_)
        | EngineEvent::SyncDone(_)
        | EngineEvent::SyncUnchanged(_)
        | EngineEvent::Timeline(_)
        | EngineEvent::FilesRemoved { .. }
        | EngineEvent::FilesRestored { .. }
        | EngineEvent::ThumbnailReady { .. }
        | EngineEvent::ThumbnailFailed { .. }
        | EngineEvent::ThumbnailsOverloaded { .. } => Vec::new(),
    }
}

fn untagged(state: EngineAuthState) -> AuthEvent {
    AuthEvent::EngineAuthChanged { attempt: None, state }
}

/// One tagged engine answer for `attempt`.
fn answer(view: &LoginView, attempt: Attempt, outcome: &AuthOutcome) -> Vec<AuthEvent> {
    let error = |kind| {
        vec![AuthEvent::EngineError {
            attempt: Some(attempt),
            error: AuthError::new(kind),
        }]
    };
    match outcome {
        AuthOutcome::SignedIn { user_id, .. } => vec![AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::SignedIn {
                user_id: *user_id,
                resumed: false,
            },
        }],
        AuthOutcome::Challenge(state) => challenge(view, attempt, state),
        AuthOutcome::ResendSent => vec![AuthEvent::EngineResendSent { attempt }],
        AuthOutcome::PasskeyPending => vec![AuthEvent::EnginePasskeyPending { attempt }],
        AuthOutcome::PasskeyPollExpired => vec![AuthEvent::PasskeyPollExpired { attempt }],
        AuthOutcome::PasswordChanged => vec![AuthEvent::EnginePasswordChanged { attempt }],
        // Only the fixed kind is logged; raw backend text can echo URLs or serde input.
        AuthOutcome::Failed { kind } => {
            log::warn!("auth request failed ({kind:?})");
            error(classify(*kind))
        }
        // Terminal for this attempt: 2FA recovery belongs to a later slice, and
        // the UI must leave Busy visibly (issue #28). Account recovery and the
        // passkey poll/deep-link commands send real commands since #99/#98b.
        AuthOutcome::Unsupported => error(AuthErrorKind::Unsupported),
        AuthOutcome::Refused(refusal) => {
            let kind = match refusal {
                AuthRefusal::Stale | AuthRefusal::UnexpectedInput | AuthRefusal::Busy => AuthErrorKind::Transient,
                // Logout displaced this login; the session it would have used is gone.
                AuthRefusal::Superseded => AuthErrorKind::SessionExpired,
            };
            error(kind)
        }
    }
}

/// Rebuild the feature's engine challenge from the form that awaited it. A `Challenge`
/// carries no email, so the shell reads the waiting form's context.
fn challenge(view: &LoginView, attempt: Attempt, state: &EngineAuth) -> Vec<AuthEvent> {
    // `GET /users/two-factor/recover` answered for the factor the user chose
    // (`two-factor/recover.tsx:64-90`): the machine opens its key form, which
    // carries no form context of its own.
    if let EngineAuth::TwoFactorRecoveryReady { kind } = state {
        return vec![AuthEvent::EngineTwoFactorRecoveryReady {
            attempt,
            kind: feature_kind(*kind),
        }];
    }
    let Some((email, purpose)) = view.pending_context() else {
        // A challenge with no waiting form is stale; the machine would ignore it anyway.
        return Vec::new();
    };
    let engine = match state {
        EngineAuth::EmailCode => EngineAuthState::EmailCode {
            email: email.into(),
            purpose,
        },
        EngineAuth::Password => EngineAuthState::Password { email: email.into() },
        // Verified against the vendored login step: `LoginStep::SecondFactor { totp, passkey }`
        // (`vendor/ente/accounts/src/login.rs:171-186`) carries TOTP availability and a
        // passkey URL only. A challenge with neither factor cannot be represented by
        // `SecondFactorMethods`; settle the waiting attempt with the terminal
        // `Unsupported` outcome instead of leaving it Busy.
        EngineAuth::SecondFactor { totp, passkey_url } => {
            let factors = match (totp, passkey_url.clone()) {
                (true, Some(url)) => SecondFactorMethods::Both { passkey_url: url },
                (true, None) => SecondFactorMethods::TotpOnly,
                (false, Some(url)) => SecondFactorMethods::PasskeyOnly { url },
                (false, None) => {
                    return vec![AuthEvent::EngineError {
                        attempt: Some(attempt),
                        error: AuthError::new(AuthErrorKind::Unsupported),
                    }];
                }
            };
            EngineAuthState::SecondFactor(SecondFactorOptions {
                email: email.into(),
                purpose,
                factors,
            })
        }
        // Official `web/packages/accounts/pages/recover.tsx:34-58` at ente
        // `82415ed`: with an auth response held the recovery form opens with no
        // round-trip. The email comes from the waiting form, like every other
        // challenge.
        EngineAuth::AccountRecoveryReady => EngineAuthState::AccountRecoveryReady { email: email.into() },
        // The runner publishes only challenge states here; anything else is a protocol
        // violation and fails the waiting attempt rather than leaving it Busy.
        // `TwoFactorRecoveryReady` already returned above.
        EngineAuth::SignedOut
        | EngineAuth::Busy
        | EngineAuth::TwoFactorRecoveryReady { .. }
        | EngineAuth::SignedIn { .. }
        | EngineAuth::SignOutFailed => {
            return vec![AuthEvent::EngineError {
                attempt: Some(attempt),
                error: AuthError::new(AuthErrorKind::Transient),
            }];
        }
    };
    vec![AuthEvent::EngineAuthChanged {
        attempt: Some(attempt),
        state: engine,
    }]
}

/// Map the engine's typed failure to the feature's fixed-copy error taxonomy. Upstream
/// sources: `web/packages/accounts/pages/verify.tsx:133` (code errors) and
/// `web/packages/accounts/services/verify-master-password.ts:63` (password).
fn classify(kind: AuthFailureKind) -> AuthErrorKind {
    match kind {
        AuthFailureKind::IncorrectPassword => AuthErrorKind::IncorrectPassword,
        AuthFailureKind::IncorrectEmailCode => AuthErrorKind::IncorrectEmailCode,
        AuthFailureKind::EmailCodeExpired => AuthErrorKind::EmailCodeExpired,
        AuthFailureKind::EmailRateLimited => AuthErrorKind::EmailRateLimited,
        AuthFailureKind::IncorrectTotp => AuthErrorKind::IncorrectTotp,
        AuthFailureKind::TotpRateLimited => AuthErrorKind::TotpRateLimited,
        AuthFailureKind::IncorrectRecoveryKey => AuthErrorKind::IncorrectRecoveryKey,
        AuthFailureKind::InsufficientMemory => AuthErrorKind::PasswordGenerationFailed,
        AuthFailureKind::PasswordChangeFailed => AuthErrorKind::PasswordChangeFailed,
        AuthFailureKind::TwoFactorRecoveryNotConfigured => AuthErrorKind::TwoFactorRecoveryNotConfigured,
        AuthFailureKind::SessionExpired => AuthErrorKind::SessionExpired,
        AuthFailureKind::NotRegistered => AuthErrorKind::NotRegistered,
        AuthFailureKind::SignupIncomplete => AuthErrorKind::SignupIncomplete,
        AuthFailureKind::Network => AuthErrorKind::NetworkUnavailable,
        AuthFailureKind::SaveFailed => AuthErrorKind::SaveFailed,
        AuthFailureKind::Other => AuthErrorKind::Transient,
    }
}

/// Send one queued request. A refused enqueue is still a terminal answer for its attempt,
/// so `Busy`/resend `Sending` never waits on a command the engine never admitted.
pub fn send(engine: &EngineHandle, request: AuthRequest) -> Vec<AuthEvent> {
    match request {
        AuthRequest::Auth {
            attempt,
            deadline_secs,
            command,
        } => {
            let ticket = AuthTicket {
                generation: engine.worker_generation(),
                attempt,
            };
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(deadline_secs);
            match engine.send(Command::Auth {
                ticket,
                deadline,
                command,
            }) {
                Ok(()) => Vec::new(),
                Err(e) => {
                    log::warn!("auth command was not admitted: {e:#}");
                    vec![AuthEvent::EngineError {
                        attempt: Some(attempt),
                        error: AuthError::new(AuthErrorKind::Transient),
                    }]
                }
            }
        }
        AuthRequest::OpenBrowser { .. } => Vec::new(), // shell opens it; no engine answer
        // Shell admits retirements and retries refusals; nothing to answer here.
        AuthRequest::RetirePasskey { .. } => Vec::new(),
        AuthRequest::Logout => match engine.send(Command::Logout) {
            Ok(()) => Vec::new(),
            // Not admitted: no cleanup ran, so the machine can still return to the session.
            Err(e) => {
                log::warn!("logout was not admitted: {e:#}");
                vec![AuthEvent::LogoutNotAdmitted]
            }
        },
        // reason: the app shell runs the resend timer and engine restart itself.
        AuthRequest::ArmResendCooldown { .. } | AuthRequest::DisarmResendCooldown | AuthRequest::RestartEngine => {
            Vec::new()
        }
    }
}

/// Engine-side factor kind for a command (`docs/design/auth.md` §3).
#[must_use]
pub fn engine_kind(kind: crate::machine::TwoFactorKind) -> TwoFactorType {
    match kind {
        crate::machine::TwoFactorKind::Totp => TwoFactorType::Totp,
        crate::machine::TwoFactorKind::Passkey => TwoFactorType::Passkey,
    }
}

/// Feature-side factor kind for an engine answer.
#[must_use]
fn feature_kind(kind: TwoFactorType) -> crate::machine::TwoFactorKind {
    match kind {
        TwoFactorType::Totp => crate::machine::TwoFactorKind::Totp,
        TwoFactorType::Passkey => crate::machine::TwoFactorKind::Passkey,
    }
}

/// The shell-owned one-shot resend cooldown (`docs/design/auth.md` §3.3). It is the only
/// auth timer; poll returns a tick once and disarms, so idle keeps zero frames.
pub enum ResendTimer {
    Idle,
    Armed { timer: Attempt, due: f64 },
}

pub enum TimerEvent {
    Arm { timer: Attempt, secs: u64 },
    Disarm,
    Poll,
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn timer_step(state: &mut ResendTimer, event: TimerEvent, now: f64) -> Option<AuthEvent> {
    match (&*state, event) {
        (ResendTimer::Idle, TimerEvent::Arm { timer, secs }) => {
            *state = ResendTimer::Armed {
                timer,
                due: now + secs as f64,
            };
            None
        }
        (ResendTimer::Armed { .. }, TimerEvent::Arm { timer: next, secs }) => {
            // A later arm replaces the earlier one; the machine only arms after a resend.
            *state = ResendTimer::Armed {
                timer: next,
                due: now + secs as f64,
            };
            None
        }
        (ResendTimer::Idle, TimerEvent::Disarm) => None,
        (ResendTimer::Armed { .. }, TimerEvent::Disarm) => {
            *state = ResendTimer::Idle;
            None
        }
        (ResendTimer::Idle, TimerEvent::Poll) => None,
        (ResendTimer::Armed { timer, due }, TimerEvent::Poll) => {
            if now >= *due {
                let timer = *timer;
                *state = ResendTimer::Idle;
                Some(AuthEvent::ResendTick { timer })
            } else {
                None
            }
        }
    }
}

/// The armed cooldown's absolute deadline on the same clock as `now`, for the host's
/// one-shot wake; subtract the current time for a delay.
pub fn timer_due(state: &ResendTimer) -> Option<f64> {
    match state {
        ResendTimer::Armed { due, .. } => Some(*due),
        ResendTimer::Idle => None,
    }
}

#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;
