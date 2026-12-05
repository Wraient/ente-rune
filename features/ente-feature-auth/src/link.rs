//! Engine lifecycle policy owned by the feature (AGENTS.md: no Ente logic in the shell).
//! The app shell forwards `ente_sync::Event`s here and executes the returned `AuthEvent`s.

use ente_sync::auth::AuthState as EngineAuth;
use ente_sync::{Event as EngineEvent, Operation};

use crate::error::{AuthError, AuthErrorKind};
use crate::machine::{AuthEvent, EngineAuthState};

/// Map one engine lifecycle event to the feature's untagged events. Interactive `AuthResult`
/// answers are slice B; a stray one still gets a terminal answer.
pub fn engine_events(event: &EngineEvent) -> Vec<AuthEvent> {
    match event {
        EngineEvent::AuthChanged(state) => match state {
            EngineAuth::SignedOut => vec![untagged(EngineAuthState::SignedOut)],
            EngineAuth::SignedIn { user_id, resumed } => vec![untagged(EngineAuthState::SignedIn {
                user_id: *user_id,
                resumed: *resumed,
            })],
            EngineAuth::SignOutFailed => vec![untagged(EngineAuthState::SignOutFailed)],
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
            // Official web/packages/base/session-storage.ts:84-88 only warns when the saved
            // session cannot be restored; a clean login follows. Never show a generic error.
            Operation::Resume | Operation::ResumeReplica => {
                log::warn!("resume failed: {message}");
                Vec::new()
            }
            _ => Vec::new(),
        },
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
        | EngineEvent::FullFileReady { .. }
        | EngineEvent::FilesRemoved { .. }
        | EngineEvent::FilesRestored { .. }
        | EngineEvent::Viewer(_)
        | EngineEvent::ViewerProgress { .. }
        | EngineEvent::ViewerWake { .. } => Vec::new(),
    }
}

fn untagged(state: EngineAuthState) -> AuthEvent {
    AuthEvent::EngineAuthChanged { attempt: None, state }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ente_sync::CredentialStorage;

    #[test]
    fn a_stray_auth_answer_is_terminal_unsupported() {
        let events = engine_events(&EngineEvent::AuthResult {
            ticket: ente_sync::AuthTicket {
                generation: 1,
                attempt: 7,
            },
            outcome: ente_sync::AuthOutcome::Unsupported,
        });
        assert!(matches!(
            events.as_slice(),
            [AuthEvent::EngineError {
                attempt: Some(7),
                error,
            }] if error.kind() == AuthErrorKind::Unsupported && !error.retryable()
        ));
    }

    #[test]
    fn resume_errors_leave_a_clean_login() {
        let events = engine_events(&EngineEvent::Error {
            operation: Operation::Resume,
            message: "keyring unavailable".into(),
        });
        assert!(events.is_empty());
    }

    #[test]
    fn engine_death_is_terminal() {
        let events = engine_events(&EngineEvent::Error {
            operation: Operation::Engine,
            message: "worker exited".into(),
        });
        assert!(matches!(
            events.as_slice(),
            [AuthEvent::EngineError { error, .. }] if error.kind() == AuthErrorKind::EngineFatal
        ));
    }

    #[test]
    fn resume_reports_signed_in_before_storage() {
        let signed = engine_events(&EngineEvent::AuthChanged(EngineAuth::SignedIn {
            user_id: 7,
            resumed: true,
        }));
        assert!(matches!(
            signed.as_slice(),
            [AuthEvent::EngineAuthChanged {
                attempt: None,
                state: EngineAuthState::SignedIn { .. }
            }]
        ));
        let storage = engine_events(&EngineEvent::SessionStorage(CredentialStorage::Keyring));
        assert!(matches!(
            storage.as_slice(),
            [AuthEvent::SessionStorage(CredentialStorage::Keyring)]
        ));
    }
}
