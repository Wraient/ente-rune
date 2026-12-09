//! Passkey second-factor e2e over the loopback mock (98b); no real account.

use super::*;

use crate::mock_accounts_tests;

/// Email -> OTT -> passkey waiting screen over the loopback mock.
fn reach_passkey_waiting(rt: &mut Runtime<State>, wake: &std::sync::mpsc::Receiver<()>) {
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
    wait_for_signal(rt, wake, "passkey waiting screen", |s| {
        matches!(
            s.auth.auth(),
            AuthState::PasskeyWaiting {
                phase: ente_feature_auth::PasskeyPhase::Waiting,
                ..
            }
        )
    });
    assert!(rt.find("auth-passkey-screen").is_some());
}

/// OTT holds no KEK, so a verified passkey lands on Password before `SignedIn`.
fn finish_passkey_with_password(rt: &mut Runtime<State>, wake: &std::sync::mpsc::Receiver<()>) {
    wait_for_signal(rt, wake, "password after passkey", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    rt.state.auth.set_password(PASSWORD);
    click(rt, "auth-primary");
    wait_for_signal(rt, wake, "signed in after passkey", |s| {
        matches!(s.auth.auth(), AuthState::SignedIn(_))
    });
    assert_eq!(rt.state.root(), Root::Main);
}

#[test]
fn passkey_manual_check_stalls_then_signs_in() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let verified = std::sync::Arc::new(std::sync::Mutex::new(false));
    let mut api = mock_accounts_tests::MockAccounts::start_second_factor(
        PASSWORD,
        mock_accounts_tests::SecondFactorMode::PasskeyOnly {
            verified: verified.clone(),
        },
    )
    .unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    reach_passkey_waiting(&mut rt, &wake);

    // The `ente` scheme claim started at startup. Bare `Runtime::frame`s never
    // drain the `AppHandle` update queue (the window and headless run loops do,
    // `tooling/headless/app.rs` in pinned Rune), so the claim cannot complete
    // or be recorded here; completion is covered by the screen caption tests
    // and the headless scenes, which run the draining loop.
    assert!(
        matches!(rt.state.scheme_claim, crate::SchemeClaim::Pending(_)),
        "scheme claim started at startup"
    );

    // No status request before the first manual check.
    let urls = rt.take_url_requests();
    assert_eq!(urls.len(), 1, "one browser handoff on arrival: {urls:?}");
    assert!(urls[0].contains("passkeySessionID=fixture-passkey-session"), "{urls:?}");
    assert!(
        api.requests
            .lock()
            .unwrap()
            .iter()
            .all(|r| !r.starts_with("GET /users/two-factor/passkeys/get-token")),
        "no poll before the manual check"
    );

    // Still pending: the check stalls instead of signing in.
    click(&mut rt, "auth-passkey-check");
    wait_for_signal(&mut rt, &wake, "stalled after pending check", |s| {
        matches!(
            s.auth.auth(),
            AuthState::PasskeyWaiting {
                phase: ente_feature_auth::PasskeyPhase::Stalled,
                ..
            }
        )
    });
    assert!(rt.find("auth-passkey-status").is_some());

    // Verified in the browser: the next manual check completes login.
    *verified.lock().unwrap() = true;
    click(&mut rt, "auth-passkey-check");
    finish_passkey_with_password(&mut rt, &wake);

    let requests = api.requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.starts_with("GET /users/two-factor/passkeys/get-token?"))
            .count(),
        2,
        "one get-token per manual check: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .all(|r| !r.starts_with("POST /users/two-factor/verify ")),
        "passkey login never submits a TOTP code: {requests:?}"
    );
    drop(requests);
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn passkey_deep_link_repolls_and_only_a_verified_session_signs_in() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let verified = std::sync::Arc::new(std::sync::Mutex::new(false));
    let mut api = mock_accounts_tests::MockAccounts::start_second_factor(
        PASSWORD,
        mock_accounts_tests::SecondFactorMode::PasskeyOnly {
            verified: verified.clone(),
        },
    )
    .unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    reach_passkey_waiting(&mut rt, &wake);
    let _ = rt.take_url_requests();

    // A finish link before verification re-polls and lands back on waiting.
    rt.update(|s, tx| {
        crate::wiring::passkey_deep_link(
            s,
            "ente://app/passkeys/finish?passkeySessionID=fixture-passkey-session",
            tx,
        );
    });
    wait_for_signal(&mut rt, &wake, "waiting after unverified deep link", |s| {
        matches!(
            s.auth.auth(),
            AuthState::PasskeyWaiting {
                phase: ente_feature_auth::PasskeyPhase::Waiting,
                ..
            }
        )
    });
    assert!(!rt.state.auth.has_deep_link(), "the payload was consumed by its send");

    // After verification, the same link completes sign-in without another click.
    *verified.lock().unwrap() = true;
    rt.update(|s, tx| {
        crate::wiring::passkey_deep_link(
            s,
            "ente://app/passkeys/finish?passkeySessionID=fixture-passkey-session",
            tx,
        );
    });
    finish_passkey_with_password(&mut rt, &wake);

    let requests = api.requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.starts_with("GET /users/two-factor/passkeys/get-token?"))
            .count(),
        2,
        "one get-token per deep link: {requests:?}"
    );
    drop(requests);
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn both_factors_account_chooses_passkey_on_the_two_factor_screen() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let verified = std::sync::Arc::new(std::sync::Mutex::new(false));
    let mut api = mock_accounts_tests::MockAccounts::start_second_factor(
        PASSWORD,
        mock_accounts_tests::SecondFactorMode::Both {
            verified: verified.clone(),
        },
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
    wait_for_signal(&mut rt, &wake, "two-factor screen", |s| {
        matches!(s.auth.auth(), AuthState::SecondFactor(_))
    });
    assert!(rt.find("auth-two-factor-screen").is_some());
    assert!(rt.find("auth-code-0").is_some(), "the TOTP form is offered");
    assert!(rt.find("auth-passkey-login").is_some(), "the passkey choice is offered");
    assert!(rt.take_url_requests().is_empty(), "no browser before the user chooses");

    click(&mut rt, "auth-passkey-login");
    wait_for_signal(&mut rt, &wake, "passkey waiting after choice", |s| {
        matches!(s.auth.auth(), AuthState::PasskeyWaiting { .. })
    });
    let urls = rt.take_url_requests();
    assert_eq!(urls.len(), 1, "choosing passkey opens the browser once: {urls:?}");

    *verified.lock().unwrap() = true;
    click(&mut rt, "auth-passkey-check");
    finish_passkey_with_password(&mut rt, &wake);
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}
