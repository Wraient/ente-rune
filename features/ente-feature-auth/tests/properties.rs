#![forbid(unsafe_code)]

//! Model-based property test over §3 (§6, review-checklist 17-20).
//!
//! A deterministic xorshift walk drives `step` through hundreds of seeded runs. The
//! oracle re-implements each invariant from the public types only: it never calls the
//! machine's helpers, uses literals for expectations, performs zero I/O/sleeps, and
//! generates every event variant (incl. stale attempts and both 6-digit branches).

mod property;
use property::*;

use ente_feature_auth::{
    Attempt, AuthEffect, AuthEvent, AuthState, EngineAuthState, FlowPurpose, FormSnapshot, IdleResend, PasskeyPhase,
    ResendPhase, SecondFactorMethods, SecondFactorOptions, SignedInSession, step,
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
                passkey_url: "https://accounts.ente.io/passkeys/verify?s=b".into(),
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
            passkey_url: "https://accounts.ente.io/passkeys/verify?s=b".into(),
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
        &AuthState::SigningOutInProgress,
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
            url: "https://accounts.ente.io/passkeys/verify?s=new".into(),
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
                url: "https://accounts.ente.io/passkeys/verify?s=b".into(),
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
