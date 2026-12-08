//! Wiring pins: every answer is attempt-tagged, every Busy/Sending exit is terminal, and a
//! refused engine enqueue still answers its attempt.

use ente_feature_auth::link as auth_link;
use ente_feature_auth::{
    AuthErrorKind, AuthEvent, AuthRequest, AuthState, FlowPurpose, FormSnapshot, IdleResend, LoginView, RecoveryKind,
    RecoveryOrigin, ResendPhase,
};
use ente_sync::{
    AuthCommand, AuthOutcome, AuthRefusal, AuthTicket, CredentialStorage, Event as EngineEvent, Operation,
};
use std::sync::Arc;

fn busy_password(attempt: u64) -> LoginView {
    LoginView::new(AuthState::Busy {
        attempt,
        return_to: Box::new(FormSnapshot::Password {
            email: "fixture@example.com".into(),
        }),
    })
}

fn busy_code(attempt: u64) -> LoginView {
    LoginView::new(AuthState::Busy {
        attempt,
        return_to: Box::new(FormSnapshot::EmailCode {
            email: "fixture@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: IdleResend::Cooldown { timer: 2 },
            wrong: 0,
        }),
    })
}

fn result(attempt: u64, outcome: AuthOutcome) -> EngineEvent {
    EngineEvent::AuthResult {
        ticket: AuthTicket { generation: 1, attempt },
        outcome,
    }
}

#[test]
fn signed_in_answer_advances_the_matching_busy_attempt() {
    let mut view = busy_password(5);
    let events = auth_link::events(
        &view,
        &result(
            5,
            AuthOutcome::SignedIn {
                user_id: 77,
                storage: CredentialStorage::Keyring,
            },
        ),
    );
    view.dispatch_all(events);
    assert!(matches!(
        view.auth(),
        AuthState::SignedIn(session) if session.user_id == 77 && !session.resumed
    ));
}

#[test]
fn stale_answers_change_nothing() {
    let mut view = busy_password(5);
    let events = auth_link::events(
        &view,
        &result(
            4,
            AuthOutcome::SignedIn {
                user_id: 77,
                storage: CredentialStorage::Keyring,
            },
        ),
    );
    assert!(view.dispatch_all(events).is_empty());
    assert!(matches!(view.auth(), AuthState::Busy { attempt: 5, .. }));
}

#[test]
fn deadline_expiry_is_a_retryable_terminal_error() {
    let mut view = busy_password(5);
    let events = auth_link::events(
        &view,
        &result(
            5,
            AuthOutcome::Failed {
                kind: ente_sync::AuthFailureKind::Other,
            },
        ),
    );
    assert_eq!(events.len(), 1);
    view.dispatch_all(events);
    match view.auth() {
        AuthState::Failed { error, .. } => {
            assert_eq!(error.kind(), AuthErrorKind::Transient);
            assert!(error.retryable());
        }
        other => panic!("timeout must leave Busy visibly, got {other:?}"),
    }
}

#[test]
fn unsupported_is_terminal_and_never_sticks_busy() {
    let mut view = busy_password(5);
    let events = auth_link::events(&view, &result(5, AuthOutcome::Unsupported));
    view.dispatch_all(events);
    match view.auth() {
        AuthState::Failed { error, .. } => {
            assert_eq!(error.kind(), AuthErrorKind::Unsupported);
            assert!(!error.retryable());
        }
        other => panic!("Unsupported must leave Busy visibly, got {other:?}"),
    }
    // Unsupported returns to the waiting form; Back from there starts over at email.
    view.dispatch_all(vec![AuthEvent::Retry]);
    assert!(matches!(view.auth(), AuthState::Password { .. }));
    view.dispatch_all(vec![AuthEvent::Back]);
    assert!(matches!(view.auth(), AuthState::Email(_)));
}

#[test]
fn refused_enqueue_answers_the_attempt() {
    for (refusal, kind) in [
        (AuthRefusal::Busy, AuthErrorKind::Transient),
        (AuthRefusal::Stale, AuthErrorKind::Transient),
        (AuthRefusal::UnexpectedInput, AuthErrorKind::Transient),
        (AuthRefusal::Superseded, AuthErrorKind::SessionExpired),
    ] {
        let mut view = busy_password(5);
        let events = auth_link::events(&view, &result(5, AuthOutcome::Refused(refusal)));
        view.dispatch_all(events);
        match view.auth() {
            AuthState::Failed { error, .. } => assert_eq!(error.kind(), kind),
            other => panic!("refusal must be terminal, got {other:?}"),
        }
    }
}

#[test]
fn resend_sending_gets_one_terminal_answer() {
    let mut view = LoginView::new(AuthState::EmailCode {
        email: "fixture@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Sending { attempt: 3 },
        wrong: 0,
    });
    let events = auth_link::events(&view, &result(3, AuthOutcome::ResendSent));
    view.dispatch_all(events);
    assert!(matches!(
        view.auth(),
        AuthState::EmailCode {
            resend: ResendPhase::Cooldown { timer: 3 },
            ..
        }
    ));

    let mut failed = LoginView::new(AuthState::EmailCode {
        email: "fixture@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Sending { attempt: 3 },
        wrong: 0,
    });
    let events = auth_link::events(
        &failed,
        &result(
            3,
            AuthOutcome::Failed {
                kind: ente_sync::AuthFailureKind::Other,
            },
        ),
    );
    failed.dispatch_all(events);
    assert!(matches!(
        failed.auth(),
        AuthState::EmailCode {
            resend: ResendPhase::Failed(AuthErrorKind::Transient),
            ..
        }
    ));

    let mut unsupported = LoginView::new(AuthState::EmailCode {
        email: "fixture@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Sending { attempt: 3 },
        wrong: 0,
    });
    let events = auth_link::events(&unsupported, &result(3, AuthOutcome::Unsupported));
    unsupported.dispatch_all(events);
    assert!(matches!(
        unsupported.auth(),
        AuthState::Failed { error, .. } if error.kind() == AuthErrorKind::Unsupported
    ));
}

#[test]
fn challenge_answers_rebuild_the_waiting_form_context() {
    let mut view = busy_code(5);
    let events = auth_link::events(
        &view,
        &result(5, AuthOutcome::Challenge(ente_sync::auth::AuthState::Password)),
    );
    view.dispatch_all(events);
    assert!(matches!(
        view.auth(),
        AuthState::Password { email } if email == "fixture@example.com"
    ));

    // A TOTP-only challenge enters the two-factor screen with the typed email.
    let mut view = busy_password(5);
    let state = ente_sync::auth::AuthState::SecondFactor {
        totp: true,
        passkey_url: None,
    };
    let events = auth_link::events(&view, &result(5, AuthOutcome::Challenge(state)));
    view.dispatch_all(events);
    match view.auth() {
        AuthState::SecondFactor(opts) => {
            assert_eq!(opts.email, "fixture@example.com");
            assert_eq!(opts.factors, ente_feature_auth::SecondFactorMethods::TotpOnly);
        }
        other => panic!("expected the TOTP screen, got {other:?}"),
    }

    // A passkey-only challenge keeps the fixed not-available settle until 98b.
    let mut view = busy_password(5);
    let state = ente_sync::auth::AuthState::SecondFactor {
        totp: false,
        passkey_url: ente_sync::auth::PasskeyUrl::parse("https://accounts.test/passkeys/verify?s=fixture".into()),
    };
    let events = auth_link::events(&view, &result(5, AuthOutcome::Challenge(state)));
    view.dispatch_all(events);
    match view.auth() {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::TwoFactorUnsupported);
            assert!(matches!(
                return_to.as_ref(),
                FormSnapshot::Password { email } if email == "fixture@example.com"
            ));
        }
        other => panic!("expected the passkey-unsupported failure, got {other:?}"),
    }
}

#[test]
fn account_recovery_challenge_opens_the_form() {
    // The `link::challenge` adapter maps `AccountRecoveryReady` onto the
    // recovery form with the waiting form's email and a password origin
    // (official `recover.tsx:34-58` opens the form with no round-trip when the
    // response is held; the engine answers this instead of a password
    // challenge after the OTT leg). Breaking this arm must fail loudly: the
    // machine and backend tests cover the ends, never this adapter.
    let mut view = busy_password(5);
    let events = auth_link::events(
        &view,
        &result(
            5,
            AuthOutcome::Challenge(ente_sync::auth::AuthState::AccountRecoveryReady),
        ),
    );
    view.dispatch_all(events);
    match view.auth() {
        AuthState::Recovery { email, kind, origin } => {
            assert_eq!(email, "fixture@example.com");
            assert_eq!(*kind, RecoveryKind::Account);
            assert!(
                matches!(origin, RecoveryOrigin::Password { email } if email == "fixture@example.com"),
                "the held-response leg started at the password screen, got {origin:?}"
            );
        }
        other => panic!("expected the recovery form, got {other:?}"),
    }
}

#[test]
fn both_factor_challenge_keeps_the_passkey_url_without_opening_it() {
    let mut view = busy_password(5);
    let state = ente_sync::auth::AuthState::SecondFactor {
        totp: true,
        passkey_url: ente_sync::auth::PasskeyUrl::parse(
            "https://accounts.test/passkeys/verify?s=sentinel-passkey-session".into(),
        ),
    };
    let events = auth_link::events(&view, &result(5, AuthOutcome::Challenge(state)));
    let debug = format!("{events:?}");
    assert!(!debug.contains("sentinel-passkey-session"), "{debug}");
    // 98a shows no passkey control, so no browser handoff is ever emitted here.
    assert!(!events.iter().any(|event| matches!(event, AuthEvent::OpenPasskey)));
    view.dispatch_all(events);
    match view.auth() {
        AuthState::SecondFactor(opts) => {
            assert!(matches!(
                opts.factors,
                ente_feature_auth::SecondFactorMethods::Both { .. }
            ));
        }
        other => panic!("expected the TOTP screen, got {other:?}"),
    }
}

#[test]
fn a_second_factor_challenge_with_no_factor_settles_unsupported() {
    // A challenge with neither TOTP nor a passkey cannot be represented by
    // `SecondFactorMethods`; the settled decision is the fixed not-available outcome,
    // keeping the attempt tag so the waiting form leaves `Busy`.
    let mut view = busy_password(5);
    let state = ente_sync::auth::AuthState::SecondFactor {
        totp: false,
        passkey_url: None,
    };
    let events = auth_link::events(&view, &result(5, AuthOutcome::Challenge(state)));
    assert!(matches!(
        events.as_slice(),
        [AuthEvent::EngineError {
            attempt: Some(5),
            error,
        }] if error.kind() == AuthErrorKind::TwoFactorUnsupported
    ));
    view.dispatch_all(events);
    match view.auth() {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::TwoFactorUnsupported);
            assert!(!error.retryable());
            assert!(error.kind().restores_form());
            assert_eq!(
                error.kind().copy(),
                "Two-factor sign-in isn't available in this version yet."
            );
            assert!(matches!(
                return_to.as_ref(),
                FormSnapshot::Password { email } if email == "fixture@example.com"
            ));
        }
        other => panic!("expected the fixed not-available failure, got {other:?}"),
    }
}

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

fn config(dir: &std::path::Path) -> ente_sync::Config {
    ente_sync::Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.join("data"),
        cache_dir: dir.join("cache"),
        thumbnail_cache_bytes: 1024 * 1024,
        plaintext_session_fallback: true,
    }
}

#[test]
fn a_closed_engine_still_answers_a_queued_request() {
    crate::wiring_tests::once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let engine = ente_sync::Engine::start(config(dir.path()), Arc::new(|| {})).unwrap();
    let handle = engine.handle();
    engine.shutdown().unwrap();
    let answers = auth_link::send(
        &handle,
        AuthRequest::Auth {
            attempt: 9,
            deadline_secs: 45,
            command: AuthCommand::LoginStart {
                email: "fixture@example.com".into(),
            },
        },
    );
    assert!(
        matches!(answers.as_slice(), [AuthEvent::EngineError { attempt: Some(9), error }] if error.kind() == AuthErrorKind::Transient),
        "{answers:?}"
    );
    // A refused logout is reported as not admitted, never as a cleanup failure: nothing
    // ran, so the machine may still return to the session.
    let logout = auth_link::send(&handle, AuthRequest::Logout);
    assert!(
        matches!(logout.as_slice(), [AuthEvent::LogoutNotAdmitted]),
        "{logout:?}"
    );
}

#[test]
fn the_resend_timer_fires_once_and_disarms() {
    let mut timer = auth_link::ResendTimer::Idle;
    assert!(auth_link::timer_step(&mut timer, auth_link::TimerEvent::Arm { timer: 4, secs: 3 }, 10.0).is_none());
    assert_eq!(auth_link::timer_due(&timer), Some(13.0));
    assert!(auth_link::timer_step(&mut timer, auth_link::TimerEvent::Poll, 12.9).is_none());
    assert!(matches!(
        auth_link::timer_step(&mut timer, auth_link::TimerEvent::Poll, 13.0),
        Some(AuthEvent::ResendTick { timer: 4 })
    ));
    assert_eq!(auth_link::timer_due(&timer), None);
}

#[test]
fn the_error_taxonomy_keeps_the_unsupported_kind_non_retryable() {
    assert!(!AuthErrorKind::Unsupported.is_retryable());
    assert!(AuthErrorKind::Unsupported.copy().contains("isn't available"));
}
