//! Offline fixture with real Argon2 and secretbox, no live account.
use super::*;
use crate::{Event, Events, session::Vault, test_support::test_account};
use ente_core::crypto::{Salt, argon};
use std::{collections::VecDeque, sync::Mutex};

fn test_events() -> Events {
    Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| ()),
        drained: Arc::new(tokio::sync::Notify::new()),
    }
}

fn verified(events: &Events) -> Vec<(u64, bool)> {
    let mut answers = Vec::new();
    crate::lock(&events.queue).retain(|event| {
        if let Event::PasswordVerified { attempt, ok } = event {
            answers.push((*attempt, *ok));
        }
        false
    });
    answers
}

fn verify(attempt: u64, password: &str) -> AccountRequest {
    AccountRequest::VerifyPassword {
        attempt,
        password: Zeroizing::new(password.into()),
    }
}

fn fixture(password: &str) -> anyhow::Result<ente_accounts::AuthenticatedAccount> {
    let mut account = test_account(7);
    // Both limits differ from Interactive (64 MiB, 2 passes).
    let params = argon::Params {
        mem_limit: 1024 * 1024,
        ops_limit: 3,
    };
    let salt = Salt::generate();
    let kek = argon::derive_key(password, &salt, params)?;
    let boxed = secretbox::encrypt(&account.secrets.master_key, &kek);
    let attrs = &mut account.key_attributes;
    attrs.kek_salt = b64::encode(salt.as_bytes());
    attrs.mem_limit = params.mem_limit;
    attrs.ops_limit = params.ops_limit;
    attrs.encrypted_key = b64::encode(&boxed.encrypted_data);
    attrs.key_decryption_nonce = b64::encode(boxed.nonce.as_bytes());

    Ok(account)
}

#[tokio::test(flavor = "current_thread")]
async fn offline_password_uses_saved_limits_at_login_and_resume() -> anyhow::Result<()> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let origin = format!("http://{}", listener.local_addr()?);
    drop(listener);
    let dir = tempfile::tempdir()?;
    let vault = Vault::with_entry(None, dir.path(), &origin, true);
    let account = fixture("correct-horse-battery")?;
    let (login, _) = vault.save(&account)?;
    let resumed = vault.load()?.expect("saved session");
    let events = test_events();
    for client in [login, resumed] {
        let session = Arc::new(client);
        let request = verify(3, "correct-horse-battery");
        assert!(!format!("{request:?}").contains("correct-horse"));
        handle(Some(session.clone()), &events, request).await;
        assert_eq!(verified(&events), vec![(3, true)]);
        handle(Some(session), &events, verify(4, "wrong-password")).await;
        assert_eq!(verified(&events), vec![(4, false)]);
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn signed_out_or_missing_attributes_stay_locked() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = crate::session::test_vault_with_session(dir.path(), "http://127.0.0.1:1", 7)?;
    let events = test_events();
    handle(vault.load()?.map(Arc::new), &events, verify(5, "any-password")).await;
    assert_eq!(verified(&events), vec![(5, false)]);
    for attempt in 6..1006 {
        handle(None, &events, verify(attempt, "any-password")).await;
        assert_eq!(verified(&events), vec![(attempt, false)]);
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn recovery_replaces_the_password_for_the_live_and_saved_session() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let entry = keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
    let vault = Vault::with_entry(Some(entry), dir.path(), "https://test.invalid", false);
    let (client, _) = vault.save_login(&fixture("old-password")?, true)?;
    let events = test_events();
    handle(vault.load()?.map(Arc::new), &events, verify(1, "old-password")).await;
    assert_eq!(verified(&events), vec![(1, false)]);
    vault.finish_reset(&client, &fixture("new-password")?.key_attributes)?;
    for client in [client, vault.load()?.expect("recovered session")] {
        let session = Arc::new(client);
        handle(Some(session.clone()), &events, verify(2, "old-password")).await;
        handle(Some(session), &events, verify(3, "new-password")).await;
        assert_eq!(verified(&events), vec![(2, false), (3, true)]);
    }
    Ok(())
}
