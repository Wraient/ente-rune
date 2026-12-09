//! Test-only entry: a real engine resumed into a fixture session for other crates' tests.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use ente_store::Store;

use crate::{Config, Engine, profile, session};

/// A running engine signed in to a fixture account.
pub struct SignedIn {
    pub engine: Engine,
    /// This account's thumbnail cache: staging `<file_id>.jpg` here serves the media worker.
    pub cache_dir: PathBuf,
}

/// Starts a real engine resumed into `user_id`'s session; `seed` fills the replica first.
#[cfg(feature = "test-support")]
pub fn start(
    config: Config,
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
    Ok(SignedIn {
        engine: Engine::start(config, waker)?,
        cache_dir,
    })
}

/// Writes the fixture session a [`crate::Engine::start`] resumes into, via the save path.
#[cfg(feature = "test-support")]
pub(crate) fn seed_plaintext_session(data_dir: &Path, origin: &str, user_id: i64) -> Result<()> {
    let vault = session::Vault::with_entry(None, data_dir, origin, true);
    vault.store(&session::fixture_session_json(origin, user_id)?)?;
    Ok(())
}

/// A vault without a keyring whose plaintext fallback holds a session for `user_id`.
#[cfg(test)]
pub(crate) fn test_vault_with_session(data_dir: &Path, origin: &str, user_id: i64) -> Result<session::Vault> {
    let vault = session::Vault::with_entry(None, data_dir, origin, true);
    vault.store(&session::fixture_session_json(origin, user_id)?)?;
    Ok(vault)
}
