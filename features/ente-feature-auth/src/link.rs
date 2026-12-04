//! Engine adapter owned by the feature: tagged answers, challenge/factor reconstruction,
//! typed error classification and the one-shot resend machine. The app shell only calls
//! these functions and executes their returned events/effects. Secrets never pass through
//! here: they stay inside the zeroizing `AuthCommand` payload until the engine consumes it.

use crate::{
    Attempt, AuthError, AuthErrorKind, AuthEvent, AuthRequest, EngineAuthState, LoginView, SecondFactorMethods,
    SecondFactorOptions,
};
use ente_sync::auth::{AuthState as EngineAuth, PasskeyUrl};
use ente_sync::{
    AuthFailureKind, AuthOutcome, AuthRefusal, AuthTicket, Command, EngineHandle, Event as EngineEvent, Operation,
};

/// Translate one engine event into zero or more feature events.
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
            EngineAuth::Busy | EngineAuth::EmailCode | EngineAuth::Password | EngineAuth::SecondFactor { .. } => {
                Vec::new()
            }
        },
        EngineEvent::SessionStorage(storage) => vec![AuthEvent::SessionStorage(*storage)],
        EngineEvent::Error { operation, message } => match operation {
            Operation::Engine => vec![AuthEvent::EngineError {
                attempt: None,
                error: AuthError::new(AuthErrorKind::EngineFatal),
            }],
            // A resume that fails closed shows the safe `Failed` screen; the flow can retry.
            Operation::Resume | Operation::ResumeReplica => {
                log::warn!("resume failed: {message}");
                vec![AuthEvent::EngineError {
                    attempt: None,
                    error: AuthError::new(AuthErrorKind::Transient),
                }]
            }
            Operation::Cache
            | Operation::Timeline
            | Operation::Auth
            | Operation::RecordReplicaOwner
            | Operation::SaveSession
            | Operation::Sync
            | Operation::SyncWorker
            | Operation::Media
            | Operation::MediaWorker
            | Operation::Thumbnail
            | Operation::Download
            | Operation::Logout
            | Operation::RevokeSession
            | Operation::LogoutStorage
            | Operation::LogoutReplica
            | Operation::LogoutCache => Vec::new(),
        },
        EngineEvent::SyncProgress(_)
        | EngineEvent::SyncDone(_)
        | EngineEvent::Timeline(_)
        | EngineEvent::ThumbnailReady { .. }
        | EngineEvent::ThumbnailFailed { .. }
        | EngineEvent::ThumbnailsOverloaded { .. }
        | EngineEvent::FullFileReady { .. } => Vec::new(),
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
        // Typed backend classes are preserved end to end; the raw message is logged only.
        AuthOutcome::Failed { kind, message } => {
            log::warn!("auth request failed ({kind:?}): {message}");
            error(classify(*kind))
        }
        // Terminal for this attempt: recovery, 2FA recovery and tagged passkey commands
        // belong to later slices, and the UI must leave Busy/Sending visibly (issue #28).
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
        EngineAuth::SecondFactor { totp, passkey_url } => {
            let Some(factors) = factors(*totp, passkey_url.as_ref()) else {
                log::warn!("auth challenge has neither a TOTP nor a passkey factor");
                return vec![AuthEvent::EngineError {
                    attempt: Some(attempt),
                    error: AuthError::new(AuthErrorKind::Transient),
                }];
            };
            EngineAuthState::SecondFactor(SecondFactorOptions {
                email: email.into(),
                purpose,
                factors,
            })
        }
        // The runner publishes only challenge states here; anything else is a protocol
        // violation and fails the waiting attempt rather than leaving it Busy.
        EngineAuth::SignedOut | EngineAuth::Busy | EngineAuth::SignedIn { .. } | EngineAuth::SignOutFailed => {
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
        AuthFailureKind::SessionExpired => AuthErrorKind::SessionExpired,
        AuthFailureKind::NotRegistered => AuthErrorKind::NotRegistered,
        AuthFailureKind::SignupIncomplete => AuthErrorKind::SignupIncomplete,
        AuthFailureKind::Network => AuthErrorKind::NetworkUnavailable,
        AuthFailureKind::Other => AuthErrorKind::Transient,
    }
}

fn factors(totp: bool, passkey: Option<&PasskeyUrl>) -> Option<SecondFactorMethods> {
    match (totp, passkey) {
        (true, None) => Some(SecondFactorMethods::TotpOnly),
        (false, Some(url)) => Some(SecondFactorMethods::PasskeyOnly { url: url.clone() }),
        (true, Some(url)) => Some(SecondFactorMethods::Both {
            passkey_url: url.clone(),
        }),
        // reason: the vendored flow never publishes an empty factor set; refusing here
        // fails the waiting attempt closed instead of inventing a method.
        (false, None) => None,
    }
}

/// Send one queued request. A refused enqueue is still a terminal answer for its attempt,
/// so Busy/Sending never waits on a command the engine never admitted.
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
        AuthRequest::Logout => match engine.send(Command::Logout) {
            Ok(()) => Vec::new(),
            Err(e) => {
                log::warn!("logout was not admitted: {e:#}");
                vec![AuthEvent::EngineAuthChanged {
                    attempt: None,
                    state: EngineAuthState::SignOutFailed,
                }]
            }
        },
        // reason: the app shell runs these; the engine adapter never sees them.
        AuthRequest::Retire { .. }
        | AuthRequest::OpenBrowser { .. }
        | AuthRequest::ArmResendCooldown { .. }
        | AuthRequest::DisarmResendCooldown
        | AuthRequest::RestartEngine => Vec::new(),
    }
}

/// Send a retirement fence. False means the command queue did not admit it, so the caller
/// must retain the attempt and retry: an orphaned passkey poll could otherwise commit a
/// session behind the login UI (`docs/design/auth.md` §3.2).
pub fn retire(engine: &EngineHandle, attempt: Attempt) -> bool {
    engine
        .send(Command::RetireAuth {
            ticket: AuthTicket {
                generation: engine.worker_generation(),
                attempt,
            },
        })
        .is_ok()
}

/// Retry retained retirements, keeping those the engine still has not admitted.
pub fn retry_retires(pending: &mut Vec<Attempt>, mut retire: impl FnMut(Attempt) -> bool) {
    pending.retain(|attempt| !retire(*attempt));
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

/// Seconds until the armed cooldown fires, for the host's one-shot wake.
pub fn timer_due(state: &ResendTimer) -> Option<f64> {
    match state {
        ResendTimer::Armed { due, .. } => Some(*due),
        ResendTimer::Idle => None,
    }
}

#[cfg(test)]
mod tests {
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
            (AuthFailureKind::SessionExpired, AuthErrorKind::SessionExpired),
            (AuthFailureKind::NotRegistered, AuthErrorKind::NotRegistered),
            (AuthFailureKind::SignupIncomplete, AuthErrorKind::SignupIncomplete),
            (AuthFailureKind::Network, AuthErrorKind::NetworkUnavailable),
            (AuthFailureKind::Other, AuthErrorKind::Transient),
        ] {
            assert_eq!(classify(kind), expected);
        }
        assert!(AuthErrorKind::EmailCodeExpired.is_retryable());
        assert!(!AuthErrorKind::SessionExpired.is_retryable());
    }
}
