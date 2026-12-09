//! Post-recovery password reset transitions (`docs/design/auth.md` §3.6).
//!
//! Official `web/packages/accounts/pages/recover.tsx:71` routes a successful account
//! recovery to `/change-password?op=reset`; the form has no back action and only leaves
//! for the gallery after the server update (`change-password.tsx:77-88` at ente
//! `82415ed`).

#![forbid(unsafe_code)]

use ente_feature_auth::{
    AuthEffect, AuthError, AuthErrorKind, AuthEvent, AuthState, EngineAuthState, Field, FlowPurpose, FormSnapshot,
    RecoveryKind, RecoveryOrigin, SignedInSession, step,
};
use ente_sync::CredentialStorage;

fn session() -> SignedInSession {
    SignedInSession {
        user_id: 7,
        resumed: false,
        storage: None,
    }
}

fn recovery_snapshot() -> FormSnapshot {
    FormSnapshot::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::Account,
        origin: RecoveryOrigin::Password {
            email: "user@example.com".into(),
        },
    }
}

fn change_password(email: &str, session: SignedInSession) -> AuthState {
    AuthState::ChangePassword {
        email: email.into(),
        session,
    }
}

#[test]
fn account_recovery_lands_on_the_reset_form_before_the_gallery() {
    let mut state = AuthState::Busy {
        attempt: 9,
        return_to: Box::new(recovery_snapshot()),
    };
    let fx = step(
        &mut state,
        AuthEvent::EngineAuthChanged {
            attempt: Some(9),
            state: EngineAuthState::SignedIn {
                user_id: 7,
                resumed: false,
            },
        },
    );
    assert_eq!(state, change_password("user@example.com", session()));
    assert!(fx.contains(&AuthEffect::ClearSecrets), "{fx:?}");
    assert!(fx.contains(&AuthEffect::Focus(Field::NewPassword)), "{fx:?}");
    assert_eq!(fx.last(), Some(&AuthEffect::Redraw));
}

#[test]
fn a_resumed_sign_in_still_wins_over_the_recovery_form() {
    // A stored session arriving late must never be held on the reset form.
    let mut state = AuthState::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::Account,
        origin: RecoveryOrigin::Password {
            email: "user@example.com".into(),
        },
    };
    let resumed = SignedInSession {
        user_id: 7,
        resumed: true,
        storage: None,
    };
    let fx = step(
        &mut state,
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn {
                user_id: 7,
                resumed: true,
            },
        },
    );
    assert_eq!(state, AuthState::SignedIn(resumed));
    assert!(fx.contains(&AuthEffect::ClearSecrets));
}

#[test]
fn reset_submit_sends_the_new_password_and_success_signs_in() {
    let mut state = change_password("user@example.com", session());
    let fx = step(&mut state, AuthEvent::SubmitNewPassword { non_empty: true });
    let attempt = match &state {
        AuthState::Busy { attempt, .. } => *attempt,
        other => panic!("expected Busy, got {other:?}"),
    };
    assert_eq!(fx, vec![AuthEffect::SendNewPassword { attempt }, AuthEffect::Redraw]);
    // The form keeps the secure buffers through the send (official formik retains
    // them), so no ClearSecrets on submit.
    assert!(!fx.contains(&AuthEffect::ClearSecrets));

    let fx = step(&mut state, AuthEvent::EnginePasswordChanged { attempt });
    assert_eq!(
        state,
        AuthState::SignedIn(SignedInSession {
            user_id: 7,
            resumed: false,
            storage: None,
        })
    );
    assert!(fx.contains(&AuthEffect::ClearSecrets), "{fx:?}");
    assert!(fx.contains(&AuthEffect::Redraw));
}

#[test]
fn storage_and_a_retryable_error_keep_the_reset_form() {
    let mut state = change_password("user@example.com", session());
    step(&mut state, AuthEvent::SessionStorage(CredentialStorage::PlaintextFile));
    let expected = SignedInSession {
        user_id: 7,
        resumed: false,
        storage: Some(CredentialStorage::PlaintextFile),
    };
    assert_eq!(state, change_password("user@example.com", expected));

    step(&mut state, AuthEvent::SubmitNewPassword { non_empty: true });
    let attempt = match &state {
        AuthState::Busy { attempt, .. } => *attempt,
        other => panic!("expected Busy, got {other:?}"),
    };
    let fx = step(
        &mut state,
        AuthEvent::EngineError {
            attempt: Some(attempt),
            error: AuthError::new(AuthErrorKind::PasswordGenerationFailed),
        },
    );
    assert!(
        matches!(
            &state,
            AuthState::Failed {
                return_to,
                ..
            } if matches!(return_to.as_ref(), FormSnapshot::ChangePassword { session: s, .. } if *s == expected)
        ),
        "{state:?}"
    );
    // A retryable failure keeps the typed password for correction; no ClearSecrets.
    assert!(!fx.contains(&AuthEffect::ClearSecrets), "{fx:?}");
    assert!(fx.contains(&AuthEffect::Redraw));
}

#[test]
fn reset_form_ignores_back_like_the_official_reset_presentation() {
    // `change-password.tsx:77-88` passes no `onBack` in the `isReset` branch.
    let mut state = change_password("user@example.com", session());
    let before = state.clone();
    let fx = step(&mut state, AuthEvent::Back);
    assert_eq!(state, before);
    assert!(fx.is_empty(), "{fx:?}");
}

#[test]
fn a_still_pending_reset_does_not_accept_a_login_challenge() {
    // A `Password` challenge belongs to a login, never to the reset form.
    let mut state = change_password("user@example.com", session());
    let before = state.clone();
    let fx = step(
        &mut state,
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert_eq!(state, before);
    assert!(fx.is_empty(), "{fx:?}");
    // The snapshot's purpose never claims login, so `arrival` cannot misroute it.
    assert_eq!(
        FormSnapshot::ChangePassword {
            email: "user@example.com".into(),
            session: session(),
        }
        .purpose(),
        FlowPurpose::AccountRecovery
    );
}

#[test]
fn a_dead_engine_ends_the_reset_terminal() {
    let mut state = change_password("user@example.com", session());
    let fx = step(
        &mut state,
        AuthEvent::EngineError {
            attempt: None,
            error: AuthError::new(AuthErrorKind::EngineFatal),
        },
    );
    assert!(matches!(state, AuthState::BootFailed { .. }), "{state:?}");
    assert!(fx.contains(&AuthEffect::ClearSecrets));
}
