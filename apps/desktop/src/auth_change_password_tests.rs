//! Post-recovery password reset journey over the loopback accounts mock (issue #99).
//! The mock verifies the SRP proofs and captures the key-attribute update; no service or
//! real credential is used.

#![forbid(unsafe_code)]

use crate::Root;
use crate::Root;
use crate::mock_accounts_tests::MockAccounts;
use crate::wiring_tests::{CODE, EMAIL, PASSWORD, click, config, once_mock_keyring, signal_runtime, wait_for_signal};
use ente_core::b64;
use ente_core::crypto::{Nonce, Salt, argon, secretbox};
use ente_feature_auth::AuthState;
use ente_feature_auth::RecoveryKind;

#[test]
pub(crate) fn account_recovery_lands_on_the_reset_form_and_updates_srp_for_the_new_password() {
    // Official `web/packages/accounts/pages/recover.tsx:71` → `/change-password?op=reset`
    // (`change-password.tsx:31,77-88`). The vendored `lifecycle::change_password` derives
    // the new KEK, enrols a fresh SRP verifier and updates the key attributes; the mock
    // verifies the SRP proofs and captures the update. Mock only, never the service.
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = MockAccounts::start(PASSWORD).unwrap();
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
    wait_for_signal(&mut rt, &wake, "password screen", |s| {
        matches!(s.auth.auth(), AuthState::Password { .. })
    });
    // The held verified response opens the recovery form with no extra round-trip.
    click(&mut rt, "auth-recover");
    wait_for_signal(&mut rt, &wake, "account recovery form", |s| {
        matches!(
            s.auth.auth(),
            AuthState::Recovery {
                kind: RecoveryKind::Account,
                ..
            }
        )
    });
    let key = api.recovery_key_hex.clone();
    rt.state.auth.set_recovery_key(&key);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "reset form after recovery", |s| {
        matches!(s.auth.auth(), AuthState::ChangePassword { .. })
    });
    assert_eq!(rt.state.root(), Root::Auth);
    assert!(
        rt.find("auth-change-password-screen").is_some(),
        "the reset form must render before the gallery"
    );
    // The recovery key left the view, and the session's storage report followed.
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().all(|t| !t.contains(&key)), "{shown:?}");

    // A confirm mismatch is the field error and sends no command.
    let new_password = "correct horse battery staple";
    rt.state.auth.set_new_password(new_password);
    rt.state.auth.set_confirm_password("correct horse battery stapl");
    // Direct view edits bypass Rune's state tracking; rebuild so the primary reflects
    // the strong password while the confirm is still mismatched.
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    click(&mut rt, "auth-primary");
    assert!(
        matches!(rt.state.auth.auth(), AuthState::ChangePassword { .. }),
        "{:?}",
        rt.state.auth.auth()
    );
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().any(|t| t == "Passwords don't match"), "{shown:?}");
    let updates = api.srp_updates.lock().unwrap().len();
    assert_eq!(updates, 0, "a mismatch must send no server update");

    rt.state.auth.set_confirm_password(new_password);
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    click(&mut rt, "auth-primary");
    wait_for_signal(&mut rt, &wake, "signed in after reset", |s| {
        matches!(s.auth.auth(), AuthState::SignedIn(_))
    });
    assert_eq!(rt.state.root(), Root::Main);
    assert!(rt.find("auth-card").is_none());
    // The new password never lingers in the view or the accessibility tree.
    assert!(
        rt.state
            .auth
            .reset_password_edit(ente_feature_auth::PasswordSlot::New)
            .text
            .is_empty()
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(!texts.iter().any(|t| t.contains(new_password)), "{texts:?}");

    let requests = api.requests.lock().unwrap().clone();
    assert!(
        requests.iter().any(|r| r.starts_with("POST /users/srp/setup ")),
        "{requests:?}"
    );
    assert!(
        requests.iter().any(|r| r.starts_with("POST /users/srp/update ")),
        "{requests:?}"
    );
    let updates = api.srp_updates.lock().unwrap().clone();
    assert_eq!(updates.len(), 1, "{updates:?}");
    let update = &updates[0];
    assert_eq!(update["logOutOtherDevices"], serde_json::json!(false));
    let updated = &update["updatedKeyAttr"];
    assert_ne!(
        updated["kekSalt"], api.key_attributes["kekSalt"],
        "KEK salt must rotate"
    );
    assert_ne!(
        updated["encryptedKey"], api.key_attributes["encryptedKey"],
        "the master key must be re-encrypted under the new KEK"
    );
    let mem = updated["memLimit"].as_u64().expect("updated memLimit");
    let ops = updated["opsLimit"].as_u64().expect("updated opsLimit");
    // `derive_sensitive_key` adapts memory down but keeps the Sensitive strength product
    // (1 GiB × 4); the server floor is 128 MiB.
    assert!(mem >= 134_217_728, "{mem}");
    assert_eq!(mem * ops, 1_073_741_824 * 4, "{mem} x {ops}");
    // Identity, not only ciphertext rotation: the updated attributes must decrypt to the
    // same master key under the new password's KEK.
    let salt = Salt::try_from_slice(&b64::decode(updated["kekSalt"].as_str().unwrap()).unwrap()).unwrap();
    let kek = argon::derive_key(
        new_password,
        &salt,
        argon::Params {
            mem_limit: mem,
            ops_limit: u32::try_from(ops).expect("fixture ops limit fits u32"),
        },
    )
    .unwrap();
    let nonce = Nonce::try_from_slice(&b64::decode(updated["keyDecryptionNonce"].as_str().unwrap()).unwrap()).unwrap();
    let decrypted = secretbox::decrypt(
        &b64::decode(updated["encryptedKey"].as_str().unwrap()).unwrap(),
        &nonce,
        &kek,
    )
    .unwrap();
    assert_eq!(
        decrypted, api.master_key,
        "the master key must survive the re-encryption"
    );
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}
