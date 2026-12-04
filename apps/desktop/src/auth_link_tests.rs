//! Lifecycle mapping for the boot/resume slice.

use super::auth_link;
use ente_feature_auth::{AuthErrorKind, AuthEvent, LoginView};
use ente_sync::{AuthOutcome, AuthTicket, CredentialStorage, Event as EngineEvent, Operation};

#[test]
fn untagged_lifecycle_events_map_to_the_feature() {
    let view = LoginView::default();
    let events = auth_link::events(
        &view,
        &EngineEvent::AuthChanged(ente_sync::auth::AuthState::SignedIn {
            user_id: 7,
            resumed: true,
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [AuthEvent::EngineAuthChanged {
            attempt: None,
            state: ente_feature_auth::EngineAuthState::SignedIn {
                user_id: 7,
                resumed: true
            }
        }]
    ));
    let fatal = auth_link::events(
        &view,
        &EngineEvent::Error {
            operation: Operation::Engine,
            message: "worker exited".into(),
        },
    );
    assert!(matches!(
        fatal.as_slice(),
        [AuthEvent::EngineError { error, .. }] if error.kind() == AuthErrorKind::EngineFatal
    ));
    let storage = auth_link::events(&view, &EngineEvent::SessionStorage(CredentialStorage::MemoryOnly));
    assert!(matches!(
        storage.as_slice(),
        [AuthEvent::SessionStorage(CredentialStorage::MemoryOnly)]
    ));
}

#[test]
fn a_stray_engine_answer_is_terminal() {
    let view = LoginView::default();
    let events = auth_link::events(
        &view,
        &EngineEvent::AuthResult {
            ticket: AuthTicket {
                generation: 1,
                attempt: 9,
            },
            outcome: AuthOutcome::PasskeyPending,
        },
    );
    assert!(matches!(
        events.as_slice(),
        [AuthEvent::EngineError {
            attempt: Some(9),
            error
        }] if error.kind() == AuthErrorKind::Unsupported
    ));
}
