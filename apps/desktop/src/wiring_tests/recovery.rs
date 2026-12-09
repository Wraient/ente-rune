//! Second-factor recovery end to end over the loopback accounts mock (issue #99).
//! Every fixture is a local mock; no real 2FA account or service is used.

use super::*;

use crate::mock_accounts_tests::{MockAccounts, SecondFactorMode};
use crate::wiring_tests::totp::{TOTP, reach_totp};
use ente_feature_auth::{FlowPurpose, RecoveryKind, TwoFactorKind};

fn open_totp_recovery(rt: &mut Runtime<State>, wake: &std::sync::mpsc::Receiver<()>) {
    reach_totp(rt, wake);
    click(rt, "auth-lost-device");
    wait_for_signal(rt, wake, "second-factor recovery form", |s| {
        matches!(
            s.auth.auth(),
            AuthState::Recovery {
                kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
                ..
            }
        )
    });
    assert!(rt.find("auth-recover-screen").is_some());
}

#[test]
fn totp_recovery_key_removes_the_factor_and_reaches_the_gallery() {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api =
        MockAccounts::start_second_factor(PASSWORD, SecondFactorMode::Totp { code: TOTP, gate: None }).unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    open_totp_recovery(&mut rt, &wake);

    // The engine fetched the envelope for the active TOTP challenge session.
    let requests = api.requests.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .any(|request| request.starts_with("GET /users/two-factor/recover?")
                && request.contains("sessionID=fixture-2fa-session")
                && request.contains("twoFactorType=totp")),
        "{requests:?}"
    );

    // A wrong key is the field error; the typed key stays for correction
    // (`RecoveryForm.tsx:80-93`) and the flow still holds the envelope.
    rt.state.auth.set_recovery_key("abandon abandon");
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "wrong recovery key", |s| {
        matches!(
            s.auth.auth(),
            AuthState::Failed { error, .. } if error.kind() == AuthErrorKind::IncorrectRecoveryKey
        )
    });
    assert!(rt.find("auth-recover-screen").is_some());
    assert_eq!(rt.state.auth.recovery_edit().text, "abandon abandon");
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().any(|t| t == "Incorrect recovery key"), "{shown:?}");

    // The correct key removes the factor. The email-OTT path holds no KEK, so
    // the official flow continues at `/credentials` (the password step).
    let key = api.recovery_key_hex.clone();
    rt.state.auth.set_recovery_key(&key);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "password after 2FA recovery", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        shown.iter().all(|t| !t.contains(&key)),
        "the recovery key must leave the view: {shown:?}"
    );

    rt.state.auth.set_password(PASSWORD);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "signed in after 2FA recovery", |s| {
        matches!(s.auth.auth(), AuthState::SignedIn(_))
    });
    assert_eq!(rt.state.root(), Root::Main);

    let requests = api.requests.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .any(|request| request.starts_with("POST /users/two-factor/remove ")),
        "{requests:?}"
    );
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn account_recovery_through_second_factor_removal_asks_for_the_account_key() {
    // Official `recover.tsx:34-58`: with no held response the SRP path verifies the
    // email (and its 2FA) first. Removing the factor returns the password step
    // (no KEK), which must stay in account recovery and ask for the account key
    // instead of failing transiently.
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api =
        MockAccounts::start_second_factor_password(PASSWORD, SecondFactorMode::Totp { code: TOTP, gate: None })
            .unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    wait_for_signal(&mut rt, &wake, "email screen", |s| {
        matches!(s.auth.auth(), AuthState::Email(_))
    });
    rt.state.auth.email_edit_mut().replace_text(EMAIL);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "SRP password screen", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    click(&mut rt, "auth-recover");
    wait_for_signal(&mut rt, &wake, "account-recovery code screen", |s| {
        matches!(
            s.auth.auth(),
            AuthState::EmailCode {
                purpose: FlowPurpose::AccountRecovery,
                ..
            }
        )
    });
    rt.state.auth.set_code(CODE);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "account-recovery two-factor screen", |s| {
        matches!(
            s.auth.auth(),
            AuthState::SecondFactor(opts) if opts.purpose == FlowPurpose::AccountRecovery
        )
    });
    click(&mut rt, "auth-lost-device");
    wait_for_signal(&mut rt, &wake, "two-factor recovery form", |s| {
        matches!(
            s.auth.auth(),
            AuthState::Recovery {
                kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
                ..
            }
        )
    });
    let key = api.recovery_key_hex.clone();
    rt.state.auth.set_recovery_key(&key);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "account key form after 2FA removal", |s| {
        matches!(
            s.auth.auth(),
            AuthState::Recovery {
                kind: RecoveryKind::Account,
                ..
            }
        )
    });
    // The account key is the same fixture recovery key; one more press unlocks the
    // held response and enters the official post-recovery password reset.
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "reset form after account recovery", |s| {
        matches!(s.auth.auth(), AuthState::ChangePassword { .. })
    });
    rt.state.auth.set_new_password(PASSWORD);
    rt.state.auth.set_confirm_password(PASSWORD);
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "signed in after the reset", |s| {
        matches!(s.auth.auth(), AuthState::SignedIn(_))
    });
    assert_eq!(rt.state.root(), Root::Main);
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn totp_challenge_can_complete_after_going_back_from_recovery() {
    // `Go back` (`recover.tsx:81`) restores `/two-factor/verify`; the engine must
    // still accept the original TOTP there. The runner's mirror used to refuse
    // `SubmitTotp` from the recovery-ready state as unexpected input.
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api =
        MockAccounts::start_second_factor(PASSWORD, SecondFactorMode::Totp { code: TOTP, gate: None }).unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    open_totp_recovery(&mut rt, &wake);
    click(&mut rt, "auth-recovery-back");
    wait_for_signal(&mut rt, &wake, "restored TOTP screen", |s| {
        matches!(s.auth.auth(), AuthState::SecondFactor(_))
    });
    rt.state.auth.set_code(TOTP);
    // Direct view edits bypass Rune's state tracking; rebuild so the Verify
    // button's six-digit enablement reflects the code.
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "password after Go back", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    rt.state.auth.set_password(PASSWORD);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "signed in after Go back", |s| {
        matches!(s.auth.auth(), AuthState::SignedIn(_))
    });
    let requests = api.requests.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .any(|request| request.starts_with("POST /users/two-factor/verify ")),
        "{requests:?}"
    );
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}
