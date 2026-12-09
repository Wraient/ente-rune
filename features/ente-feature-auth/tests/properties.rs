#![forbid(unsafe_code)]

//! Model-based property test over §3 (§6, review-checklist 17-20).
//!
//! A deterministic xorshift walk drives `step` through hundreds of seeded runs. The
//! oracle re-implements each invariant from the public types only: it never calls the
//! machine's helpers, uses literals for expectations, performs zero I/O/sleeps, and
//! generates every event variant (incl. stale attempts and both 6-digit branches).

mod property;
use property::*;

fn fixture_passkey(url: &str) -> ente_sync::auth::PasskeyUrl {
    match ente_sync::auth::PasskeyUrl::parse(url.into()) {
        Some(url) => url,
        None => panic!("fixture passkey url"),
    }
}
use ente_feature_auth::{
    Attempt, AuthEffect, AuthEvent, AuthState, EngineAuthState, FlowPurpose, FormSnapshot, IdleResend, PasskeyPhase,
    ResendPhase, SecondFactorMethods, SecondFactorOptions, SignOutStart, SignedInSession, step,
};

fn drive_to_checking_queued() -> (AuthState, Vec<Attempt>, Option<Attempt>) {
    let mut issued = Vec::new();
    // reason: build the deep state directly from public constructors (a scripted walk
    // would need a full login through engine answers); every later attempt still comes
    // from the machine.
    let mut state = AuthState::PasskeyWaiting {
        prior: SecondFactorOptions {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            factors: SecondFactorMethods::Both {
                passkey_url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=b"),
            },
        },
        phase: PasskeyPhase::Waiting,
    };
    let fx = step(&mut state, AuthEvent::CheckPasskeyStatus);
    issued_in(&fx, &mut issued);
    let fx = step(&mut state, AuthEvent::PasskeyDeepLinkArrived);
    issued_in(&fx, &mut issued);
    assert!(matches!(
        state,
        AuthState::PasskeyWaiting {
            phase: PasskeyPhase::Checking {
                deep_link_queued: true,
                ..
            },
            ..
        }
    ));
    (state, issued, None)
}

fn drive_to_busy_email_cooldown() -> (AuthState, Vec<Attempt>, Option<Attempt>) {
    let mut issued = Vec::new();
    let mut state = AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Ready,
        wrong: 0,
    };
    // reason: a real timer value comes from a real `SendResend`; mint it through the
    // machine instead of inventing one (`ResendCode` from `Ready` is the only sender).
    let fx = step(&mut state, AuthEvent::ResendCode);
    issued_in(&fx, &mut issued);
    let timer = match &state {
        AuthState::EmailCode {
            resend: ResendPhase::Sending { attempt },
            ..
        } => *attempt,
        other => panic!("expected Sending, got {other:?}"),
    };
    let fx = step(&mut state, AuthEvent::EngineResendSent { attempt: timer });
    issued_in(&fx, &mut issued);
    // The walk's shell timer comes from the emitted arm effect, never from reading the
    // reducer's state: a drive that stores a cooldown without arming fails here, not
    // deep inside a walk.
    let armed = fx.iter().find_map(|e| match e {
        AuthEffect::ArmResendCooldown { timer, .. } => Some(*timer),
        _ => None,
    });
    assert_eq!(armed, Some(timer), "drive setup requires the arm effect");
    let fx = step(&mut state, AuthEvent::SubmitCode { is_six_digits: true });
    issued_in(&fx, &mut issued);
    assert!(matches!(state, AuthState::Busy { .. }));
    (state, issued, armed)
}

fn walk(seed: u64, start: AuthState, mut issued: Vec<Attempt>, mut shell: Option<Attempt>, steps: usize) {
    let mut rng = Rng::new(seed);
    let mut state = start;
    for _ in 0..steps {
        let event = random_event(&mut rng, &state, shell, &issued);
        let pre = state.clone();
        let fx = step(&mut state, event.clone());
        issued_in(&fx, &mut issued);
        check_invariants(&pre, &event, &state, &fx, &issued);
        // Independent shell-timer bookkeeping: the walk tracks Arm/Disarm/matching
        // ticks itself and requires the reducer's snapshot to agree afterwards.
        for e in &fx {
            match e {
                AuthEffect::ArmResendCooldown { timer, .. } => shell = Some(*timer),
                AuthEffect::DisarmResendCooldown => shell = None,
                _ => {}
            }
        }
        if let AuthEvent::ResendTick { timer } = &event
            && Some(*timer) == shell
        {
            shell = None;
        }
        assert_eq!(
            armed(&state),
            shell,
            "shell timer disagrees with reducer after {event:?}: {pre:?} -> {state:?}"
        );
    }
}

/// Every random-event outcome must stay reachable: the fallback is the only source of
/// `PasskeyPollExpired`, so widening an explicit arm must also widen the selector.
#[test]
fn random_events_keep_passkey_expiry_reachable() {
    let mut rng = Rng::new(41);
    let state = AuthState::Email(ente_feature_auth::EmailField::empty());
    let saw = (0..4096)
        .map(|_| random_event(&mut rng, &state, None, &[]))
        .any(|event| matches!(event, AuthEvent::PasskeyPollExpired { .. }));
    assert!(saw, "random_event must still generate PasskeyPollExpired");
}

#[test]
fn property_login_walks_hold_invariants() {
    for seed in 1..=120 {
        walk(seed, AuthState::Booting, Vec::new(), None, 40);
    }
}

#[test]
fn property_passkey_queue_walks_hold_invariants() {
    for seed in 1001..=1060 {
        let (start, issued, shell) = drive_to_checking_queued();
        walk(seed, start, issued, shell, 30);
    }
}

#[test]
fn property_password_reset_walks_hold_invariants() {
    for seed in 3001..=3060 {
        let start = AuthState::ChangePassword {
            email: "user@example.com".into(),
            session: SignedInSession {
                user_id: 7,
                resumed: false,
                storage: None,
            },
        };
        walk(seed, start, Vec::new(), None, 30);
    }
}

#[test]
fn property_busy_cooldown_walks_hold_invariants() {
    for seed in 2001..=2060 {
        let (start, issued, shell) = drive_to_busy_email_cooldown();
        walk(seed, start, issued, shell, 30);
    }
}

#[test]
#[should_panic(expected = "stored attempt must match the sent command")]
fn stored_attempt_must_match_the_sent_command() {
    // reason: pins the oracle rule directly — a `Busy` holding an older attempt than
    // the `SendCode` that created it must fail even when the stored ID was issued
    // before, so the history check alone cannot catch it.
    let pre = AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Ready,
        wrong: 0,
    };
    let event = AuthEvent::SubmitCode { is_six_digits: true };
    let post = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(FormSnapshot::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: IdleResend::Ready,
            wrong: 0,
        }),
    };
    let fx = vec![
        AuthEffect::SendCode { attempt: 8 },
        AuthEffect::ClearSecrets,
        AuthEffect::Redraw,
    ];
    check_invariants(&pre, &event, &post, &fx, &[7, 8]);
}

#[test]
#[should_panic(expected = "resend must send and store exactly one fresh command")]
fn resend_must_store_the_attempt_it_sends() {
    // reason: pins the oracle rule directly — two sends for one resend must fail
    // even when the stored attempt matches one of them, so neither the history check
    // nor the one-command check can catch it alone.
    let pre = AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Ready,
        wrong: 0,
    };
    let event = AuthEvent::ResendCode;
    let post = AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Sending { attempt: 9 },
        wrong: 0,
    };
    let fx = vec![
        AuthEffect::SendResend { attempt: 9 },
        AuthEffect::SendResend { attempt: 10 },
        AuthEffect::ClearSecrets,
        AuthEffect::Redraw,
    ];
    check_invariants(&pre, &event, &post, &fx, &[9, 10]);
}

#[test]
#[should_panic(expected = "matching resend acknowledgement must arm its cooldown timer")]
fn resend_acknowledgement_must_arm_the_cooldown() {
    // reason: pins the oracle rule directly — a matching acknowledgement that stores
    // the cooldown without arming the shell timer leaves resend disabled with no
    // expiry, so the check must fail even though the state transition is right.
    let pre = AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Sending { attempt: 9 },
        wrong: 0,
    };
    let event = AuthEvent::EngineResendSent { attempt: 9 };
    let post = AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Cooldown { timer: 9 },
        wrong: 0,
    };
    let fx = vec![AuthEffect::Redraw];
    check_invariants(&pre, &event, &post, &fx, &[9]);
}

#[test]
#[should_panic(expected = "deep link keeps the active poll queued")]
fn deep_link_arrival_must_queue_on_the_live_poll() {
    // reason: pins the oracle rule directly — a deep link that leaves the poll
    // unqueued would drop the handoff at the next pending answer, with no other
    // rule noticing the lost flag.
    let prior = SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::Both {
            passkey_url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=b"),
        },
    };
    let pre = AuthState::PasskeyWaiting {
        prior: prior.clone(),
        phase: PasskeyPhase::Checking {
            attempt: 5,
            deep_link_queued: false,
        },
    };
    let event = AuthEvent::PasskeyDeepLinkArrived;
    let post = AuthState::PasskeyWaiting {
        prior,
        phase: PasskeyPhase::Checking {
            attempt: 5,
            deep_link_queued: false,
        },
    };
    check_invariants(&pre, &event, &post, &[AuthEffect::Redraw], &[5]);
}

#[test]
fn recovered_session_never_flashes_login() {
    // reason: resume wins from every pre-`SignedIn` screen, so the login form is never
    // shown when the engine already holds a session.
    let mut state = AuthState::Booting;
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
    assert!(matches!(
        state,
        AuthState::SignedIn(SignedInSession { resumed: true, .. })
    ));
    assert!(!fx.contains(&AuthEffect::Focus(ente_feature_auth::Field::Email)));
}

#[test]
#[should_panic(expected = "secret command must precede ClearSecrets")]
fn oracle_rejects_password_cleared_before_send() {
    let pre = AuthState::Password {
        email: "user@example.com".into(),
    };
    let post = AuthState::Busy {
        attempt: 7,
        return_to: Box::new(FormSnapshot::Password {
            email: "user@example.com".into(),
        }),
    };
    check_invariants(
        &pre,
        &AuthEvent::SubmitPassword { non_empty: true },
        &post,
        &[
            AuthEffect::ClearSecrets,
            AuthEffect::SendPassword { attempt: 7 },
            AuthEffect::Redraw,
        ],
        &[7],
    );
}

#[test]
#[should_panic(expected = "logout progress requires engine completion")]
fn oracle_rejects_logout_exit_on_form_input() {
    check_invariants(
        &AuthState::SigningOutInProgress(SignOutStart::First(SignedInSession {
            user_id: 1,
            resumed: true,
            storage: None,
        })),
        &AuthEvent::EditEmail("user@example.com".into()),
        &AuthState::Email(ente_feature_auth::EmailField::empty()),
        &[AuthEffect::Redraw],
        &[],
    );
}

#[test]
#[should_panic(expected = "OpenBrowser for unknown url")]
fn oracle_rejects_old_browser_url_for_new_challenge() {
    let (pre, issued, _) = drive_to_checking_queued();
    let AuthState::PasskeyWaiting {
        phase: PasskeyPhase::Checking { attempt, .. },
        ..
    } = &pre
    else {
        panic!("not checking")
    };
    let options = SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::PasskeyOnly {
            url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=new"),
        },
    };
    check_invariants(
        &pre,
        &AuthEvent::EngineAuthChanged {
            attempt: Some(*attempt),
            state: EngineAuthState::SecondFactor(options.clone()),
        },
        &AuthState::PasskeyWaiting {
            prior: options,
            phase: PasskeyPhase::Waiting,
        },
        &[
            AuthEffect::ClearSecrets,
            AuthEffect::OpenBrowser {
                url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=b"),
            },
            AuthEffect::Redraw,
        ],
        &issued,
    );
}

#[test]
#[should_panic(expected = "ignored deep link preserves typed credentials")]
fn oracle_rejects_clearing_typed_password_for_ignored_link() {
    let pre = AuthState::Password {
        email: "user@example.com".into(),
    };
    check_invariants(
        &pre,
        &AuthEvent::PasskeyDeepLinkArrived,
        &pre,
        &[AuthEffect::ClearSecrets],
        &[],
    );
}

#[test]
#[should_panic(expected = "untagged resume must complete outstanding auth work")]
fn oracle_rejects_ignored_resume_while_busy() {
    let pre = AuthState::Busy {
        attempt: 14,
        return_to: Box::new(FormSnapshot::Password {
            email: "user@example.com".into(),
        }),
    };
    check_invariants(
        &pre,
        &AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn {
                user_id: 7,
                resumed: true,
            },
        },
        &pre,
        &[],
        &[10, 14],
    );
}

#[test]
fn delayed_answers_replay_an_actually_issued_attempt() {
    let pre = AuthState::Busy {
        attempt: 14,
        return_to: Box::new(FormSnapshot::Password {
            email: "user@example.com".into(),
        }),
    };
    let mut rng = Rng::new(23);
    assert!((0..100).any(|_| answer_for(&mut rng, &pre, &[10, 14]) == Some(10)));
}

#[test]
#[should_panic(expected = "BootFailed is terminal until Restart")]
fn oracle_rejects_late_resume_after_fatal_exit() {
    let pre = AuthState::BootFailed {
        error: ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::EngineFatal),
    };
    check_invariants(
        &pre,
        &AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn {
                user_id: 7,
                resumed: true,
            },
        },
        &AuthState::SignedIn(SignedInSession {
            user_id: 7,
            resumed: true,
            storage: None,
        }),
        &[AuthEffect::Redraw],
        &[],
    );
}

#[test]
#[should_panic(expected = "Restart must abandon the armed cooldown")]
fn oracle_rejects_ignored_restart_with_armed_cooldown() {
    let pre = AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Cooldown { timer: 7 },
        wrong: 0,
    };
    check_invariants(&pre, &AuthEvent::Restart, &pre, &[], &[7]);
}

#[test]
#[should_panic(expected = "wrong command kind")]
fn oracle_requires_queued_handoff_after_network_error() {
    let (pre, issued, _) = drive_to_checking_queued();
    let AuthState::PasskeyWaiting {
        prior,
        phase: PasskeyPhase::Checking { attempt, .. },
    } = &pre
    else {
        panic!("not checking")
    };
    let error = ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::NetworkUnavailable);
    let post = AuthState::Failed {
        error: error.clone(),
        return_to: Box::new(FormSnapshot::PasskeyWaiting {
            prior: prior.clone(),
            phase: PasskeyPhase::Waiting,
        }),
    };
    check_invariants(
        &pre,
        &AuthEvent::EngineError {
            attempt: Some(*attempt),
            error,
        },
        &post,
        &[AuthEffect::ClearSecrets, AuthEffect::Redraw],
        &issued,
    );
}

#[test]
fn error_generator_reaches_every_classified_kind() {
    use ente_feature_auth::AuthErrorKind::*;
    let mut rng = Rng::new(19);
    let sampled: Vec<_> = (0..4096).map(|_| error_kind(&mut rng)).collect();
    for kind in [
        IncorrectPassword,
        IncorrectEmailCode,
        EmailCodeExpired,
        EmailRateLimited,
        IncorrectTotp,
        TotpRateLimited,
        SessionExpired,
        TwoFactorRecoveryNotConfigured,
        IncorrectRecoveryKey,
        NotRegistered,
        SignupIncomplete,
        KeyDerivationFailed,
        NetworkUnavailable,
        Transient,
        Unsupported,
        SaveFailed,
        EngineFatal,
    ] {
        assert!(sampled.contains(&kind), "generator never reached {kind:?}");
    }
}

#[test]
fn delayed_poll_reply_is_generated_after_the_poll_has_ended() {
    // Fixture: poll 10 has already answered pending and released its command slot.
    // Use a fixed historical ID outside the fabricated 1..=5 range of the old generator.
    let attempt = 10;
    let issued = vec![attempt];
    let mut state = AuthState::PasskeyWaiting {
        prior: SecondFactorOptions {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            factors: SecondFactorMethods::PasskeyOnly {
                url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=done"),
            },
        },
        phase: PasskeyPhase::Stalled,
    };
    let mut rng = Rng::new(23);
    let sampled: Vec<_> = (0..200).map(|_| answer_for(&mut rng, &state, &issued)).collect();
    assert!(sampled.contains(&Some(attempt)));
    assert!(sampled.contains(&None));
    assert!(sampled.iter().any(|id| id.is_some_and(|id| !issued.contains(&id))));
    let pre = state.clone();
    let event = AuthEvent::EnginePasskeyPending { attempt };
    let fx = step(&mut state, event.clone());
    check_invariants(&pre, &event, &state, &fx, &issued);
    assert_eq!(state, pre);
    assert!(fx.is_empty());
}

#[test]
#[should_panic(expected = "logout send must preserve its start")]
fn oracle_rejects_first_provenance_after_failure() {
    let session = SignedInSession {
        user_id: 7,
        resumed: true,
        storage: None,
    };
    check_invariants(
        &AuthState::SignOutFailed,
        &AuthEvent::Retry,
        &AuthState::SigningOutInProgress(SignOutStart::First(session)),
        &[AuthEffect::SendLogout, AuthEffect::Redraw],
        &[],
    );
}

#[test]
#[should_panic(expected = "logout completion must resolve progress")]
fn oracle_rejects_ignored_logout_completion() {
    check_invariants(
        &AuthState::SigningOutInProgress(SignOutStart::First(SignedInSession {
            user_id: 1,
            resumed: true,
            storage: None,
        })),
        &AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedOut,
        },
        &AuthState::SigningOutInProgress(SignOutStart::First(SignedInSession {
            user_id: 1,
            resumed: true,
            storage: None,
        })),
        &[],
        &[],
    );
}

#[test]
#[should_panic(expected = "logout completion must resolve progress")]
fn oracle_rejects_logout_completion_to_password() {
    check_invariants(
        &AuthState::SigningOutInProgress(SignOutStart::First(SignedInSession {
            user_id: 1,
            resumed: true,
            storage: None,
        })),
        &AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedOut,
        },
        &AuthState::Password {
            email: "user@example.com".into(),
        },
        &[AuthEffect::Redraw],
        &[],
    );
}

#[test]
#[should_panic(expected = "logout failure must enable retry")]
fn oracle_rejects_ignored_logout_failure() {
    check_invariants(
        &AuthState::SigningOutInProgress(SignOutStart::First(SignedInSession {
            user_id: 1,
            resumed: true,
            storage: None,
        })),
        &AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignOutFailed,
        },
        &AuthState::SigningOutInProgress(SignOutStart::First(SignedInSession {
            user_id: 1,
            resumed: true,
            storage: None,
        })),
        &[],
        &[],
    );
}

#[test]
#[should_panic(expected = "new live attempt needs exactly one send")]
fn oracle_rejects_resend_wait_created_by_edit_email() {
    let pre = AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Ready,
        wrong: 0,
    };
    let post = AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Sending { attempt: 9 },
        wrong: 0,
    };
    check_invariants(
        &pre,
        &AuthEvent::EditEmail("other@example.com".into()),
        &post,
        &[AuthEffect::Redraw],
        &[9],
    );
}

fn failure_after_cooldown_expires_during_verification() -> (AuthState, Vec<Attempt>) {
    let (mut state, issued, timer) = drive_to_busy_email_cooldown();
    let AuthState::Busy { attempt, .. } = state else {
        panic!("not busy")
    };
    let pre = state.clone();
    let Some(timer) = timer else {
        panic!("resend did not arm a cooldown")
    };
    let event = AuthEvent::ResendTick { timer };
    let fx = step(&mut state, event.clone());
    check_invariants(&pre, &event, &state, &fx, &issued);
    let pre = state.clone();
    let event = AuthEvent::EngineError {
        attempt: Some(attempt),
        error: ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::IncorrectEmailCode),
    };
    let fx = step(&mut state, event.clone());
    check_invariants(&pre, &event, &state, &fx, &issued);
    (state, issued)
}

#[test]
fn retry_restores_code_form_after_cooldown_expiry_during_busy_then_failure() {
    let (mut state, issued) = failure_after_cooldown_expires_during_verification();
    let pre = state.clone();
    let fx = step(&mut state, AuthEvent::Retry);
    check_invariants(&pre, &AuthEvent::Retry, &state, &fx, &issued);
    assert_eq!(
        state,
        AuthState::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: ResendPhase::Ready,
            wrong: 1
        }
    );
}

#[test]
#[should_panic(expected = "restored form must equal saved snapshot")]
fn oracle_rejects_lost_form_after_expired_cooldown_and_failure() {
    let (pre, issued) = failure_after_cooldown_expires_during_verification();
    check_invariants(
        &pre,
        &AuthEvent::Retry,
        &AuthState::Email(ente_feature_auth::EmailField::empty()),
        &[AuthEffect::Redraw],
        &issued,
    );
}

#[test]
fn matching_new_passkey_challenge_reenters_waiting_and_opens_the_browser() {
    let (mut state, issued, _) = drive_to_checking_queued();
    let AuthState::PasskeyWaiting {
        phase: PasskeyPhase::Checking { attempt, .. },
        ..
    } = state
    else {
        panic!("not checking")
    };
    let options = SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::PasskeyOnly {
            url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=fresh"),
        },
    };
    let event = AuthEvent::EngineAuthChanged {
        attempt: Some(attempt),
        state: EngineAuthState::SecondFactor(options.clone()),
    };
    let pre = state.clone();
    let fx = step(&mut state, event.clone());
    check_invariants(&pre, &event, &state, &fx, &issued);
    assert_eq!(
        state,
        AuthState::PasskeyWaiting {
            prior: options.clone(),
            phase: PasskeyPhase::Waiting,
        }
    );
    // Retirement precedes the fresh browser handoff (step.rs): the old poll is
    // fenced before the new challenge opens.
    assert_eq!(fx.first(), Some(&AuthEffect::RetirePasskeyPoll { attempt }), "{fx:?}");
    assert!(
        fx.iter().any(|effect| matches!(effect, AuthEffect::OpenBrowser { .. })),
        "the fresh challenge opens its browser: {fx:?}"
    );
    assert!(
        options.factors.passkey_target().is_some(),
        "fixture still had a passkey target"
    );
}

#[test]
#[should_panic(expected = "fresh challenge must release the old poll")]
fn oracle_rejects_new_browser_challenge_while_old_poll_remains_live() {
    let (pre, issued, _) = drive_to_checking_queued();
    let AuthState::PasskeyWaiting {
        phase: PasskeyPhase::Checking { attempt, .. },
        ..
    } = &pre
    else {
        panic!("not checking")
    };
    let options = SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::PasskeyOnly {
            url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=fresh"),
        },
    };
    check_invariants(
        &pre,
        &AuthEvent::EngineAuthChanged {
            attempt: Some(*attempt),
            state: EngineAuthState::SecondFactor(options),
        },
        &pre,
        &[
            AuthEffect::ClearSecrets,
            AuthEffect::OpenBrowser {
                url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=fresh"),
            },
            AuthEffect::Redraw,
        ],
        &issued,
    );
}
