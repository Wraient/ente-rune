//! One test per §3.1 recovery row: `RecoverAccount` from the password screen,
//! the OTT leg back through email verification (and optional 2FA), the key
//! submit, the correctable `Incorrect recovery key`, and the help dialog.

#![forbid(unsafe_code)]

use crate::common::{both_opts, has, run};

use ente_feature_auth::{
    AuthEffect, AuthError, AuthErrorKind, AuthEvent, AuthState, EmailField, EngineAuthState, Field, FlowPurpose,
    FormSnapshot, LoginView, PasskeyIdlePhase, RecoveryKind, RecoveryOrigin, SecondFactorMethods, SecondFactorOptions,
    SignedInSession, TwoFactorKind,
};

fn password() -> AuthState {
    AuthState::Password {
        email: "user@example.com".into(),
    }
}

fn password_snapshot() -> FormSnapshot {
    FormSnapshot::Password {
        email: "user@example.com".into(),
    }
}

fn recovery() -> AuthState {
    AuthState::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::Account,
        origin: RecoveryOrigin::Password {
            email: "user@example.com".into(),
        },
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

fn recovery_code() -> FormSnapshot {
    FormSnapshot::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::AccountRecovery,
        resend: ente_feature_auth::IdleResend::Ready,
        wrong: 0,
    }
}

fn totp(purpose: FlowPurpose) -> SecondFactorOptions {
    SecondFactorOptions {
        email: "user@example.com".into(),
        purpose,
        factors: SecondFactorMethods::TotpOnly,
    }
}

fn failed_recovery() -> AuthState {
    AuthState::Failed {
        error: AuthError::new(AuthErrorKind::IncorrectRecoveryKey),
        return_to: Box::new(recovery_snapshot()),
    }
}

#[test]
fn recover_account_from_password_sends_start() {
    let (next, fx) = run(password(), AuthEvent::RecoverAccount);
    match next {
        AuthState::Busy { attempt, return_to } => {
            assert_ne!(attempt, 0, "every flight carries a nonzero attempt");
            assert_eq!(*return_to, password_snapshot());
            assert!(has(&fx, &AuthEffect::SendStartAccountRecovery { attempt }));
            assert!(has(&fx, &AuthEffect::ClearSecrets));
            assert!(has(&fx, &AuthEffect::Redraw));
        }
        other => panic!("RecoverAccount must leave Password for Busy, got {other:?}"),
    }
}

#[test]
fn account_recovery_ready_opens_the_form() {
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(password_snapshot()),
    };
    let (next, fx) = run(
        from,
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::AccountRecoveryReady {
                email: "user@example.com".into(),
            },
        },
    );
    assert_eq!(next, recovery());
    assert!(has(&fx, &AuthEffect::Focus(Field::RecoveryKey)));
    assert!(has(&fx, &AuthEffect::Redraw));
}

#[test]
fn email_code_answer_to_a_password_snapshot_is_the_recovery_ott_leg() {
    // A login `SubmitPassword` never yields an email-code challenge (the SRP
    // path verifies inline), so this answer is the recovery OTT leg
    // (`recover.tsx:42-47`): the purpose is recovery, not login.
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(password_snapshot()),
    };
    let (next, fx) = run(
        from,
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::EmailCode {
                email: "user@example.com".into(),
                purpose: FlowPurpose::Login,
            },
        },
    );
    assert_eq!(
        next,
        AuthState::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::AccountRecovery,
            resend: ente_feature_auth::ResendPhase::Ready,
            wrong: 0,
        }
    );
    assert!(has(&fx, &AuthEffect::Focus(Field::Code)));
}

#[test]
fn password_answer_after_recovery_ott_opens_the_form() {
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(recovery_code()),
    };
    let (next, fx) = run(
        from,
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert_eq!(
        next,
        AuthState::Recovery {
            email: "user@example.com".into(),
            kind: RecoveryKind::Account,
            // The OTT leg started at the password screen (`RecoverAccount` is
            // admitted only there), so Back restores the password form with
            // the held verified response — official `recover.tsx:81` lands on
            // `/verify`, whose mount effect redirects to `/credentials`.
            origin: RecoveryOrigin::Password {
                email: "user@example.com".into()
            },
        }
    );
    assert!(has(&fx, &AuthEffect::Focus(Field::RecoveryKey)));
}

#[test]
fn back_after_the_recovery_ott_leg_restores_the_password_form() {
    // The OTT leg starts at the password screen (`RecoverAccount` is admitted
    // only there), so the `Password` challenge it answers opens the recovery
    // form with a password origin — and `Back` restores the password form with
    // the engine still holding the verified response, like official
    // `/credentials` (`recover.tsx:81`, `verify.tsx:207-208` at `82415ed`).
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(recovery_code()),
    };
    let (next, _) = run(
        from,
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    let (back, fx) = run(next, AuthEvent::Back);
    assert_eq!(back, password());
    assert!(has(&fx, &AuthEffect::Focus(Field::Password)));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn back_after_the_recovery_2fa_stage_restores_the_password_form() {
    // Same origin through the 2FA stages: a second-factor or passkey-waiting
    // snapshot with the account-recovery purpose still restores the password
    // form, never the email entry.
    let waiting = SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::AccountRecovery,
        factors: SecondFactorMethods::PasskeyOnly {
            url: match ente_sync::auth::PasskeyUrl::parse("https://accounts.test/passkeys/verify?s=fixture".into()) {
                Some(url) => url,
                None => panic!("fixture passkey url"),
            },
        },
    };
    for return_to in [
        FormSnapshot::SecondFactor(totp(FlowPurpose::AccountRecovery)),
        FormSnapshot::PasskeyWaiting {
            prior: waiting,
            phase: ente_feature_auth::PasskeyPhase::Waiting,
        },
    ] {
        let from = AuthState::Busy {
            attempt: 7,
            return_to: Box::new(return_to),
        };
        let (next, _) = run(
            from,
            AuthEvent::EngineAuthChanged {
                attempt: Some(7),
                state: EngineAuthState::Password {
                    email: "user@example.com".into(),
                },
            },
        );
        assert!(
            matches!(
                next,
                AuthState::Recovery {
                    kind: RecoveryKind::Account,
                    origin: RecoveryOrigin::Password { .. },
                    ..
                }
            ),
            "recovery after 2FA must carry the password origin, got {next:?}"
        );
        let (back, _) = run(next, AuthEvent::Back);
        assert_eq!(back, password());
    }
}

#[test]
fn sign_out_answer_after_a_recovery_submit_clears_the_key() {
    // `SignedOut` after a recovery submit means the save failed: the
    // fresh-email `return_to` holds no recovery snapshot, so the arrival wipes
    // the typed key even though no other effect clears it.
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(recovery_snapshot()),
    };
    let (next, fx) = run(
        from,
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::SignedOut,
        },
    );
    match next {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::SaveFailed);
            assert_eq!(*return_to, FormSnapshot::Email(EmailField::empty()));
        }
        other => panic!("expected SaveFailed, got {other:?}"),
    }
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn password_answer_after_recovery_2fa_opens_the_form() {
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(FormSnapshot::SecondFactor(totp(FlowPurpose::AccountRecovery))),
    };
    let (next, _) = run(
        from,
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert!(matches!(
        next,
        AuthState::Recovery {
            kind: RecoveryKind::Account,
            ..
        }
    ));
}

#[test]
fn password_answer_after_login_2fa_stays_on_password() {
    // The recovery mapping must not swallow the login path: a password
    // challenge to a login-purpose second factor still shows the form.
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(FormSnapshot::SecondFactor(totp(FlowPurpose::Login))),
    };
    let (next, fx) = run(
        from,
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert_eq!(next, password());
    assert!(has(&fx, &AuthEffect::Focus(Field::Password)));
}

#[test]
fn password_answer_to_a_recovery_submit_is_a_protocol_violation() {
    // `recover_with_key` only ever completes or fails; a password challenge to
    // the key submit fails closed instead of reopening the form.
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(recovery_snapshot()),
    };
    let (next, _) = run(
        from,
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert!(
        matches!(&next, AuthState::Failed { error, .. } if error.kind() == AuthErrorKind::Transient),
        "got {next:?}"
    );
}

#[test]
fn submit_recovery_sends_the_key_command() {
    // The key stays in the view buffer for correction (official formik retains
    // the value, `RecoveryForm.tsx:80-93`), so the submit sends without
    // clearing; leaving the form clears it instead.
    let (next, fx) = run(recovery(), AuthEvent::SubmitRecovery { non_empty: true });
    match next {
        AuthState::Busy { attempt, return_to } => {
            assert_ne!(attempt, 0);
            assert_eq!(*return_to, recovery_snapshot());
            assert_eq!(
                fx,
                vec![
                    AuthEffect::SendRecovery {
                        attempt,
                        kind: RecoveryKind::Account,
                    },
                    AuthEffect::Redraw
                ]
            );
        }
        other => panic!("SubmitRecovery must leave Recovery for Busy, got {other:?}"),
    }
}

#[test]
fn empty_recovery_submit_stays_with_redraw() {
    let (next, fx) = run(recovery(), AuthEvent::SubmitRecovery { non_empty: false });
    assert_eq!(next, recovery());
    assert_eq!(fx, vec![AuthEffect::Redraw]);
}

#[test]
fn incorrect_key_keeps_the_key_for_correction() {
    // Official formik retains the value (`RecoveryForm.tsx:80-93`); a 24-word
    // key must survive a correctable error for editing, like the TOTP code.
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(recovery_snapshot()),
    };
    let (next, fx) = run(
        from,
        AuthEvent::EngineError {
            attempt: Some(7),
            error: AuthError::new(AuthErrorKind::IncorrectRecoveryKey),
        },
    );
    match next {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::IncorrectRecoveryKey);
            assert!(error.retryable());
            assert_eq!(*return_to, recovery_snapshot());
        }
        other => panic!("a wrong key must fail retryably over Recovery, got {other:?}"),
    }
    assert!(!has(&fx, &AuthEffect::ClearSecrets), "the key stays: {fx:?}");
    assert!(has(&fx, &AuthEffect::Focus(Field::RecoveryKey)));
    assert!(has(&fx, &AuthEffect::Redraw));
}

#[test]
fn failed_recovery_retries_with_the_key_in_one_click() {
    let (next, fx) = run(failed_recovery(), AuthEvent::Retry);
    assert_eq!(next, recovery());
    assert!(has(&fx, &AuthEffect::Focus(Field::RecoveryKey)));
}

#[test]
fn signed_in_clears_the_key_and_opens_the_password_reset() {
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(recovery_snapshot()),
    };
    let (next, fx) = run(
        from,
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::SignedIn {
                user_id: 77,
                resumed: false,
            },
        },
    );
    assert!(
        matches!(
            next,
            AuthState::ChangePassword {
                session: SignedInSession {
                    user_id: 77,
                    resumed: false,
                    storage: None
                },
                ..
            }
        ),
        "{next:?}"
    );
    assert!(has(&fx, &AuthEffect::ClearSecrets));
    assert!(has(&fx, &AuthEffect::Focus(Field::NewPassword)));
}

#[test]
fn second_factor_recovery_with_a_held_key_still_lands_signed_in() {
    // Removing a factor with the SRP KEK held signs in directly (official
    // `two-factor/recover.tsx:110` only defers to `/credentials` without a KEK).
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(FormSnapshot::Recovery {
            email: "user@example.com".into(),
            kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
            origin: RecoveryOrigin::Password {
                email: "user@example.com".into(),
            },
        }),
    };
    let (next, fx) = run(
        from,
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::SignedIn {
                user_id: 77,
                resumed: false,
            },
        },
    );
    assert!(matches!(next, AuthState::SignedIn(_)), "{next:?}");
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn stale_recovery_answers_change_nothing() {
    let from = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(recovery_snapshot()),
    };
    let (next, fx) = run(
        from.clone(),
        AuthEvent::EngineAuthChanged {
            attempt: Some(6),
            state: EngineAuthState::SignedIn {
                user_id: 77,
                resumed: false,
            },
        },
    );
    assert_eq!(next, from);
    assert!(fx.is_empty(), "idle stays at zero frames: {fx:?}");
    let (next, fx) = run(
        from.clone(),
        AuthEvent::EngineError {
            attempt: Some(6),
            error: AuthError::new(AuthErrorKind::IncorrectRecoveryKey),
        },
    );
    assert_eq!(next, from);
    assert!(fx.is_empty());
}

#[test]
fn help_dialog_opens_and_dismisses_to_the_form() {
    let help = AuthState::RecoveryHelp {
        kind: RecoveryKind::Account,
        return_to: Box::new(recovery_snapshot()),
    };
    let (next, _) = run(recovery(), AuthEvent::ShowNoRecoveryKeyHelp);
    assert_eq!(next, help);
    let (next, fx) = run(help.clone(), AuthEvent::DismissHelp);
    assert_eq!(next, recovery());
    assert!(has(&fx, &AuthEffect::Focus(Field::RecoveryKey)));
    let (next, _) = run(help, AuthEvent::Back);
    assert_eq!(next, recovery());
}

#[test]
fn back_from_recovery_restores_the_origin_form() {
    let (next, fx) = run(recovery(), AuthEvent::Back);
    assert_eq!(next, password());
    assert!(has(&fx, &AuthEffect::Focus(Field::Password)));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
    let email_origin = AuthState::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::Account,
        origin: RecoveryOrigin::Email(EmailField::unchecked("user@example.com".into())),
    };
    let (next, fx) = run(email_origin, AuthEvent::Back);
    assert_eq!(next, AuthState::Email(EmailField::unchecked("user@example.com".into())));
    assert!(has(&fx, &AuthEffect::Focus(Field::Email)));
}

#[test]
fn restart_from_recovery_returns_to_a_fresh_email() {
    let (next, fx) = run(recovery(), AuthEvent::Restart);
    assert_eq!(next, AuthState::Email(EmailField::empty()));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
    assert!(has(&fx, &AuthEffect::Focus(Field::Email)));
}

#[test]
fn resumed_sign_in_wins_over_recovery() {
    let (next, _) = run(
        recovery(),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn {
                user_id: 7,
                resumed: true,
            },
        },
    );
    assert!(matches!(next, AuthState::SignedIn(_)));
}

#[test]
fn recovery_storms_go_quiet() {
    // Drive-to-silence probe: a flood of stale answers and empty submits must
    // change nothing and arm no timer — idle stays at zero frames with no
    // armed attempt outstanding.
    let mut state = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(recovery_snapshot()),
    };
    for attempt in 8..1008 {
        let (next, fx) = run(
            state,
            AuthEvent::EngineError {
                attempt: Some(attempt),
                error: AuthError::new(AuthErrorKind::IncorrectRecoveryKey),
            },
        );
        state = next;
        assert!(fx.is_empty(), "stale answers stay silent: {fx:?}");
    }
    assert!(matches!(state, AuthState::Busy { attempt: 7, .. }));
    let mut view = LoginView::new(recovery());
    for _ in 0..1000 {
        let events = view.primary_events();
        assert_eq!(events, vec![AuthEvent::SubmitRecovery { non_empty: false }]);
        // The machine answers `Redraw`, which the view consumes (Rune redraws
        // on the state change): nothing reaches the shell.
        assert!(view.dispatch_all(events).is_empty());
        assert!(matches!(view.auth(), AuthState::Recovery { .. }));
    }
}

#[test]
fn two_factor_recovery_primary_submits_the_key() {
    // The 2FA-recovery form renders the recovery-key field; its Recover button
    // submits (the engine answers `Unsupported` inline until 2FA recovery
    // lands) instead of emitting nothing.
    let mut view = LoginView::new(AuthState::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::TwoFactor(TwoFactorKind::Passkey),
        origin: RecoveryOrigin::PasskeyWaiting {
            prior: both_opts(),
            phase: PasskeyIdlePhase::Waiting,
        },
    });
    view.set_recovery_key(
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
    );
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::SubmitRecovery { non_empty: true }]
    );
}

#[test]
fn recovery_help_from_a_failed_form_restores_then_opens() {
    // The help link stays live after an `Incorrect recovery key` (round-1
    // review): the view chains `Retry` before `ShowNoRecoveryKeyHelp` because
    // the machine ignores the dialog event on `Failed`.
    let mut view = LoginView::new(AuthState::Failed {
        error: AuthError::new(AuthErrorKind::IncorrectRecoveryKey),
        return_to: Box::new(recovery_snapshot()),
    });
    assert_eq!(
        view.help_events(),
        vec![AuthEvent::Retry, AuthEvent::ShowNoRecoveryKeyHelp]
    );
    let fx = view.dispatch_all(view.help_events());
    assert!(matches!(
        view.auth(),
        AuthState::RecoveryHelp {
            kind: RecoveryKind::Account,
            ..
        }
    ));
    // `Retry` restores the form (focus moves to the key) before help opens;
    // the machine's `Redraw` is consumed by the view.
    assert!(fx.iter().any(|e| matches!(e, AuthEffect::Focus(Field::RecoveryKey))));
}

#[test]
fn recovery_view_keeps_the_key_across_failure_and_resubmits() {
    // End to end through the view buffers: submit moves nothing out of the
    // buffer (correction keeps it), failure keeps it, and the next primary
    // press chains `Retry` before the resubmit.
    let mut view = LoginView::new(recovery());
    view.set_recovery_key("abandon abandon art");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::SubmitRecovery { non_empty: true }]
    );
    let fx = view.dispatch_all(vec![AuthEvent::SubmitRecovery { non_empty: true }]);
    assert!(
        has(
            &fx,
            &AuthEffect::SendRecovery {
                attempt: 1,
                kind: RecoveryKind::Account,
            }
        ) || fx.iter().any(|e| matches!(e, AuthEffect::SendRecovery { .. }))
    );
    assert!(matches!(view.auth(), AuthState::Busy { .. }));
    let attempt = match view.auth() {
        AuthState::Busy { attempt, .. } => *attempt,
        other => panic!("expected Busy, got {other:?}"),
    };
    view.dispatch_all(vec![AuthEvent::EngineError {
        attempt: Some(attempt),
        error: AuthError::new(AuthErrorKind::IncorrectRecoveryKey),
    }]);
    assert!(matches!(view.auth(), AuthState::Failed { .. }));
    assert_eq!(view.recovery_edit().text, "abandon abandon art");
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::Retry, AuthEvent::SubmitRecovery { non_empty: true }]
    );
}

#[test]
fn recovery_view_arms_required_on_empty_submit() {
    let mut view = LoginView::new(recovery());
    assert_eq!(
        view.primary_events(),
        vec![AuthEvent::SubmitRecovery { non_empty: false }]
    );
    let _ = view.dispatch_all(vec![AuthEvent::SubmitRecovery { non_empty: false }]);
    assert!(matches!(view.auth(), AuthState::Recovery { .. }));
    assert_eq!(view.recovery_hint(), ente_feature_auth::RecoveryValidity::Empty);
    view.recovery_edit_mut().replace_text("a");
    view.recovery_changed();
    assert_eq!(view.recovery_hint(), ente_feature_auth::RecoveryValidity::Unchecked);
}

#[test]
fn second_factor_removal_in_account_recovery_reaches_the_account_key_form() {
    // Forgot password → OTT → 2FA → `Lost two-factor device` → key: the engine's
    // no-KEK path answers `Password`, but the flow stays in account recovery
    // (`recover.tsx:34-58`; official then routes `/credentials` via the held
    // response). It must not fail transiently.
    let opts = SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: ente_feature_auth::FlowPurpose::AccountRecovery,
        factors: SecondFactorMethods::TotpOnly,
    };
    let snapshot = FormSnapshot::Recovery {
        email: "user@example.com".into(),
        kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
        origin: RecoveryOrigin::SecondFactor(opts.clone()),
    };
    let (next, fx) = run(
        AuthState::Busy {
            attempt: 9,
            return_to: Box::new(snapshot),
        },
        AuthEvent::EngineAuthChanged {
            attempt: Some(9),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert_eq!(
        next,
        AuthState::Recovery {
            email: "user@example.com".into(),
            kind: RecoveryKind::Account,
            origin: RecoveryOrigin::SecondFactor(opts),
        }
    );
    assert!(has(&fx, &AuthEffect::Focus(ente_feature_auth::Field::RecoveryKey)));
}

#[test]
fn second_factor_removal_in_a_login_flow_reaches_the_password_form() {
    let opts = SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: ente_feature_auth::FlowPurpose::Login,
        factors: SecondFactorMethods::TotpOnly,
    };
    let (next, _) = run(
        AuthState::Busy {
            attempt: 9,
            return_to: Box::new(FormSnapshot::Recovery {
                email: "user@example.com".into(),
                kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
                origin: RecoveryOrigin::SecondFactor(opts),
            }),
        },
        AuthEvent::EngineAuthChanged {
            attempt: Some(9),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
    );
    assert!(matches!(next, AuthState::Password { .. }));
}
