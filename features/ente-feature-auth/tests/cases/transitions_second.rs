//! One test per §3.1 row for `SecondFactor` / `PasskeyWaiting` / `Recovery` /
//! `RecoveryHelp`.

#![forbid(unsafe_code)]

use crate::common;

fn fixture_passkey(url: &str) -> ente_sync::auth::PasskeyUrl {
    match ente_sync::auth::PasskeyUrl::parse(url.into()) {
        Some(url) => url,
        None => panic!("fixture passkey url"),
    }
}

use common::{both_opts, has, has_send, passkey_only_opts, run, totp_opts};
use ente_feature_auth::{
    AuthEffect, AuthError, AuthErrorKind, AuthEvent, AuthState, EmailField, EngineAuthState, Field, FormSnapshot,
    PasskeyPhase, RecoveryKind, RecoveryOrigin, SecondFactorMethods, SecondFactorOptions, TwoFactorKind,
};

#[test]
fn totp_submit_sends_code_and_keeps_it_for_correction() {
    let (next, fx) = run(
        AuthState::SecondFactor(totp_opts()),
        AuthEvent::SubmitCode { is_six_digits: true },
    );
    match next {
        AuthState::Busy { attempt, .. } => {
            assert!(attempt > 0);
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendCode { attempt: a } if *a == attempt
            )));
            // #65: the TOTP screen keeps the typed code in its zeroizing buffer, so the
            // submit must not clear it (unlike the email code). Mutation: re-adding
            // `ClearSecrets` here fails this pin.
            assert_eq!(fx, [AuthEffect::SendCode { attempt }, AuthEffect::Redraw]);
        }
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn passkey_only_submit_is_ignored() {
    let from = AuthState::SecondFactor(passkey_only_opts());
    let (next, fx) = run(from.clone(), AuthEvent::SubmitCode { is_six_digits: true });
    assert_eq!(next, from);
    assert!(fx.is_empty());
}

#[test]
fn short_totp_submit_redraws_for_required_and_sends_nothing() {
    let from = AuthState::SecondFactor(totp_opts());
    let (next, fx) = run(from.clone(), AuthEvent::SubmitCode { is_six_digits: false });
    assert_eq!(next, from);
    assert!(!has_send(&fx));
    // The inline `Required` hint needs the redraw; nothing leaves the form
    // (`TwoFactorForm.tsx:28-32`).
    assert_eq!(fx, [AuthEffect::Redraw]);
}

#[test]
fn open_passkey_enters_waiting_with_browser() {
    let (next, fx) = run(AuthState::SecondFactor(both_opts()), AuthEvent::OpenPasskey);
    assert_eq!(
        next,
        AuthState::PasskeyWaiting {
            prior: both_opts(),
            phase: PasskeyPhase::Waiting,
        }
    );
    assert_eq!(
        fx,
        [
            AuthEffect::OpenBrowser {
                url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=x")
            },
            AuthEffect::ClearSecrets,
            AuthEffect::Redraw
        ]
    );
}

#[test]
fn open_passkey_on_totp_only_is_ignored() {
    let from = AuthState::SecondFactor(totp_opts());
    let (next, fx) = run(from.clone(), AuthEvent::OpenPasskey);
    assert_eq!(next, from);
    assert!(fx.is_empty());
}

#[test]
fn matching_2fa_recovery_starts() {
    let (next, fx) = run(
        AuthState::SecondFactor(both_opts()),
        AuthEvent::RecoverTwoFactor(TwoFactorKind::Totp),
    );
    match next {
        AuthState::Busy { attempt, .. } => assert!(fx.iter().any(|e| matches!(
            e,
            AuthEffect::SendStartTwoFactorRecovery { attempt: a, kind: TwoFactorKind::Totp }
            if *a == attempt
        ))),
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn disabled_factor_recovery_is_ignored() {
    let from = AuthState::SecondFactor(totp_opts());
    let (next, fx) = run(from.clone(), AuthEvent::RecoverTwoFactor(TwoFactorKind::Passkey));
    assert_eq!(next, from);
    assert!(fx.is_empty());
}

#[test]
fn second_factor_back_restores_email() {
    let (next, fx) = run(AuthState::SecondFactor(totp_opts()), AuthEvent::Back);
    assert_eq!(next, AuthState::Email(EmailField::unchecked("user@example.com".into())));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn second_factor_restart_clears() {
    let (next, _) = run(AuthState::SecondFactor(totp_opts()), AuthEvent::Restart);
    assert_eq!(next, AuthState::Email(EmailField::empty()));
}

fn waiting() -> AuthState {
    AuthState::PasskeyWaiting {
        prior: both_opts(),
        phase: PasskeyPhase::Waiting,
    }
}

fn checking(queued: bool) -> (AuthState, u64) {
    let attempt = ente_feature_auth::next_attempt();
    (
        AuthState::PasskeyWaiting {
            prior: both_opts(),
            phase: PasskeyPhase::Checking {
                attempt,
                deep_link_queued: queued,
            },
        },
        attempt,
    )
}

#[test]
fn reopening_browser_resets_stalled() {
    let stalled = AuthState::PasskeyWaiting {
        prior: both_opts(),
        phase: PasskeyPhase::Stalled,
    };
    let (next, fx) = run(stalled, AuthEvent::OpenPasskey);
    assert_eq!(next, waiting());
    assert!(fx.iter().any(|e| matches!(e, AuthEffect::OpenBrowser { .. })));
}

#[test]
fn check_status_starts_single_poll() {
    let (next, fx) = run(waiting(), AuthEvent::CheckPasskeyStatus);
    match next {
        AuthState::PasskeyWaiting {
            phase:
                PasskeyPhase::Checking {
                    attempt,
                    deep_link_queued: false,
                },
            ..
        } => {
            assert!(attempt > 0);
            assert_eq!(
                fx,
                [
                    AuthEffect::SendPollPasskey {
                        attempt,
                        deadline_secs: ente_feature_auth::PASSKEY_POLL_DEADLINE_SECS
                    },
                    AuthEffect::Redraw
                ]
            );
        }
        other => panic!("expected Checking, got {other:?}"),
    }
}

#[test]
fn deep_link_while_waiting_completes_at_once() {
    let (next, fx) = run(waiting(), AuthEvent::PasskeyDeepLinkArrived);
    match next {
        AuthState::Busy { attempt, .. } => {
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendPasskeyDeepLink { attempt: a } if *a == attempt
            )));
            assert!(has(&fx, &AuthEffect::ClearSecrets));
        }
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn deep_link_while_checking_keeps_poll() {
    let (state, attempt) = checking(false);
    let (next, fx) = run(state, AuthEvent::PasskeyDeepLinkArrived);
    assert_eq!(
        next,
        AuthState::PasskeyWaiting {
            prior: both_opts(),
            phase: PasskeyPhase::Checking {
                attempt,
                deep_link_queued: true,
            },
        }
    );
    assert_eq!(fx, vec![AuthEffect::Redraw]);
    assert!(!has_send(&fx));
}

#[test]
fn pending_poll_without_queue_stalls() {
    let (state, attempt) = checking(false);
    let (next, _) = run(state, AuthEvent::EnginePasskeyPending { attempt });
    assert_eq!(
        next,
        AuthState::PasskeyWaiting {
            prior: both_opts(),
            phase: PasskeyPhase::Stalled,
        }
    );
}

#[test]
fn pending_poll_with_queue_dequeues_deep_link() {
    let (state, attempt) = checking(true);
    let (next, fx) = run(state, AuthEvent::EnginePasskeyPending { attempt });
    match next {
        AuthState::Busy { attempt: follow, .. } => {
            assert_ne!(follow, attempt, "dequeued completion mints a fresh attempt");
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendPasskeyDeepLink { attempt: a } if *a == follow
            )));
            assert!(has(&fx, &AuthEffect::ClearSecrets));
        }
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn sign_in_answer_wins_over_queued_deep_link() {
    let (state, attempt) = checking(true);
    let (next, fx) = run(
        state,
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::SignedIn {
                user_id: 7,
                resumed: false,
            },
        },
    );
    assert!(matches!(next, AuthState::SignedIn(_)));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
    // reason: the poll answer ends the flow; a second completion command after sign-in
    // would hit a closed engine worker.
    assert!(!has_send(&fx));
}

#[test]
fn retryable_poll_error_with_queue_dequeues_deep_link() {
    let (state, attempt) = checking(true);
    let (next, fx) = run(
        state,
        AuthEvent::EngineError {
            attempt: Some(attempt),
            error: AuthError::new(AuthErrorKind::NetworkUnavailable),
        },
    );
    match next {
        AuthState::Busy { attempt: follow, .. } => {
            assert_ne!(follow, attempt, "dequeued completion mints a fresh attempt");
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendPasskeyDeepLink { attempt: a } if *a == follow
            )));
            assert!(has(&fx, &AuthEffect::ClearSecrets));
        }
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn retryable_poll_error_without_queue_fails_to_waiting() {
    let (state, attempt) = checking(false);
    let error = AuthError::new(AuthErrorKind::NetworkUnavailable);
    let (next, fx) = run(
        state,
        AuthEvent::EngineError {
            attempt: Some(attempt),
            error: error.clone(),
        },
    );
    assert_eq!(
        next,
        AuthState::Failed {
            error,
            return_to: Box::new(FormSnapshot::PasskeyWaiting {
                prior: both_opts(),
                phase: PasskeyPhase::Waiting,
            }),
        }
    );
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn fatal_poll_error_fails_to_fresh_email() {
    let (state, attempt) = checking(false);
    let error = AuthError::new(AuthErrorKind::SessionExpired);
    let (next, _) = run(
        state,
        AuthEvent::EngineError {
            attempt: Some(attempt),
            error: error.clone(),
        },
    );
    assert_eq!(
        next,
        AuthState::Failed {
            error,
            return_to: Box::new(FormSnapshot::Email(EmailField::empty())),
        }
    );
}

#[test]
fn stale_poll_answer_is_ignored() {
    let (state, attempt) = checking(false);
    for stale in [attempt - 1, attempt + 1] {
        let (next, fx) = run(state.clone(), AuthEvent::EnginePasskeyPending { attempt: stale });
        assert_eq!(next, state);
        assert!(fx.is_empty());
    }
}

#[test]
fn back_and_restart_are_disabled_while_checking() {
    let (state, _) = checking(false);
    for event in [AuthEvent::Back, AuthEvent::Restart] {
        let name = format!("{event:?}");
        let (next, fx) = run(state.clone(), event);
        assert_eq!(next, state, "{name} must not orphan the in-flight poll");
        assert!(fx.is_empty());
    }
}

#[test]
fn back_while_waiting_restores_choice() {
    let (next, _) = run(waiting(), AuthEvent::Back);
    assert_eq!(next, AuthState::SecondFactor(both_opts()));
}

#[test]
fn passkey_recovery_starts_from_waiting() {
    let (next, fx) = run(waiting(), AuthEvent::RecoverTwoFactor(TwoFactorKind::Passkey));
    match next {
        AuthState::Busy { attempt, .. } => assert!(fx.iter().any(|e| matches!(
            e,
            AuthEffect::SendStartTwoFactorRecovery { attempt: a, kind: TwoFactorKind::Passkey }
            if *a == attempt
        ))),
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn totp_recovery_from_passkey_screen_is_ignored() {
    let (next, fx) = run(waiting(), AuthEvent::RecoverTwoFactor(TwoFactorKind::Totp));
    assert_eq!(next, waiting());
    assert!(fx.is_empty());
}

fn recovery(kind: RecoveryKind) -> AuthState {
    AuthState::Recovery {
        email: "user@example.com".into(),
        kind,
        origin: RecoveryOrigin::Password {
            email: "user@example.com".into(),
        },
    }
}

#[test]
fn submit_recovery_sends() {
    let (next, fx) = run(
        recovery(RecoveryKind::Account),
        AuthEvent::SubmitRecovery { non_empty: true },
    );
    match next {
        AuthState::Busy { attempt, .. } => {
            assert!(fx.iter().any(|e| matches!(
                e,
                AuthEffect::SendRecovery { attempt: a, kind: RecoveryKind::Account }
                if *a == attempt
            )));
            assert_eq!(
                fx,
                [
                    AuthEffect::SendRecovery {
                        attempt,
                        kind: RecoveryKind::Account
                    },
                    AuthEffect::Redraw
                ]
            );
        }
        other => panic!("expected Busy, got {other:?}"),
    }
}

#[test]
fn submit_empty_recovery_sends_nothing() {
    let from = recovery(RecoveryKind::Account);
    let (next, fx) = run(from.clone(), AuthEvent::SubmitRecovery { non_empty: false });
    assert_eq!(next, from);
    assert!(!has_send(&fx));
}

#[test]
fn no_recovery_key_help_roundtrips() {
    let from = recovery(RecoveryKind::TwoFactor(TwoFactorKind::Totp));
    let (help, _) = run(from.clone(), AuthEvent::ShowNoRecoveryKeyHelp);
    let (back, fx) = run(help, AuthEvent::DismissHelp);
    assert_eq!(back, from);
    assert!(has(&fx, &AuthEffect::Focus(Field::RecoveryKey)));
}

#[test]
fn recovery_back_restores_each_origin() {
    let passkey_only = SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: ente_feature_auth::FlowPurpose::Login,
        factors: SecondFactorMethods::PasskeyOnly {
            url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=y"),
        },
    };
    // reason: each row pins the exact restored screen — including the prior challenge
    // options and the waiting (never checking) phase — so a restore that invents a poll
    // or swaps options fails loudly.
    let cases: Vec<(RecoveryOrigin, AuthState, Option<Field>)> = vec![
        (
            RecoveryOrigin::Email(EmailField::unchecked("user@example.com".into())),
            AuthState::Email(EmailField::unchecked("user@example.com".into())),
            Some(Field::Email),
        ),
        (
            RecoveryOrigin::Password {
                email: "user@example.com".into(),
            },
            AuthState::Password {
                email: "user@example.com".into(),
            },
            Some(Field::Password),
        ),
        (
            RecoveryOrigin::SecondFactor(totp_opts()),
            AuthState::SecondFactor(totp_opts()),
            Some(Field::Code),
        ),
        // reason: a passkey-only second factor has no code field, so restoring it takes
        // no focus target either.
        (
            RecoveryOrigin::SecondFactor(passkey_only.clone()),
            AuthState::SecondFactor(passkey_only),
            None,
        ),
        (
            RecoveryOrigin::PasskeyWaiting {
                prior: both_opts(),
                phase: ente_feature_auth::PasskeyIdlePhase::Waiting,
            },
            AuthState::PasskeyWaiting {
                prior: both_opts(),
                phase: PasskeyPhase::Waiting,
            },
            None,
        ),
    ];
    for (origin, expected, focus) in cases {
        let from = AuthState::Recovery {
            email: "user@example.com".into(),
            kind: RecoveryKind::Account,
            origin,
        };
        let (next, fx) = run(from, AuthEvent::Back);
        assert_eq!(next, expected);
        assert!(has(&fx, &AuthEffect::ClearSecrets));
        match focus {
            Some(field) => assert!(has(&fx, &AuthEffect::Focus(field))),
            // reason: button-only screens take no focus target.
            None => assert_eq!(fx, vec![AuthEffect::ClearSecrets, AuthEffect::Redraw]),
        }
    }
}

#[test]
fn recovery_ignores_dismiss_without_help() {
    let from = recovery(RecoveryKind::Account);
    let (next, fx) = run(from.clone(), AuthEvent::DismissHelp);
    assert_eq!(next, from);
    assert!(fx.is_empty());
}

#[test]
fn recovery_help_ignores_retry() {
    let (help, _) = run(recovery(RecoveryKind::Account), AuthEvent::ShowNoRecoveryKeyHelp);
    assert!(
        matches!(help, AuthState::RecoveryHelp { .. }),
        "setup must reach RecoveryHelp, got {help:?}"
    );
    let (same, no_fx) = run(help.clone(), AuthEvent::Retry);
    assert_eq!(same, help);
    assert!(no_fx.is_empty());
}

#[test]
fn recovery_and_help_restart_clears() {
    for start in [
        recovery(RecoveryKind::Account),
        AuthState::RecoveryHelp {
            kind: RecoveryKind::Account,
            return_to: Box::new(FormSnapshot::Recovery {
                email: "user@example.com".into(),
                kind: RecoveryKind::Account,
                origin: RecoveryOrigin::Password {
                    email: "user@example.com".into(),
                },
            }),
        },
    ] {
        let (next, fx) = run(start, AuthEvent::Restart);
        assert_eq!(next, AuthState::Email(EmailField::empty()));
        assert!(has(&fx, &AuthEffect::ClearSecrets));
    }
}

#[test]
fn resumed_sign_in_wins_over_recovery() {
    let (next, fx) = run(
        recovery(RecoveryKind::Account),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn {
                user_id: 7,
                resumed: true,
            },
        },
    );
    assert!(matches!(next, AuthState::SignedIn(_)));
    assert!(has(&fx, &AuthEffect::ClearSecrets));
}

#[test]
fn stalled_passkey_recovery_restores_stalled_on_back_and_retry() {
    let (checking, poll) = checking(false);
    let (stalled, _) = run(checking, AuthEvent::EnginePasskeyPending { attempt: poll });
    assert!(matches!(
        stalled,
        AuthState::PasskeyWaiting {
            phase: PasskeyPhase::Stalled,
            ..
        }
    ));
    let (busy, _) = run(stalled.clone(), AuthEvent::RecoverTwoFactor(TwoFactorKind::Passkey));
    let AuthState::Busy { attempt, .. } = busy else {
        panic!("not busy")
    };
    let (recovery, _) = run(
        busy.clone(),
        AuthEvent::EngineTwoFactorRecoveryReady {
            attempt,
            kind: TwoFactorKind::Passkey,
        },
    );
    assert_eq!(run(recovery, AuthEvent::Back).0, stalled);
    let (failed, _) = run(
        busy,
        AuthEvent::EngineError {
            attempt: Some(attempt),
            error: AuthError::new(AuthErrorKind::NetworkUnavailable),
        },
    );
    assert_eq!(run(failed, AuthEvent::Retry).0, stalled);
}

#[test]
fn direct_deep_link_sends_before_clearing() {
    let (next, fx) = run(waiting(), AuthEvent::PasskeyDeepLinkArrived);
    let AuthState::Busy { attempt, .. } = next else {
        panic!("not busy")
    };
    assert_eq!(
        fx,
        [
            AuthEffect::SendPasskeyDeepLink { attempt },
            AuthEffect::ClearSecrets,
            AuthEffect::Redraw
        ]
    );
}

#[test]
fn poll_deadline_recovers_from_silence_and_untagged_nonfatal_errors() {
    let (checking, attempt) = checking(false);
    let (unchanged, fx) = run(
        checking.clone(),
        AuthEvent::EngineError {
            attempt: None,
            error: AuthError::new(AuthErrorKind::NetworkUnavailable),
        },
    );
    assert_eq!(unchanged, checking);
    assert!(fx.is_empty(), "unrelated background error must not answer this poll");
    let (stalled, fx) = run(unchanged, AuthEvent::PasskeyPollExpired { attempt });
    assert_eq!(
        stalled,
        AuthState::PasskeyWaiting {
            prior: both_opts(),
            phase: PasskeyPhase::Stalled
        }
    );
    assert_eq!(fx, [AuthEffect::RetirePasskeyPoll { attempt }, AuthEffect::Redraw]);
    let (back, _) = run(stalled.clone(), AuthEvent::Back);
    assert_eq!(back, AuthState::SecondFactor(both_opts()));
    let (new_poll, _) = run(stalled, AuthEvent::CheckPasskeyStatus);
    let (same, fx) = run(new_poll.clone(), AuthEvent::PasskeyPollExpired { attempt });
    assert_eq!(same, new_poll);
    assert!(fx.is_empty());
    let (same, fx) = run(
        same,
        AuthEvent::EngineAuthChanged {
            attempt: Some(attempt),
            state: EngineAuthState::SignedIn {
                user_id: 99,
                resumed: false,
            },
        },
    );
    assert_eq!(same, new_poll, "retired answer cannot replace the active flow");
    assert!(fx.is_empty());
}

#[test]
fn resumed_sign_in_retires_poll_before_clearing_handoff() {
    let (checking, attempt) = checking(true);
    let (signed_in, fx) = run(
        checking,
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn {
                user_id: 7,
                resumed: true,
            },
        },
    );
    assert!(matches!(signed_in, AuthState::SignedIn(_)));
    assert_eq!(
        fx,
        [
            AuthEffect::RetirePasskeyPoll { attempt },
            AuthEffect::ClearSecrets,
            AuthEffect::Redraw
        ]
    );
    let (same, fx) = run(signed_in.clone(), AuthEvent::PasskeyPollExpired { attempt });
    assert_eq!(same, signed_in);
    assert!(fx.is_empty());
    let (same, fx) = run(same, AuthEvent::EnginePasskeyPending { attempt });
    assert_eq!(same, signed_in);
    assert!(fx.is_empty());
}

#[test]
fn poll_expiry_consumes_queued_deep_link_after_retiring_poll() {
    let (checking, attempt) = checking(true);
    let (busy, fx) = run(checking, AuthEvent::PasskeyPollExpired { attempt });
    let AuthState::Busy {
        attempt: follow,
        ref return_to,
    } = busy
    else {
        panic!("queued expiry must enter Busy")
    };
    assert_ne!(follow, attempt);
    assert_eq!(
        &**return_to,
        &FormSnapshot::PasskeyWaiting {
            prior: both_opts(),
            phase: PasskeyPhase::Waiting
        }
    );
    assert_eq!(
        fx,
        [
            AuthEffect::RetirePasskeyPoll { attempt },
            AuthEffect::SendPasskeyDeepLink { attempt: follow },
            AuthEffect::ClearSecrets,
            AuthEffect::Redraw
        ]
    );
    let (same, fx) = run(busy.clone(), AuthEvent::PasskeyPollExpired { attempt });
    assert_eq!(same, busy);
    assert!(fx.is_empty());
}

// Controlled-clock/commit-barrier coverage now lives in ente-sync::runner::auth_tests.

#[test]
fn totp_challenge_enters_the_two_factor_screen() {
    let email = "user@example.com";
    let (next, fx) = run(
        AuthState::Busy {
            attempt: 7,
            return_to: Box::new(FormSnapshot::Password { email: email.into() }),
        },
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::SecondFactor(common::totp_opts()),
        },
    );
    assert_eq!(next, AuthState::SecondFactor(totp_opts()));
    assert_eq!(fx, [AuthEffect::Focus(Field::Code), AuthEffect::Redraw]);
    assert!(
        !fx.iter().any(|effect| matches!(effect, AuthEffect::OpenBrowser { .. })),
        "TOTP never opens a browser"
    );
}

#[test]
fn passkey_only_challenge_enters_waiting_and_opens_the_browser() {
    let opts = common::passkey_only_opts();
    let url = opts.factors.passkey_target().expect("passkey-only target").clone();
    let (next, fx) = run(
        AuthState::Busy {
            attempt: 7,
            return_to: Box::new(FormSnapshot::Password {
                email: "user@example.com".into(),
            }),
        },
        AuthEvent::EngineAuthChanged {
            attempt: Some(7),
            state: EngineAuthState::SecondFactor(opts.clone()),
        },
    );
    assert_eq!(
        next,
        AuthState::PasskeyWaiting {
            prior: opts.clone(),
            phase: PasskeyPhase::Waiting,
        }
    );
    assert!(has(&fx, &AuthEffect::OpenBrowser { url }), "{fx:?}");
    assert!(has(&fx, &AuthEffect::ClearSecrets));
    assert!(has(&fx, &AuthEffect::Redraw));
    // `Back` restores the second-factor choice the waiting screen came from.
    let (choice, _) = run(next, AuthEvent::Back);
    assert_eq!(choice, AuthState::SecondFactor(opts));
}

#[test]
fn passkey_only_second_factor_starts_passkey_recovery() {
    // `Go back` from the waiting screen shows the passkey-only `SecondFactor`
    // screen; its recovery link must ask for the passkey factor
    // (`PasskeyVerificationForm.tsx:120-125`), not the unreachable TOTP one.
    let (next, fx) = run(
        AuthState::SecondFactor(passkey_only_opts()),
        AuthEvent::RecoverTwoFactor(TwoFactorKind::Passkey),
    );
    match next {
        AuthState::Busy { attempt, .. } => assert!(fx.iter().any(|e| matches!(
            e,
            AuthEffect::SendStartTwoFactorRecovery { attempt: a, kind: TwoFactorKind::Passkey }
            if *a == attempt
        ))),
        other => panic!("expected Busy, got {other:?}"),
    }
}
