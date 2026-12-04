//! Shell adapter for the boot/resume slice: engine lifecycle events become the feature's
//! untagged `AuthChanged`/`SessionStorage`/fatal-error events. Interactive command/answer
//! mapping is the next slice (`wip/pr54-full`).
//!
//! Secrets never pass through here; there are no auth commands in this slice.

use ente_feature_auth::{AuthError, AuthErrorKind, AuthEvent, EngineAuthState, LoginView};
use ente_sync::auth::AuthState as EngineAuth;
use ente_sync::{Event as EngineEvent, Operation};

/// Translate one engine event into zero or more feature events.
pub fn events(_view: &LoginView, event: &EngineEvent) -> Vec<AuthEvent> {
    match event {
        EngineEvent::AuthChanged(state) => match state {
            EngineAuth::SignedOut => vec![untagged(EngineAuthState::SignedOut)],
            EngineAuth::SignedIn { user_id, resumed } => vec![untagged(EngineAuthState::SignedIn {
                user_id: *user_id,
                resumed: *resumed,
            })],
            EngineAuth::SignOutFailed => vec![untagged(EngineAuthState::SignOutFailed)],
            // Challenge states are tagged answers in the next slice; an untagged challenge
            // is internal bookkeeping, not an answer the UI is waiting for.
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
        // Interactive auth commands are the next slice; a stray tagged result still gets a
        // terminal answer rather than leaving an attempt pending.
        EngineEvent::AuthResult { ticket, .. } => vec![AuthEvent::EngineError {
            attempt: Some(ticket.attempt),
            error: AuthError::new(AuthErrorKind::Unsupported),
        }],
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
