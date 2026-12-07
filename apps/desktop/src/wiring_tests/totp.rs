//! TOTP second-factor end-to-end wiring over the loopback accounts mock (slice 98a).
//! Every fixture here is a local mock; no real 2FA account or service is used.

use super::*;

use crate::mock_accounts_tests;
use ente_sync::{AuthOutcome, AuthTicket};

const TOTP: &str = "654321";

/// Email → OTT → the TOTP screen over the loopback mock (no real service).
/// Returns the OTT attempt this flow issued, so stale-answer fixtures can replay an
/// identity the flow really owned instead of guessing `attempt - 1` under a
/// process-global counter shared with parallel tests.
fn reach_totp(rt: &mut Runtime<State>, wake: &std::sync::mpsc::Receiver<()>) -> u64 {
    wait_for_signal(rt, wake, "email screen", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    rt.state.auth.email_edit_mut().replace_text(EMAIL);
    click(rt, "auth-primary");
    wait_for_signal(rt, wake, "code screen", |s| {
        matches!(s.auth.auth(), AuthState::EmailCode { .. })
    });
    rt.state.auth.set_code(CODE);
    click(rt, "auth-primary");
    let ott_attempt = match rt.state.auth.auth() {
        AuthState::Busy { attempt, .. } => *attempt,
        other => panic!("expected Busy after the OTT submit, got {other:?}"),
    };
    wait_for_signal(rt, wake, "two-factor screen", |s| {
        matches!(s.auth.auth(), AuthState::SecondFactor(_))
    });
    assert!(rt.find("auth-two-factor-screen").is_some());
    for index in 0..6 {
        assert!(rt.find(&format!("auth-code-{index}")).is_some());
    }
    ott_attempt
}

/// Set the TOTP code in the view and rebuild the screen so the Verify button's
/// six-digit enablement reflects it (direct view edits bypass Rune's state-changed
/// tracking, so the runtime needs an explicit invalidate).
fn set_totp(rt: &mut Runtime<State>, code: &str) {
    rt.state.auth.set_code(code);
    rt.invalidate();
    rt.frame(1.0 / 60.0);
}

/// Type the TOTP code and press Verify through the real enabled-button path.
fn submit_totp(rt: &mut Runtime<State>, code: &str) {
    set_totp(rt, code);
    click(rt, "auth-primary");
}

/// TOTP → password (the OTT path holds no KEK) → the normal SignedIn save.
fn finish_totp_and_password(rt: &mut Runtime<State>, wake: &std::sync::mpsc::Receiver<()>) {
    submit_totp(rt, TOTP);
    wait_for_signal(rt, wake, "password after TOTP", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    assert!(
        rt.state.auth.code().is_empty(),
        "leaving the TOTP stage retires the code kept only for correction"
    );
    rt.state.auth.set_password(PASSWORD);
    click(rt, "auth-primary");
    wait_for_signal(rt, wake, "signed in after TOTP", |s| {
        matches!(s.auth.auth(), AuthState::SignedIn(_))
    });
    assert_eq!(rt.state.root(), Root::Main);
}

#[test]
fn two_factor_totp_correct_code_reaches_the_password_then_the_gallery() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start_second_factor(
        PASSWORD,
        mock_accounts_tests::SecondFactorMode::Totp { code: TOTP, gate: None },
    )
    .unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    reach_totp(&mut rt, &wake);
    finish_totp_and_password(&mut rt, &wake);

    wait_for_signal(&mut rt, &wake, "gallery after 2FA sign-in", |s| {
        matches!(s.gallery.screen(), ente_feature_gallery::Screen::Failed { .. })
    });
    let requests = api.requests.lock().unwrap();
    assert!(
        requests.iter().any(|r| r.starts_with("POST /users/two-factor/verify ")),
        "{requests:?}"
    );
    drop(requests);
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn two_factor_totp_wrong_code_keeps_the_code_and_correction_signs_in() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start_second_factor(
        PASSWORD,
        mock_accounts_tests::SecondFactorMode::Totp { code: TOTP, gate: None },
    )
    .unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    reach_totp(&mut rt, &wake);

    set_totp(&mut rt, "000000");
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "wrong TOTP", |s| {
        matches!(s.auth.auth(), AuthState::Failed { .. })
    });
    match rt.state.auth.auth() {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::IncorrectTotp);
            assert!(matches!(
                return_to.as_ref(),
                ente_feature_auth::FormSnapshot::SecondFactor(_)
            ));
        }
        other => panic!("expected the wrong-code failure, got {other:?}"),
    }
    assert_eq!(
        rt.state.auth.code().expose(),
        "000000",
        "#65: the wrong code stays for correction"
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts.iter().any(|t| t == "Incorrect code"),
        "official wrong-code copy: {texts:?}"
    );

    // Correct the last three digits and resubmit: one Verify press chains Retry.
    set_totp(&mut rt, TOTP);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "password after corrected TOTP", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    rt.state.auth.set_password(PASSWORD);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "signed in after correction", |s| {
        matches!(s.auth.auth(), AuthState::SignedIn(_))
    });
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn two_factor_totp_rate_limited_is_retryable_like_electron() {
    // A 429 keeps the vendored `LoginFlow` in `State::SecondFactor`: Electron shows
    // `generic_error` and leaves the form submittable (`TwoFactorForm.tsx:37-45`,
    // `verify.tsx:55-61`). The retry must succeed without restarting the session.
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let used = std::sync::Arc::new(std::sync::Mutex::new(false));
    let mut api = mock_accounts_tests::MockAccounts::start_second_factor(
        PASSWORD,
        mock_accounts_tests::SecondFactorMode::TotpRateLimitedOnce {
            code: TOTP,
            used: used.clone(),
        },
    )
    .unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    reach_totp(&mut rt, &wake);

    set_totp(&mut rt, TOTP);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "rate-limited TOTP", |s| {
        matches!(s.auth.auth(), AuthState::Failed { .. })
    });
    match rt.state.auth.auth() {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::TotpRateLimited);
            assert!(
                error.retryable(),
                "a 429 keeps the 2FA session: the form must stay retryable"
            );
            assert!(matches!(
                return_to.as_ref(),
                ente_feature_auth::FormSnapshot::SecondFactor(_)
            ));
        }
        other => panic!("expected the rate-limited failure, got {other:?}"),
    }
    assert_eq!(
        rt.state.auth.code().expose(),
        TOTP,
        "#65: the rate-limited code stays for the retry"
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts.iter().any(|t| t == "Something went wrong"),
        "official 429 copy (`generic_error`): {texts:?}"
    );

    // One Verify press chains Retry + SubmitCode and succeeds on the surviving session.
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "password after 429 retry", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    assert!(*used.lock().unwrap(), "the mock sent its one 429");
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn two_factor_totp_expired_session_is_restart_only() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start_second_factor(
        PASSWORD,
        mock_accounts_tests::SecondFactorMode::Expired,
    )
    .unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    reach_totp(&mut rt, &wake);

    set_totp(&mut rt, TOTP);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "expired 2FA session", |s| {
        matches!(s.auth.auth(), AuthState::Failed { .. })
    });
    match rt.state.auth.auth() {
        AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), AuthErrorKind::SessionExpired);
            assert!(!error.retryable(), "the official flow logs out: no retry");
            assert!(matches!(
                return_to.as_ref(),
                ente_feature_auth::FormSnapshot::Email(field) if field.text.is_empty()
            ));
        }
        other => panic!("expected the expired-session failure, got {other:?}"),
    }
    assert!(
        rt.state.auth.code().is_empty(),
        "an expired session retires the TOTP code"
    );
    // The only action is Start over; it returns to a clean email entry.
    click(&mut rt, "auth-primary");
    frame_until(&mut rt, "email after expired 2FA", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    assert!(rt.find("auth-email-screen").is_some());
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn two_factor_totp_double_submit_sends_one_request() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let gate = std::sync::Arc::new(mock_accounts_tests::TotpGate::default());
    let mut api = mock_accounts_tests::MockAccounts::start_second_factor(
        PASSWORD,
        mock_accounts_tests::SecondFactorMode::Totp {
            code: TOTP,
            gate: Some(gate.clone()),
        },
    )
    .unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    reach_totp(&mut rt, &wake);

    set_totp(&mut rt, TOTP);
    // A second press lands on the loading button; the view emits no second submit.
    click(&mut rt, "auth-primary");
    click(&mut rt, "auth-primary");
    gate.open();
    wait_for_signal(&mut rt, &wake, "password after one TOTP submit", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    let requests = api.requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.starts_with("POST /users/two-factor/verify "))
            .count(),
        1,
        "double submit must send one TOTP request: {requests:?}"
    );
    drop(requests);
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn two_factor_totp_stale_answer_changes_nothing() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let gate = std::sync::Arc::new(mock_accounts_tests::TotpGate::default());
    let mut api = mock_accounts_tests::MockAccounts::start_second_factor(
        PASSWORD,
        mock_accounts_tests::SecondFactorMode::Totp {
            code: TOTP,
            gate: Some(gate.clone()),
        },
    )
    .unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    let stale_attempt = reach_totp(&mut rt, &wake);

    set_totp(&mut rt, TOTP);
    click(&mut rt, "auth-primary");
    let attempt = match rt.state.auth.auth() {
        AuthState::Busy { attempt, .. } => *attempt,
        other => panic!("expected Busy after submit, got {other:?}"),
    };
    assert!(
        attempt > stale_attempt,
        "the TOTP attempt follows the OTT attempt this flow issued"
    );
    let generation = rt.state.engine().expect("engine").worker_generation();
    rt.state.test_event = Some(EngineEvent::AuthResult {
        ticket: AuthTicket {
            generation,
            attempt: stale_attempt,
        },
        outcome: AuthOutcome::Failed {
            kind: ente_sync::AuthFailureKind::IncorrectTotp,
        },
    });
    rt.frame(1.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), AuthState::Busy { attempt: live, .. } if *live == attempt),
        "a stale answer must not leave the live attempt: {:?}",
        rt.state.auth.auth()
    );
    gate.open();
    // The real answer still lands.
    wait_for_signal(&mut rt, &wake, "password after stale answer", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn passkey_only_challenge_keeps_the_not_available_copy() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start_second_factor(
        PASSWORD,
        mock_accounts_tests::SecondFactorMode::PasskeyOnly,
    )
    .unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    wait_for_signal(&mut rt, &wake, "email screen", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    rt.state.auth.email_edit_mut().replace_text(EMAIL);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "code screen", |s| {
        matches!(s.auth.auth(), AuthState::EmailCode { .. })
    });
    rt.state.auth.set_code(CODE);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "passkey-only not available", |s| {
        matches!(s.auth.auth(), AuthState::Failed { .. })
    });
    match rt.state.auth.auth() {
        AuthState::Failed { error, .. } => {
            assert_eq!(error.kind(), AuthErrorKind::TwoFactorUnsupported);
            assert!(!error.retryable());
        }
        other => panic!("expected the passkey-unsupported copy, got {other:?}"),
    }
    assert!(
        rt.find("auth-two-factor-screen").is_none(),
        "no TOTP form for passkey-only"
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts
            .iter()
            .any(|t| t == "Two-factor sign-in isn't available in this version yet."),
        "{texts:?}"
    );
    assert!(
        !api.requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.starts_with("POST /users/two-factor/verify ")),
        "a passkey-only challenge never submits a TOTP code"
    );
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}
