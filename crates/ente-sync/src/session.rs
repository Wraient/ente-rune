use crate::CredentialStorage;
use anyhow::{Result, bail};
use ente_accounts::AuthenticatedAccount;
use ente_core::{
    Session, b64,
    crypto::{Key, SecretKey, SecretString},
    http::{Api, ApiConfig, Auth, Http},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use zeroize::{ZeroizeOnDrop, Zeroizing};
#[cfg(test)]
#[path = "session_faults.rs"]
mod faults;
#[cfg(test)]
pub(crate) use faults::Fault;
#[cfg(test)]
use faults::FaultQueue;

#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
struct SavedSession {
    origin: String,
    user_id: i64,
    token: String,
    master_key: Vec<u8>,
    secret_key: Vec<u8>,
    recovery_key: Vec<u8>,
    /// One more than the newest generation in either backend at save time, so the
    /// newest save wins without trusting the wall clock. Older records lack it (0).
    #[serde(default)]
    generation: u64,
    /// Hex epoch the record was issued under. A record resumes only under the
    /// counter's epoch; repairs and upgrades mint a fresh one that kills every
    /// older record at once. Pre-epoch records lack it (None).
    #[serde(default)]
    epoch: Option<String>,
}

/// Durable save-ordering state, one file per endpoint beside the fallback session.
#[derive(Serialize, Deserialize)]
struct CounterFile {
    epoch: String,
    generation: u64,
}

/// Save-ordering state from the counter file.
enum CounterState {
    /// Current form: records resume only under this epoch at or above this generation.
    Intact { epoch: String, generation: u64 },
    /// No file, or a legacy bare number: pre-epoch layout where records without an
    /// epoch resume below this generation. The next save upgrades to `Intact`.
    Legacy { generation: u64 },
    /// Present but neither form. Load fails closed; the next save repairs it.
    Corrupt,
}

pub struct Client {
    pub session: Session,
    pub thumbnails: Api,
    pub production: bool,
    /// Wire auth token, retained for the blocking upload transport.
    pub(crate) token: SecretString,
}

impl std::ops::Deref for Client {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.session
    }
}

/// Why a sign-out fence exists. Empty content is a logout fence, the pre-reason format
/// and the fail-safe reading; the save marker distinguishes an unconfirmed save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FenceReason {
    /// A user-requested logout whose local cleanup has not finished.
    Logout,
    /// A save that wrote or was about to write credentials but was not confirmed.
    UnconfirmedSave,
}

impl FenceReason {
    const UNCONFIRMED_SAVE: &'static [u8] = b"save";

    fn as_bytes(self) -> &'static [u8] {
        match self {
            Self::Logout => b"",
            Self::UnconfirmedSave => Self::UNCONFIRMED_SAVE,
        }
    }

    /// Empty, unknown or unreadable content is [`Self::Logout`]: a fence we cannot classify
    /// must keep the explicit-logout retry instead of admitting a login as a failed save.
    fn from_bytes(bytes: &[u8]) -> Self {
        if bytes == Self::UNCONFIRMED_SAVE {
            Self::UnconfirmedSave
        } else {
            Self::Logout
        }
    }
}

pub struct Vault {
    entry: Option<keyring::Entry>,
    /// Plaintext fallback, one file per origin like the keyring entry.
    fallback: PathBuf,
    /// `Config::plaintext_session_fallback`: without it the fallback is never read or
    /// written (only removed), and a keyring outage keeps the session in memory only.
    allow_fallback: bool,
    origin: String,
    #[cfg(test)]
    faults: FaultQueue,
    /// Threads that read the fence reason, so a test can pin the blocking-pool read.
    #[cfg(test)]
    fence_reads: std::sync::Mutex<Vec<std::thread::ThreadId>>,
}

fn hex(text: &str) -> String {
    hex_bytes(text.as_bytes())
}

/// A fresh save-ordering epoch: 16 random bytes hex-encoded. Unpredictable so two
/// repairs never share one, and unrelated to any record contents.
fn fresh_epoch() -> String {
    hex_bytes(&ente_core::crypto::random_bytes(16))
}

impl Vault {
    pub fn new(data_dir: &Path, origin: &str, allow_fallback: bool) -> Result<Self> {
        let entry = match keyring::Entry::new("io.ente.rune", &identity(data_dir, origin)?) {
            Ok(entry) => Some(entry),
            Err(keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_)) => None,
            Err(_) => bail!("keyring entry could not be initialized"),
        };
        Ok(Self::with_entry(entry, data_dir, origin, allow_fallback))
    }

    pub fn with_entry(entry: Option<keyring::Entry>, data_dir: &Path, origin: &str, allow_fallback: bool) -> Self {
        Self {
            entry,
            fallback: data_dir.join(format!("session-{}.json", hex(origin))),
            allow_fallback,
            origin: origin.into(),
            #[cfg(test)]
            faults: FaultQueue::default(),
            #[cfg(test)]
            fence_reads: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Queues one deterministic failure for the next call of that kind. Test-only.
    #[cfg(test)]
    pub(crate) fn fail_next(&self, fault: Fault) {
        self.faults.push(fault);
    }

    #[cfg(test)]
    pub fn load(&self) -> Result<Option<Client>> {
        Ok(self.load_with_backend()?.map(|(client, _)| client))
    }

    /// Whether the keyring holds a credential, for tests outside this module. The fence
    /// blocks `load`, so it cannot answer this.
    #[cfg(test)]
    pub(crate) fn keyring_credential_present(&self) -> bool {
        self.entry.as_ref().is_some_and(|entry| entry.get_password().is_ok())
    }

    /// The saved session plus the durable backend that holds its winning record, so
    /// resume can report [`CredentialStorage`] without re-ranking either backend.
    pub fn load_with_backend(&self) -> Result<Option<(Client, CredentialStorage)>> {
        // A logout that has not finished never resumes, whatever credentials survived it.
        if self.signed_out() {
            return Ok(None);
        }
        let (keyring, fallback) = self.read_both()?;
        // Either backend can hold a stale copy after an outage; try records newest-first.
        // Ties (records without `generation`) keep the old rule: a fallback is only left
        // beside a keyring entry when it was written after the keyring failed.
        let mut candidates: Vec<(SavedSession, CredentialStorage)> = Vec::new();
        match (keyring, fallback) {
            (Some(k), Some(f)) if f.generation >= k.generation => {
                candidates.extend([(f, CredentialStorage::PlaintextFile), (k, CredentialStorage::Keyring)]);
            }
            (Some(k), Some(f)) => {
                candidates.extend([(k, CredentialStorage::Keyring), (f, CredentialStorage::PlaintextFile)]);
            }
            (Some(k), None) => candidates.push((k, CredentialStorage::Keyring)),
            (None, Some(f)) => candidates.push((f, CredentialStorage::PlaintextFile)),
            (None, None) => return Ok(None),
        };
        // A record resumes only under the counter's epoch and at or above its
        // generation. A repair or upgrade mints a fresh epoch that every older record
        // mismatches, however many times corruption happens; missing on both sides
        // (legacy records under a legacy counter) matches only itself.
        let (counter_epoch, floor) = match self.counter_state()? {
            CounterState::Intact { epoch, generation } => (Some(epoch), generation),
            CounterState::Legacy { generation } => (None, generation),
            CounterState::Corrupt => bail!("saved generation counter is corrupt"),
        };
        // A newer save may sit in a backend that cannot be read right now: a keyring during an
        // outage, or a fallback file that is now disabled. Never resume below the newest issued
        // generation; signing in again is the safe outcome.
        if candidates[0].0.generation < floor {
            log::warn!("not resuming a saved session older than the newest save");
            return Ok(None);
        }
        // A record that cannot be restored (truncated keys, or another endpoint's record
        // copied over this one) never hides an older usable record of the same account;
        // with nothing usable the failure stays loud instead of silently signing out.
        // Only the newest viable record's account is ever resumed: anchoring on the
        // newest record overall would strand a live record behind a dead-epoch leftover
        // with a higher generation, while a failed newer record still must not resurrect
        // a superseded account from the other backend.
        let newest_user = candidates
            .iter()
            .find(|(s, _)| s.epoch == counter_epoch)
            .map(|(s, _)| s.user_id);
        let mut error = None;
        for (saved, backend) in candidates {
            // Newest-first, so everything after the first record below the floor is older
            // still: a superseded account is never resumed, whatever failed above it.
            if saved.generation < floor {
                break;
            }
            if saved.epoch != counter_epoch {
                continue;
            }
            if Some(saved.user_id) != newest_user {
                continue;
            }
            if saved.origin != self.origin {
                error = Some(anyhow::anyhow!("session endpoint mismatch"));
                continue;
            }
            match saved.to_session() {
                Ok(client) => return Ok(Some((client, backend))),
                Err(e) => error = Some(e),
            }
        }
        Err(error.unwrap_or_else(|| anyhow::anyhow!("invalid saved session")))
    }

    /// Issues the next save generation and writes the counter durably before any
    /// backend can hold it, so a keyring that is unreadable right now cannot hold a
    /// higher generation than the next save. Returns the epoch the new record must
    /// carry. Damaged records count as 0 and never block a fresh login from
    /// replacing them.
    fn reserve_generation(&self) -> Result<(String, u64)> {
        // Only `generation` is deserialized: serde skips the token and keys without copying
        // them, so the zeroized input stays their only plaintext.
        #[derive(Deserialize)]
        struct Generation {
            #[serde(default)]
            generation: u64,
        }
        let generation = |text: String| {
            let text = Zeroizing::new(text);
            serde_json::from_str::<Generation>(&text).map_or(0, |g| g.generation)
        };
        let keyring = (self.entry.as_ref())
            .and_then(|e| e.get_password().ok())
            .map(generation);
        let fallback = self.read_fallback().ok().flatten().map(generation);
        let (epoch, next) = match self.counter_state()? {
            // Keep the epoch and stay above everything issued: the counter participates
            // so a deleted record never lets the next save reuse its generation.
            CounterState::Intact { epoch, generation } => {
                let next = [keyring, fallback, Some(generation)]
                    .into_iter()
                    .flatten()
                    .max()
                    .unwrap_or(0)
                    + 1;
                (epoch, next)
            }
            // Absent, legacy, or corrupt: mint a fresh epoch. Every pre-existing record
            // mismatches it at load, so the next generation only needs to outrank
            // readable records — the repair needs no knowledge of backends that cannot
            // be read right now. An unreadable counter still fails here: unlike
            // present-but-wrong contents, there is nothing trustworthy to replace it.
            CounterState::Legacy { .. } | CounterState::Corrupt => {
                let next = [keyring, fallback].into_iter().flatten().max().unwrap_or(0) + 1;
                (fresh_epoch(), next)
            }
        };
        // Durable before any backend can hold this generation: a counter rolled back by
        // a power loss would let an older record outrank the newest save.
        let counter = CounterFile {
            epoch: epoch.clone(),
            generation: next,
        };
        durable_write(&self.counter_path(), serde_json::to_string(&counter)?.as_bytes())?;
        Ok((epoch, next))
    }

    /// Save-ordering state from the counter file. I/O failures propagate so a floor
    /// that cannot be established never silently becomes 0.
    fn counter_state(&self) -> Result<CounterState> {
        let Some(text) = self.read_counter()? else {
            return Ok(CounterState::Legacy { generation: 0 });
        };
        if let Ok(counter) = serde_json::from_str::<CounterFile>(&text) {
            return Ok(CounterState::Intact {
                epoch: counter.epoch,
                generation: counter.generation,
            });
        }
        if let Ok(generation) = text.trim().parse::<u64>() {
            return Ok(CounterState::Legacy { generation });
        }
        Ok(CounterState::Corrupt)
    }

    /// Raw counter contents: None when no save was ever issued here.
    fn read_counter(&self) -> Result<Option<String>> {
        match fs::read_to_string(self.counter_path()) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn counter_path(&self) -> PathBuf {
        // Per endpoint, like the keyring entry and fallback file it orders: another endpoint's
        // saves must never make this endpoint's newest record look stale.
        self.fallback.with_extension("generation")
    }

    /// Each backend is parsed on its own: a damaged record counts as absent, so it never
    /// hides a usable session in the other backend. Only when neither is usable is the
    /// damage an error.
    fn read_both(&self) -> Result<(Option<SavedSession>, Option<SavedSession>)> {
        let mut damaged = false;
        let mut parse = |text: String, backend: &str| -> Option<SavedSession> {
            let text = Zeroizing::new(text);
            match serde_json::from_str(&text) {
                Ok(saved) => Some(saved),
                Err(e) => {
                    // Only the category and position: a type error's text quotes the
                    // offending value, which can be a token or key.
                    log::warn!(
                        "ignoring damaged saved session in {backend}: {:?} error at line {} column {}",
                        e.classify(),
                        e.line(),
                        e.column()
                    );
                    damaged = true;
                    None
                }
            }
        };
        // Each backend is read on its own: an unreadable fallback file (invalid UTF-8,
        // permissions) never hides a usable keyring session. Only the fact that it could
        // not be read is logged, never its contents.
        let mut fallback_unreadable = false;
        let fallback = match self.read_fallback() {
            Ok(text) => text.and_then(|t| parse(t, "fallback file")),
            Err(e) => {
                log::warn!("ignoring unreadable fallback session file: {e:#}");
                fallback_unreadable = true;
                None
            }
        };
        let keyring = match &self.entry {
            Some(entry) => match entry.get_password() {
                Ok(value) => parse(value, "OS keyring"),
                Err(
                    keyring::Error::NoEntry | keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_),
                ) => None,
                Err(_) if fallback.is_some() => None,
                Err(_) => bail!("keyring session could not be read"),
            },
            None => None,
        };
        if (damaged || fallback_unreadable) && keyring.is_none() && fallback.is_none() {
            bail!("invalid saved session");
        }
        Ok((keyring, fallback))
    }

    fn read_fallback(&self) -> Result<Option<String>> {
        if !self.allow_fallback {
            return Ok(None);
        }
        match fs::read_to_string(&self.fallback) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Reports where the session was saved, if anywhere.
    pub fn save(&self, account: &AuthenticatedAccount) -> Result<(Client, CredentialStorage)> {
        let (epoch, generation) = self.reserve_generation()?;
        let saved = SavedSession {
            origin: self.origin.clone(),
            user_id: account.user_id,
            token: b64::encode_url_safe(&account.secrets.token),
            master_key: account.secrets.master_key.clone(),
            secret_key: account.secrets.secret_key.clone(),
            recovery_key: ente_accounts::auth::recovery_key_from_mnemonic_or_hex(&account.recovery_key)?.to_vec(),
            generation,
            epoch: Some(epoch),
        };
        let text = Zeroizing::new(serde_json::to_string(&saved)?);
        // Build before committing: invalid keys or client setup must not report a
        // failed login after its credentials have become resumable.
        let client = saved.to_session()?;
        let storage = self.store(&text)?;
        Ok((client, storage))
    }

    /// One record per endpoint, like the keyring entry: cleaning up another endpoint's
    /// session in the same data directory never clears this endpoint's record.
    fn tombstone(&self) -> PathBuf {
        self.fallback
            .with_file_name(format!("signed-out-{}", hex(&self.origin)))
    }

    /// Durable record that a logout started or a save has not been confirmed; written
    /// before any credential is written and removed only at a save's commit point. The
    /// content records the reason a restart needs to choose retry-logout or sign-in.
    pub fn mark_signed_out(&self, reason: FenceReason) -> Result<()> {
        #[cfg(test)]
        if self.faults.fail(Fault::FenceWrite) {
            bail!("injected fence-write failure");
        }
        durable_write(&self.tombstone(), reason.as_bytes())
    }

    /// The fence's durable reason. An unreadable fence is still a fence (`signed_out()`);
    /// it reads as [`FenceReason::Logout`], the fail-safe.
    pub(crate) fn fence_reason(&self) -> FenceReason {
        #[cfg(test)]
        self.fence_reads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(std::thread::current().id());
        fs::read(self.tombstone())
            .map(|bytes| FenceReason::from_bytes(&bytes))
            .unwrap_or(FenceReason::Logout)
    }

    /// Threads that read the fence reason, oldest first. Test-only.
    #[cfg(test)]
    pub(crate) fn fence_read_threads(&self) -> Vec<std::thread::ThreadId> {
        self.fence_reads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Drops recorded fence threads before the operation under test. Test-only.
    #[cfg(test)]
    pub(crate) fn clear_fence_threads(&self) {
        self.fence_reads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// False when the OS keyring could not be opened: clearing then cannot confirm that a
    /// saved keyring credential is gone, so the sign-out record must stay.
    pub fn keyring_available(&self) -> bool {
        self.entry.is_some()
    }

    pub fn signed_out(&self) -> bool {
        self.tombstone().exists()
    }

    /// Removes the fence durably; if the unlink lands but its parent fsync fails, restore
    /// the same reason before returning (a restore failure is the double-fault residual).
    pub fn unmark_signed_out(&self, reason: FenceReason) -> Result<()> {
        #[cfg(test)]
        if self.faults.fail(Fault::FenceClear) {
            bail!("injected fence-clear failure");
        }
        #[cfg(test)]
        self.fence_reads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(std::thread::current().id());
        match fs::remove_file(self.tombstone()) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        #[cfg(test)]
        let synced = if self.faults.fail(Fault::FenceSync) {
            Err(anyhow::anyhow!("injected post-unlink fence sync failure"))
        } else {
            sync_parent(&self.tombstone())
        };
        #[cfg(not(test))]
        let synced = sync_parent(&self.tombstone());
        if let Err(e) = synced {
            return match self.mark_signed_out(reason) {
                Ok(()) => Err(e.context("the removed sign-out record could not be made durable; it was restored")),
                Err(restore) => Err(e.context(format!(
                    "the removed sign-out record could not be made durable, and restoring it failed: {restore:#}"
                ))),
            };
        }
        Ok(())
    }

    /// Removes the plaintext fallback durably, so a power loss cannot resurrect it beside
    /// a newer record or after the fence is cleared.
    fn remove_fallback(&self) -> Result<()> {
        #[cfg(test)]
        if self.faults.fail(Fault::FallbackRemove) {
            bail!("injected fallback-removal failure");
        }
        durable_unlink(&self.fallback)
    }

    fn store(&self, text: &str) -> Result<CredentialStorage> {
        // Native two-backend durability rule; official safe-storage failure handling:
        // web/packages/base/session-storage.ts:70-77 (rev recorded in parity ledger).
        // Never downgrade a logout fence: its cleanup requirement survives a failed save.
        let previous = if self.signed_out() {
            Some(self.fence_reason())
        } else {
            None
        };
        let reason = match previous {
            Some(FenceReason::Logout) => FenceReason::Logout,
            Some(FenceReason::UnconfirmedSave) | None => FenceReason::UnconfirmedSave,
        };
        if previous.is_none() {
            self.mark_signed_out(reason)?;
        }
        if previous.is_some() {
            // A pending logout or failed save left files behind; finish the file half
            // before a new credential exists. The keyring delete is not retried here.
            self.clear_files()?;
        }
        let storage = self.store_record(text, previous.is_some())?;
        if storage != CredentialStorage::MemoryOnly {
            // Commit point: the durable fence removal is the last fallible operation. If
            // its parent fsync fails after the unlink, `unmark_signed_out` restores the
            // fence before returning. Memory-only saves keep it intentionally.
            self.unmark_signed_out(reason)?;
        }
        Ok(storage)
    }

    fn store_record(&self, text: &str, was_fenced: bool) -> Result<CredentialStorage> {
        if let Some(entry) = &self.entry {
            // The previous fallback survives until its replacement is durable.
            match entry.set_password(text) {
                Ok(()) => {
                    if self.fallback.exists()
                        && let Err(e) = self.remove_fallback()
                    {
                        // All or nothing: a failed save must not resume at the next start.
                        // The fence written by `store` still blocks the new record.
                        if let Err(rollback) = entry.delete_credential() {
                            bail!(
                                "remove the previous plaintext session: {e:#} (keyring rollback also failed: {rollback:#})"
                            );
                        }
                        return Err(e.context("remove the previous plaintext session"));
                    }
                    return Ok(CredentialStorage::Keyring);
                }
                Err(keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_)) => (),
                Err(_) => bail!("keyring session could not be saved"),
            }
        }
        // Like Electron's safeStorage failure path, which keeps the master key only in the
        // window's session storage (web/packages/base/session-storage.ts,
        // saveMasterKeyInSessionAndSafeStore), credentials stay in memory unless the user opted in.
        if !self.allow_fallback {
            // A plaintext session from when the user had opted in is superseded: remove it.
            self.remove_fallback()?;
            return Ok(CredentialStorage::MemoryOnly);
        }
        // A fenced profile may still hold the previous account's keyring entry; delete
        // it before a fallback that clears the fence, else retain the credential.
        if was_fenced && let Some(entry) = &self.entry {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => (),
                Err(e) => bail!("could not remove the previous keyring credential before the fallback save: {e}"),
            }
        }
        // Restrictive permissions at creation, never a chmod-after-write window. The
        // parent-directory fsync makes the rename durable before the fence is cleared.
        durable_write(&self.fallback, text.as_bytes())?;
        Ok(CredentialStorage::PlaintextFile)
    }

    pub fn clear(&self) -> Result<()> {
        #[cfg(test)]
        if self.faults.fail(Fault::Clear) {
            bail!("injected sign-out cleanup failure");
        }
        let mut keyring_error = false;
        if let Some(entry) = &self.entry {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => (),
                Err(_) => keyring_error = true,
            }
        }
        self.clear_files()?;
        if keyring_error {
            bail!("could not remove OS keyring credential; local replica was cleared");
        }
        Ok(())
    }

    /// The file half of `clear`: the plaintext fallback and every interrupted staging file.
    /// `store` also runs it before overwriting a profile that was already fenced.
    fn clear_files(&self) -> Result<()> {
        self.remove_fallback()?;
        // An interrupted `private_write` can leave a credential in a staging file, for the
        // session, counter or fence. The data directory is locked to this engine, so no
        // other write is in flight.
        let Some(dir) = self.fallback.parent() else {
            return Ok(());
        };
        for entry in fs::read_dir(dir)? {
            let entry = entry?.file_name();
            let name = entry.to_string_lossy();
            if is_staging_file(&name) {
                durable_unlink(&dir.join(entry))?;
            }
        }
        // A retry after an unlink whose parent sync failed no longer sees the file, so the
        // sweep always syncs the directory before reporting success.
        #[cfg(test)]
        if self.faults.fail(Fault::SweepSync) {
            bail!("injected staging-sweep sync failure");
        }
        sync_parent(&self.fallback)
    }
}

impl SavedSession {
    fn to_session(&self) -> Result<Client> {
        let mut config = ApiConfig::new(self.origin.clone());
        config.client_package = Some("io.ente.rune".into());
        config.auth = Some(Auth::User(self.token.clone()));
        let production = matches!(self.origin.as_str(), "https://api.ente.io" | "https://api.ente.com");
        let mut thumb_config = ApiConfig::new("https://thumbnails.ente.com".into());
        thumb_config.auth = Some(Auth::User(self.token.clone()));
        thumb_config.client_package = Some("io.ente.rune".into());
        Ok(Client {
            session: Session::new(
                config,
                self.user_id,
                Key::try_from_slice(&self.master_key)?,
                Key::try_from_slice(&self.recovery_key)?,
                SecretKey::try_from_slice(&self.secret_key)?,
            )?,
            thumbnails: Api::new(Http::new()?, thumb_config),
            production,
            token: SecretString::new(self.token.clone()),
        })
    }
}

pub fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        builder.mode(0o700);
        builder.create(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    builder.create(path)?;
    Ok(())
}

pub fn private_write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    // A unique staging file per write: an aborted job's write may still be running beside a
    // newer write of the same destination, and neither may touch the other's file.
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let unique = WRITES.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_extension(format!("{}-{unique}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    // std::fs::rename replaces an existing destination on Unix and Windows.
    let result = written.and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    Ok(result?)
}

/// Separate origins and separate application profiles never share credentials. The
/// directory is canonical, so every spelling of one profile (relative, `..`, symlinks)
/// names the one keyring entry that its sign-out record and fallback file belong to.
/// UTF-8 paths keep their earlier, readable form so saved sessions still resolve; any other
/// path is hex-encoded losslessly, because a lossy rendering could map two profiles to one.
fn identity(data_dir: &Path, origin: &str) -> Result<String> {
    let dir = data_dir.canonicalize()?;
    Ok(match dir.to_str() {
        Some(text) => format!("{origin}:{text}"),
        None => format!("{origin}:raw:{}", hex_bytes(dir.as_os_str().as_encoded_bytes())),
    })
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `private_write` plus the directory entry. On Unix the rename survives a power loss;
/// on Windows a lost fence write can let an unconfirmed save resume, and a lost unlink re-blocks one.
fn durable_write(path: &Path, bytes: &[u8]) -> Result<()> {
    private_write(path, bytes)?;
    sync_parent(path)
}

/// Makes a rename or unlink at `path` durable. On Unix that needs a parent-directory
/// fsync. On Windows an acknowledged rename/unlink is not guaranteed to survive power
/// loss: a lost fence write can resume an unconfirmed save; a lost unlink re-blocks one.
fn sync_parent(path: &Path) -> Result<()> {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        #[cfg(test)]
        record_parent_sync(path);
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Removes `path` and makes the removal durable. A missing file is success: the caller
/// wanted nothing there, and treating it as an error would fail a retried cleanup.
fn durable_unlink(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => sync_parent(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// A `private_write` staging file for the session, its counter or the sign-out fence.
/// Written before cleanup, so `clear` must remove them for either prefix.
fn is_staging_file(name: &str) -> bool {
    (name.starts_with("session-") || name.starts_with("signed-out-")) && name.ends_with(".tmp")
}

// Directory entries whose change this thread made durable. A power-loss harness is out of
// reach, so tests assert the save path reaches the parent sync for each rename/unlink.
#[cfg(all(test, unix))]
thread_local! {
    static PARENT_SYNCS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(all(test, unix))]
fn record_parent_sync(path: &Path) {
    PARENT_SYNCS.with(|synced| synced.borrow_mut().push(path.to_path_buf()));
}

#[cfg(all(test, unix))]
fn take_parent_syncs() -> Vec<PathBuf> {
    PARENT_SYNCS.with(|synced| std::mem::take(&mut *synced.borrow_mut()))
}

/// A vault without a keyring whose plaintext fallback holds a session for `user_id`.
#[cfg(test)]
pub(crate) fn test_vault_with_session(data_dir: &Path, origin: &str, user_id: i64) -> Result<Vault> {
    let vault = Vault::with_entry(None, data_dir, origin, true);
    let saved = SavedSession {
        origin: origin.into(),
        user_id,
        token: "test-token".into(),
        master_key: vec![1; 32],
        secret_key: vec![2; 32],
        recovery_key: vec![3; 32],
        generation: 1,
        epoch: None,
    };
    vault.store(&serde_json::to_string(&saved)?)?;
    Ok(vault)
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
