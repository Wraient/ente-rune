//! Profile ownership: the per-profile engine locks, owner-scoped cache/replica paths and
//! local cleanup. Kept out of `lib.rs` so the crate root stays under the file-size cap.

use crate::{lock, session};
use anyhow::Result;
use ente_store::Store;
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Another engine (in this or another process) owns the data directory. A desktop app
/// can treat this like Electron's `requestSingleInstanceLock` failing.
#[derive(Debug)]
pub struct AlreadyRunning;
impl std::fmt::Display for AlreadyRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another engine already owns this data directory")
    }
}
impl std::error::Error for AlreadyRunning {}

pub(crate) const LOCK_FILE: &str = "engine.lock";

/// One engine per profile: the replica, cache and credentials have a single owner. Both the
/// data and the cache directory are locked, so profiles cannot share decrypted thumbnails.
/// The OS releases this advisory lock when the file is closed, including when the process dies.
pub(crate) fn lock_dir(dir: &Path) -> Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(AlreadyRunning.into()),
        Err(std::fs::TryLockError::Error(e)) => Err(anyhow::Error::from(e).context("lock engine directory")),
    }
}

/// Logout and account switches empty the cache directory, so it must not contain data.
pub(crate) fn ensure_separate_dirs(data: &Path, cache: &Path) -> Result<()> {
    let (data, cache) = (data.canonicalize()?, cache.canonicalize()?);
    if data.starts_with(&cache) {
        anyhow::bail!("data_dir must not be the cache_dir or inside it");
    }
    Ok(())
}

pub(crate) fn clear_local(store: &Mutex<Store>, cache: &Path) -> Result<()> {
    lock(store).clear()?;
    clear_cache(cache)?;
    // Compaction must not fail the switch: the replica and cache are already gone.
    if let Err(e) = lock(store).compact() {
        log::warn!("replica compaction failed after account cleanup: {e}");
    }
    Ok(())
}

/// Empties the cache but keeps its lock file: removing a locked file would let a second
/// engine lock a new one. A partial wipe still reconciles viewer charges for
/// the files it did remove before returning the wipe error; without this the
/// registry keeps charging deleted paths until another reconciliation runs.
pub(crate) fn clear_cache(cache: &Path) -> Result<()> {
    clear_cache_with(cache, &remove_cache_entry)
}

pub(crate) fn clear_cache_with(cache: &Path, remove: &impl Fn(&Path, bool) -> Result<()>) -> Result<()> {
    session::private_dir(cache)?;
    let wiped = clear_cache_entries(cache, remove);
    crate::viewer_execution::reconcile_absent(cache);
    wiped
}

/// The production remover for [`clear_cache_with`]: tests inject a failure
/// after real removals to pin reconciliation of a partial wipe.
pub(crate) fn remove_cache_entry(path: &Path, is_dir: bool) -> Result<()> {
    if is_dir {
        std::fs::remove_dir_all(path)?;
    } else {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

fn clear_cache_entries(cache: &Path, remove: &impl Fn(&Path, bool) -> Result<()>) -> Result<()> {
    for entry in std::fs::read_dir(cache)? {
        let entry = entry?;
        if entry.file_name() == LOCK_FILE {
            continue;
        }
        remove(&entry.path(), entry.file_type()?.is_dir())?;
    }
    Ok(())
}

pub(crate) fn replica_owner(endpoint: &str, user_id: i64) -> String {
    format!("{endpoint}#{user_id}")
}

/// Decrypted media of one owner (endpoint and account) lives in its own subdirectory of the
/// cache, so a profile that shares the cache root can never serve another owner's file that
/// has the same id. The name is a hash, so the cache does not list endpoints or user ids.
pub(crate) fn owner_cache(root: &Path, owner: &str) -> Result<PathBuf> {
    let digest = ente_core::crypto::hash::hash(owner.as_bytes(), Some(16), None)?;
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Ok(root.join(format!("owner-{hex}")))
}

/// Creates this owner's cache directory and deletes everything else in the cache root
/// except the lock file: other owners' directories and files from older layouts.
pub(crate) fn enter_owner_cache(root: &Path, owner: &str) -> Result<PathBuf> {
    let dir = owner_cache(root, owner)?;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_name() == LOCK_FILE || entry.path() == dir {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    session::private_dir(&dir)?;
    Ok(dir)
}

/// Wipes a replica that belongs to another endpoint or account (or to an unknown one, from
/// before owners were recorded) before this session uses it, and every cache but this owner's.
/// Returns whether the replica was wiped.
pub(crate) fn claim_replica(store: &Mutex<Store>, cache: &Path, owner: &str) -> Result<bool> {
    let foreign = lock(store).owner()?.as_deref() != Some(owner);
    if foreign {
        clear_local(store, cache)?;
        lock(store).set_owner(owner)?;
    }
    enter_owner_cache(cache, owner)?;
    Ok(foreign)
}
