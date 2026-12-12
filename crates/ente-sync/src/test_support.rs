//! Test-only entry: a real engine resumed into a fixture session for other crates' tests.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use ente_store::Store;

use crate::{Config, Engine, profile, session};

pub struct SignedIn {
    pub engine: Engine,
    pub cache_dir: PathBuf,
}

#[cfg(feature = "test-support")]
pub fn start(
    mut config: Config,
    waker: Arc<dyn Fn() + Send + Sync>,
    user_id: i64,
    seed: impl FnOnce(&mut Store) -> Result<()>,
) -> Result<SignedIn> {
    session::private_dir(&config.data_dir)?;
    session::private_dir(&config.cache_dir)?;
    let owner = profile::replica_owner(&config.endpoint, user_id);
    {
        let mut store = Store::open(config.data_dir.join("replica.sqlite3"))?;
        store.set_owner(&owner)?;
        seed(&mut store)?;
    }
    seed_plaintext_session(&config.data_dir, &config.endpoint, user_id)?;
    let cache_dir = profile::owner_cache(&config.cache_dir, &owner)?;
    config.plaintext_session_fallback = true;
    Ok(SignedIn {
        engine: Engine::start(config, waker)?,
        cache_dir,
    })
}

#[cfg(feature = "test-support")]
pub(crate) fn seed_plaintext_session(data_dir: &Path, origin: &str, user_id: i64) -> Result<()> {
    let vault = session::Vault::with_entry(None, data_dir, origin, true);
    vault.store(&session::fixture_session_json(origin, user_id)?)?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn test_vault_with_session(data_dir: &Path, origin: &str, user_id: i64) -> Result<session::Vault> {
    let vault = session::Vault::with_entry(None, data_dir, origin, true);
    vault.store(&session::fixture_session_json(origin, user_id)?)?;
    Ok(vault)
}

#[cfg(test)]
pub(crate) fn test_account(user_id: i64) -> ente_accounts::AuthenticatedAccount {
    ente_accounts::AuthenticatedAccount {
        user_id,
        key_attributes: ente_accounts::KeyAttributes {
            kek_salt: String::new(),
            encrypted_key: String::new(),
            key_decryption_nonce: String::new(),
            public_key: String::new(),
            encrypted_secret_key: String::new(),
            secret_key_decryption_nonce: String::new(),
            mem_limit: 0,
            ops_limit: 0,
            master_key_encrypted_with_recovery_key: None,
            master_key_decryption_nonce: None,
            recovery_key_encrypted_with_master_key: None,
            recovery_key_decryption_nonce: None,
        },
        secrets: ente_accounts::AccountSecrets {
            token: b"test-token".to_vec(),
            master_key: vec![1; 32],
            secret_key: vec![2; 32],
            public_key: vec![],
        },
        recovery_key: "ab".repeat(32),
    }
}
