//! One test per §3.1 row for `Busy` / `Failed` / sign-out / `BootFailed`.

#![forbid(unsafe_code)]

use crate::common;

use common::{both_opts, email_snapshot, has, run, signed_in_session, totp_opts};
use ente_feature_auth::{
    AuthEffect, AuthError, AuthErrorKind, AuthEvent, AuthState, EmailField, EngineAuthState, Field, FlowPurpose,
    FormSnapshot, IdleResend, PasskeyPhase, RecoveryKind, RecoveryOrigin, SignOutStart, TwoFactorKind,
};

fn busy(return_to: FormSnapshot, attempt: u64) -> AuthState {
    AuthState::Busy {
        attempt,
        return_to: Box::new(return_to),
    }
}

type Check = Box<dyn Fn(&AuthState)>;

#[test]
fn busy_routes_engine_answers() {
    // reason: one case per `Busy` destination in §3.1, incl. the `PasskeyOnly`
    // auto-enter and the `SaveFailed` mapping of a bare `SignedOut`.
    let email: String = "user@example.com".into();
    let cases: Vec<(EngineAuthState, Check)> = vec![
        (
            EngineAuthState::EmailCode {
                email: email.clone(),
                purpose: FlowPurpose::Login,
            },
            Box::new(|s| assert!(matches!(s, AuthState::EmailCode { .. }), "{s:?}")),
        ),
        (
            EngineAuthState::Password { email: email.clone() },
            Box::new(|s| assert!(matches!(s, AuthState::Password { .. }), "{s:?}")),
        ),
        (
            EngineAuthState::SecondFactor(totp_opts()),
            Box::new(|s| {
                assert!(
                    matches!(s, AuthState::SecondFactor(opts) if opts.factors.accepts_code()),
                    "{s:?}"
                );
            }),
        ),
        (
            EngineAuthState::SecondFactor(common::passkey_only_opts()),
            Box::new(|s| {
                assert!(
                    matches!(
                        s,
                        AuthState::Failed { error, .. }
                        if error.kind() == AuthErrorKind::TwoFactorUnsupported
                    ),
                    "{s:?}"
                );
            }),
        ),
        (
            EngineAuthState::AccountRecoveryReady { email: email.clone() },
            Box::new(|s| assert!(matches!(s, AuthState::Recovery { .. }), "{s:?}")),
        ),
        (
            EngineAuthState::SignedIn {
                user_id: 7,
                resumed: false,
            },
            Box::new(|s| assert!(matches!(s, AuthState::SignedIn(_)), "{s:?}")),
        ),
        (
            EngineAuthState::SignedOut,
            Box::new(|s| {
                assert!(
                    matches!(
                        s,
                        AuthState::Failed { error, .. }
                        if error.kind() == AuthErrorKind::SaveFailed
                    ),
                    "{s:?}"
                );
            }),
        ),
    ];
    for (engine, check) in cases {
        let attempt = ente_feature_auth::next_attempt();
        let (next, fx) = run(
            busy(email_snapshot(), attempt),
            AuthEvent::EngineAuthChanged {
                attempt: Some(attempt),
                state: engine,
            },
        );
        check(&next);
        assert!(has(&fx, &AuthEffect::Redraw));
    }
}

#[test]
fn busy_passkey_only_settles_unsupported_without_a_browser() {
    let attempt = ente_feature_auth::next_attempt();
    let (next, fx) = run(
        busy(email_snapshot(), attempt),
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::SecondFactor(common::passkey_only_opts()),
        },
    );
    match next {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::TwoFactorUnsupported);
            assert!(matches!(
                return_to.as_ref(),
                FormSnapshot::Email(EmailField { text, .. }) if text == "user@example.com"
            ));
        }
        other => panic!("2FA must settle unsupported, got {other:?}"),
    }
    assert!(
        !fx.iter().any(|e| matches!(e, AuthEffect::OpenBrowser { .. })),
        "no browser handoff without a 2FA screen"
    );
}

#[test]
fn busy_recovery_ready_origin_tracks_return_to() {
    let email: String = "user@example.com".into();
    let attempt = ente_feature_auth::next_attempt();
    let (next, _) = run(
        busy(FormSnapshot::Password { email: email.clone() }, attempt),
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::AccountRecoveryReady { email: email.clone() },
        },
    );
    assert!(matches!(
        next,
        AuthState::Recovery {
            origin: RecoveryOrigin::Password { .. },
            ..
        }
    ));
    let attempt = ente_feature_auth::next_attempt();
    let (next, _) = run(
        busy(email_snapshot(), attempt),
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::AccountRecoveryReady { email },
        },
    );
    assert!(matches!(
        next,
        AuthState::Recovery {
            origin: RecoveryOrigin::Email(_),
            ..
        }
    ));
}

#[test]
fn busy_password_answer_during_account_recovery_fails_closed() {
    // reason: while recovering an account the engine never challenges for a password;
    // that answer is a protocol violation and fails into `Failed(Transient)`, keeping
    // the email-code snapshot so the user can retry.
    let from = FormSnapshot::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::AccountRecovery,
        resend: IdleResend::Ready,
        wrong: 0,
    };
    let attempt = ente_feature_auth::next_attempt();
    let (next, fx) = run(
        busy(from.clone(), attempt),
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    match next {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::Transient);
            assert_eq!(*return_to, from);
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn busy_two_factor_recovery_ready_enters_recovery() {
    let attempt = ente_feature_auth::next_attempt();
    let (next, fx) = run(
        busy(FormSnapshot::SecondFactor(totp_opts()), attempt),
        AuthEvent::EngineTwoFactorRecoveryReady {
            attempt,
            kind: TwoFactorKind::Totp,
        },
    );
    match next {
        AuthState::Recovery { kind, origin, .. } => {
            assert_eq!(kind, RecoveryKind::TwoFactor(TwoFactorKind::Totp));
            assert!(matches!(origin, RecoveryOrigin::SecondFactor(_)));
        }
        other => panic!("expected Recovery, got {other:?}"),
    }
    assert!(has(&fx, &AuthEffect::Focus(Field::RecoveryKey)));
}

#[test]
fn busy_entering_recovery_disarms_armed_cooldown() {
    let from = FormSnapshot::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: IdleResend::Cooldown { timer: 9 },
        wrong: 0,
    };
    let attempt = ente_feature_auth::next_attempt();
    let (next, fx) = run(
        busy(from, attempt),
        AuthEvent::EngineTwoFactorRecoveryReady {
            attempt,
            kind: TwoFactorKind::Totp,
        },
    );
    assert!(matches!(next, AuthState::Recovery { .. }));
    assert!(has(&fx, &AuthEffect::DisarmResendCooldown));
}

#[test]
fn busy_stale_completion_changes_nothing() {
    let attempt = ente_feature_auth::next_attempt();
    let from = busy(email_snapshot(), attempt);
    for stale in [attempt - 1, attempt + 1] {
        let (next, fx) = run(
            from.clone(),
            AuthEvent::EngineError {
                attempt: Some(stale),
                error: AuthError::new(AuthErrorKind::NetworkUnavailable),
            },
        );
        assert_eq!(next, from);
        assert!(fx.is_empty());
    }
}

#[test]
fn busy_ignores_navigation() {
    let attempt = ente_feature_auth::next_attempt();
    let from = busy(email_snapshot(), attempt);
    for event in [AuthEvent::Back, AuthEvent::Retry, AuthEvent::Restart] {
        let name = format!("{event:?}");
        let (next, fx) = run(from.clone(), event);
        assert_eq!(next, from, "{name}");
        assert!(fx.is_empty());
    }
}

#[test]
fn busy_resend_tick_updates_nested_cooldown_silently() {
    let from = FormSnapshot::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: IdleResend::Cooldown { timer: 9 },
        wrong: 0,
    };
    let attempt = ente_feature_auth::next_attempt();
    let (next, fx) = run(busy(from, attempt), AuthEvent::ResendTick { timer: 9 });
    match next {
        AuthState::Busy { return_to, .. } => assert!(matches!(
            *return_to,
            FormSnapshot::EmailCode {
                resend: IdleResend::Ready,
                ..
            }
        )),
        other => panic!("expected Busy, got {other:?}"),
    }
    assert!(fx.is_empty());
}

#[test]
fn failed_retry_restores_form() {
    let from = FormSnapshot::SecondFactor(totp_opts());
    let failed = AuthState::Failed {
        error: AuthError::new(AuthErrorKind::IncorrectTotp),
        return_to: Box::new(from),
    };
    let (next, fx) = run(failed, AuthEvent::Retry);
    assert_eq!(next, AuthState::SecondFactor(totp_opts()));
    assert!(has(&fx, &AuthEffect::Focus(Field::Code)));
}

#[test]
fn rate_limited_totp_retry_restores_the_second_factor() {
    // A 429 leaves the vendored `LoginFlow` in `State::SecondFactor`, so `Retry`
    // restores the TOTP form instead of resetting to email (`TwoFactorForm.tsx:37-45`).
    let failed = AuthState::Failed {
        error: AuthError::new(AuthErrorKind::TotpRateLimited),
        return_to: Box::new(FormSnapshot::SecondFactor(totp_opts())),
    };
    let (next, fx) = run(failed, AuthEvent::Retry);
    assert_eq!(next, AuthState::SecondFactor(totp_opts()));
    assert!(has(&fx, &AuthEffect::Focus(Field::Code)));
}

#[test]
fn failed_retry_disabled_on_restart_only_errors() {
    for kind in [AuthErrorKind::SessionExpired, AuthErrorKind::SaveFailed] {
        let failed = AuthState::Failed {
            error: AuthError::new(kind),
            return_to: Box::new(email_snapshot()),
        };
        let (next, fx) = run(failed.clone(), AuthEvent::Retry);
        assert_eq!(next, failed, "{kind:?}");
        assert!(fx.is_empty());
    }
}

#[test]
fn failed_back_on_restart_only_error_goes_to_fresh_email() {
    // reason: session-expiry errors end the flow server-side (`SrpSessionExpired`,
    // `SecondFactorSessionExpired`, `SessionInvalid`), so `Back` routes to
    // `Email(empty)` rather than reopening a dead session.
    let failed = AuthState::Failed {
        error: AuthError::new(AuthErrorKind::SessionExpired),
        return_to: Box::new(email_snapshot()),
    };
    let (next, fx) = run(failed, AuthEvent::Back);
    assert_eq!(next, AuthState::Email(EmailField::empty()));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
    assert!(has(&fx, &AuthEffect::Focus(Field::Email)));
}

#[test]
fn failed_retry_from_passkey_waiting_takes_no_focus() {
    // reason: the restored passkey screen is button-only, so the documented focus rule
    // (`docs/design/auth.md` §3.1) emits no `Focus` for it.
    let failed = AuthState::Failed {
        error: AuthError::new(AuthErrorKind::NetworkUnavailable),
        return_to: Box::new(FormSnapshot::PasskeyWaiting {
            prior: both_opts(),
            phase: PasskeyPhase::Waiting,
        }),
    };
    let (next, fx) = run(failed, AuthEvent::Retry);
    assert!(matches!(
        next,
        AuthState::PasskeyWaiting {
            phase: PasskeyPhase::Waiting,
            ..
        }
    ));
    assert_eq!(fx, vec![AuthEffect::Redraw]);
}

#[test]
fn recovery_from_email_origin_accepts_password_answer() {
    // reason: after a recovery that started at the email-code stage no KEK is held, so a
    // `Password` challenge is the legitimate next step (`docs/design/auth.md` §2.1).
    let from = FormSnapshot::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
        origin: RecoveryOrigin::Email(EmailField::unchecked("user@example.com".into())),
    };
    let attempt = ente_feature_auth::next_attempt();
    let (next, fx) = run(
        busy(from, attempt),
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert!(matches!(next, AuthState::Password { .. }));
    assert!(has(&fx, &AuthEffect::Focus(Field::Password)));
}

#[test]
fn recovery_from_password_origin_rejects_password_answer() {
    // reason: with any other recovery origin a password challenge is a protocol
    // violation and fails closed, keeping the recovery snapshot for retry.
    let from = FormSnapshot::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::Account,
        origin: RecoveryOrigin::Password {
            email: "user@example.com".into(),
        },
    };
    let attempt = ente_feature_auth::next_attempt();
    let (next, fx) = run(
        busy(from.clone(), attempt),
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    match next {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::Transient);
            assert_eq!(*return_to, from);
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn account_recovery_with_email_origin_rejects_password_answer() {
    // reason: account recovery restores the session without a password step, so a
    // password challenge there is always a protocol violation — even when the flow
    // came via the email-code stage.
    let from = FormSnapshot::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::Account,
        origin: RecoveryOrigin::Email(EmailField::unchecked("user@example.com".into())),
    };
    let attempt = ente_feature_auth::next_attempt();
    let (next, _) = run(
        busy(from.clone(), attempt),
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    match next {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::Transient);
            assert_eq!(*return_to, from);
        }
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[test]
fn two_factor_recovery_from_login_second_factor_accepts_password_answer() {
    // reason: the retained second-factor options still carry the login purpose.
    let from = FormSnapshot::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
        origin: RecoveryOrigin::SecondFactor(common::totp_opts()),
    };
    let attempt = ente_feature_auth::next_attempt();
    let (next, _) = run(
        busy(from, attempt),
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert!(matches!(next, AuthState::Password { .. }));
}

#[test]
fn two_factor_recovery_from_account_recovery_second_factor_rejects_password_answer() {
    // reason: once the flow purpose is account recovery, the password step is gone.
    let mut opts = common::totp_opts();
    opts.purpose = FlowPurpose::AccountRecovery;
    let from = FormSnapshot::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
        origin: RecoveryOrigin::SecondFactor(opts),
    };
    let attempt = ente_feature_auth::next_attempt();
    let (next, _) = run(
        busy(from.clone(), attempt),
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    match next {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::Transient);
            assert_eq!(*return_to, from);
        }
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[test]
fn failed_restart_disarms_email_code_cooldown() {
    let failed = AuthState::Failed {
        error: AuthError::new(AuthErrorKind::NetworkUnavailable),
        return_to: Box::new(FormSnapshot::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: IdleResend::Cooldown { timer: 9 },
            wrong: 1,
        }),
    };
    let (next, fx) = run(failed, AuthEvent::Restart);
    assert_eq!(next, AuthState::Email(EmailField::empty()));
    assert!(has(&fx, &AuthEffect::DisarmResendCooldown));
}

#[test]
fn sign_out_confirm_keeps_session_for_lossless_cancel() {
    let session = common::signed_in_session_with_storage();
    let (confirm, _) = run(AuthState::SignedIn(session), AuthEvent::RequestSignOut);
    assert_eq!(confirm, AuthState::SigningOutConfirm(session));
    // reason: cancelling must not send anything — logout leaves only on confirm.
    for event in [AuthEvent::CancelSignOut, AuthEvent::Back] {
        let (back, fx) = run(confirm.clone(), event);
        assert_eq!(back, AuthState::SignedIn(session));
        assert_eq!(fx, vec![AuthEffect::Redraw]);
    }
}

#[test]
fn confirm_sign_out_sends_logout_once() {
    let (next, fx) = run(
        AuthState::SigningOutConfirm(signed_in_session()),
        AuthEvent::ConfirmSignOut,
    );
    assert_eq!(
        next,
        AuthState::SigningOutInProgress(SignOutStart::First(signed_in_session()))
    );
    assert_eq!(fx, vec![AuthEffect::SendLogout, AuthEffect::Redraw]);
}

#[test]
fn session_storage_fills_in_after_login() {
    let (next, _) = run(
        AuthState::SignedIn(signed_in_session()),
        AuthEvent::SessionStorage(ente_sync::CredentialStorage::MemoryOnly),
    );
    assert_eq!(
        next,
        AuthState::SignedIn(ente_feature_auth::SignedInSession {
            storage: Some(ente_sync::CredentialStorage::MemoryOnly),
            ..signed_in_session()
        })
    );
    let (dup, fx) = run(
        next.clone(),
        AuthEvent::SessionStorage(ente_sync::CredentialStorage::MemoryOnly),
    );
    assert_eq!(dup, next, "duplicate SessionStorage changes nothing");
    assert!(fx.is_empty());
}

#[test]
fn sign_out_completes_only_on_engine_signed_out() {
    let (next, fx) = run(
        AuthState::SigningOutInProgress(SignOutStart::First(signed_in_session())),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedOut,
        },
    );
    assert_eq!(next, AuthState::Email(EmailField::empty()));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn signing_out_ignores_nonfatal_engine_errors() {
    // reason: a failed `POST /users/logout` (`runner.rs:545`) must not fail logout;
    // local cleanup still finishes and reports `SignedOut`.
    let start = SignOutStart::First(signed_in_session());
    let (next, fx) = run(
        AuthState::SigningOutInProgress(start),
        AuthEvent::EngineError {
            attempt: None,
            error: AuthError::new(AuthErrorKind::NetworkUnavailable),
        },
    );
    assert_eq!(next, AuthState::SigningOutInProgress(start));
    assert!(fx.is_empty());
}

#[test]
fn sign_out_failed_retries_logout_and_ignores_restart() {
    let (failed, fx) = run(
        AuthState::SigningOutInProgress(SignOutStart::First(signed_in_session())),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignOutFailed,
        },
    );
    assert_eq!(failed, AuthState::SignOutFailed);
    assert_eq!(fx, [AuthEffect::Redraw]);
    let (next, fx) = run(failed.clone(), AuthEvent::Retry);
    assert_eq!(next, AuthState::SigningOutInProgress(SignOutStart::Retry));
    assert!(has(&fx, &AuthEffect::SendLogout));
    let (same, no_fx) = run(failed, AuthEvent::Restart);
    assert_eq!(same, AuthState::SignOutFailed);
    assert!(no_fx.is_empty());
}

#[test]
fn refused_first_logout_returns_to_the_still_valid_session() {
    let session = common::signed_in_session_with_storage();
    let start = AuthState::SigningOutInProgress(SignOutStart::First(session));
    let (not_admitted, fx) = run(start, AuthEvent::LogoutNotAdmitted);
    assert_eq!(not_admitted, AuthState::SignOutNotAdmitted(session));
    assert_eq!(fx, [AuthEffect::Redraw]);
    // Nothing ran, so Keep signed in and Escape restore the exact session silently.
    for event in [AuthEvent::CancelSignOut, AuthEvent::Back] {
        let (back, fx) = run(not_admitted.clone(), event);
        assert_eq!(back, AuthState::SignedIn(session));
        assert_eq!(fx, [AuthEffect::Redraw]);
    }
    // Try again resubmits while the engine still holds a returnable session.
    let (retry, fx) = run(not_admitted, AuthEvent::Retry);
    assert_eq!(retry, AuthState::SigningOutInProgress(SignOutStart::First(session)));
    assert!(has(&fx, &AuthEffect::SendLogout));
}

#[test]
fn refused_retry_after_failure_stays_failed_without_cancel() {
    // reason: an earlier admitted logout may already have revoked or cleared, so a
    // refused retry must never offer a path back to the signed-in screen.
    let (failed, fx) = run(
        AuthState::SigningOutInProgress(SignOutStart::Retry),
        AuthEvent::LogoutNotAdmitted,
    );
    assert_eq!(failed, AuthState::SignOutFailed);
    assert_eq!(fx, [AuthEffect::Redraw]);
    let (same, no_fx) = run(failed, AuthEvent::CancelSignOut);
    assert_eq!(same, AuthState::SignOutFailed);
    assert!(no_fx.is_empty());
}

#[test]
fn not_admitted_yields_to_authoritative_engine_answers() {
    let session = common::signed_in_session_with_storage();
    let (failed, fx) = run(
        AuthState::SignOutNotAdmitted(session),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignOutFailed,
        },
    );
    assert_eq!(failed, AuthState::SignOutFailed);
    assert_eq!(fx, [AuthEffect::Redraw]);
    let (signed_out, fx) = run(
        AuthState::SignOutNotAdmitted(session),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedOut,
        },
    );
    assert_eq!(signed_out, AuthState::Email(EmailField::empty()));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn engine_fatal_from_any_state_is_terminal() {
    // reason: the worker owning in-flight attempts exited. Live commands have
    // runner deadlines, but an exited worker cannot execute Retry and needs restart.
    // Every state goes terminal regardless of the fatal event's attempt.
    let states = vec![
        AuthState::Booting,
        AuthState::Email(EmailField::unchecked("user@example.com".into())),
        AuthState::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: ente_feature_auth::ResendPhase::Cooldown { timer: 9 },
            wrong: 0,
        },
        AuthState::Password {
            email: "user@example.com".into(),
        },
        AuthState::SecondFactor(common::totp_opts()),
        AuthState::PasskeyWaiting {
            prior: common::both_opts(),
            phase: PasskeyPhase::Checking {
                attempt: 9,
                deep_link_queued: true,
            },
        },
        AuthState::Recovery {
            email: "user@example.com".into(),
            kind: RecoveryKind::Account,
            origin: RecoveryOrigin::Password {
                email: "user@example.com".into(),
            },
        },
        busy(
            FormSnapshot::EmailCode {
                email: "user@example.com".into(),
                purpose: FlowPurpose::Login,
                resend: IdleResend::Cooldown { timer: 9 },
                wrong: 0,
            },
            10,
        ),
        AuthState::Failed {
            error: AuthError::new(AuthErrorKind::IncorrectTotp),
            return_to: Box::new(email_snapshot()),
        },
        AuthState::SignedIn(common::signed_in_session_with_storage()),
        AuthState::SigningOutConfirm(signed_in_session()),
        AuthState::SigningOutInProgress(SignOutStart::First(signed_in_session())),
        AuthState::SignOutNotAdmitted(signed_in_session()),
        AuthState::SignOutFailed,
    ];
    for state in states {
        for attempt in [None, Some(1), Some(9), Some(999)] {
            let error = AuthError::new(AuthErrorKind::EngineFatal);
            let (next, fx) = run(
                state.clone(),
                AuthEvent::EngineError {
                    attempt,
                    error: error.clone(),
                },
            );
            assert_eq!(next, AuthState::BootFailed { error }, "{state:?} + {attempt:?}");
            let mut expected = vec![
                AuthEffect::DisarmResendCooldown,
                AuthEffect::ClearSecrets,
                AuthEffect::Redraw,
            ];
            if let AuthState::PasskeyWaiting {
                phase: PasskeyPhase::Checking { attempt, .. },
                ..
            } = state
            {
                expected.insert(0, AuthEffect::RetirePasskeyPoll { attempt });
            }
            assert_eq!(fx, expected);
        }
    }
}

#[test]
fn boot_failed_only_restarts() {
    let failed = AuthState::BootFailed {
        error: AuthError::new(AuthErrorKind::EngineFatal),
    };
    let (next, fx) = run(failed.clone(), AuthEvent::Restart);
    assert_eq!(next, AuthState::Booting);
    assert!(has(&fx, &AuthEffect::RestartEngine));
    for event in [
        AuthEvent::Retry,
        AuthEvent::Back,
        AuthEvent::SubmitEmail,
        AuthEvent::RequestSignOut,
    ] {
        let name = format!("{event:?}");
        let (same, no_fx) = run(failed.clone(), event);
        assert_eq!(same, failed, "{name} must never leave BootFailed");
        assert!(no_fx.is_empty());
    }
}

#[test]
fn boot_failed_ignores_late_resumed_sign_in() {
    let failed = AuthState::BootFailed {
        error: AuthError::new(AuthErrorKind::EngineFatal),
    };
    let (next, fx) = run(
        failed.clone(),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn {
                user_id: 7,
                resumed: true,
            },
        },
    );
    assert_eq!(next, failed);
    assert!(fx.is_empty());
}

#[test]
fn a_second_logout_confirm_while_in_progress_is_ignored() {
    let session = common::signed_in_session_with_storage();
    let start = AuthState::SigningOutInProgress(SignOutStart::First(session));
    let (next, fx) = run(start.clone(), AuthEvent::ConfirmSignOut);
    assert_eq!(next, start);
    assert!(fx.is_empty(), "a second click must not send a second logout");
}

#[test]
fn a_stale_logout_failure_after_signing_out_is_ignored() {
    let email = AuthState::Email(EmailField::empty());
    let (next, fx) = run(
        email.clone(),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignOutFailed,
        },
    );
    assert_eq!(next, email, "a late failure must not reopen the login flow");
    assert!(fx.is_empty());
}
