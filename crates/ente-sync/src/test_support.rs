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
