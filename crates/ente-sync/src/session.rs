use crate::CredentialStorage;
use anyhow::{Result, bail};
use ente_accounts::AuthenticatedAccount;
use ente_core::{
    Session, b64,
    crypto::{Key, SecretKey},
    http::{Api, ApiConfig, Auth, Http},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use zeroize::{ZeroizeOnDrop, Zeroizing};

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
}

impl std::ops::Deref for Client {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.session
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
        }
    }

    #[cfg(test)]
    pub fn load(&self) -> Result<Option<Client>> {
        Ok(self.load_with_backend()?.map(|(client, _)| client))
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

    /// Durable record that a logout started; written before any credential is removed.
    pub fn mark_signed_out(&self) -> Result<()> {
        durable_write(&self.tombstone(), b"")
    }

    /// False when the OS keyring could not be opened: clearing then cannot confirm that a
    /// saved keyring credential is gone, so the sign-out record must stay.
    pub fn keyring_available(&self) -> bool {
        self.entry.is_some()
    }

    pub fn signed_out(&self) -> bool {
        self.tombstone().exists()
    }

    pub fn unmark_signed_out(&self) -> Result<()> {
        match fs::remove_file(self.tombstone()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    fn store(&self, text: &str) -> Result<CredentialStorage> {
        // Native two-backend durability rule; official safe-storage failure handling:
        // web/packages/base/session-storage.ts:70-77 (rev recorded in parity ledger).
        // Fence before touching either backend. Even if cleanup, rollback AND a
        // later sign-out write fail, this durable record already blocks resume.
        self.mark_signed_out()?;
        let storage = self.store_record(text)?;
        if storage != CredentialStorage::MemoryOnly {
            // Commit point: no fallible work follows removal. A failed removal
            // leaves the fence in place; memory-only saves keep it intentionally.
            self.unmark_signed_out()?;
        }
        Ok(storage)
    }

    fn store_record(&self, text: &str) -> Result<CredentialStorage> {
        if let Some(entry) = &self.entry {
            // The previous fallback survives until its replacement is durable.
            match entry.set_password(text) {
                Ok(()) => {
                    if self.fallback.exists()
                        && let Err(e) = fs::remove_file(&self.fallback)
                    {
                        // All or nothing: a failed save must not resume at the next start.
                        if let Err(rollback) = entry.delete_credential() {
                            // The new keyring record may have survived the rollback: block
                            // its resume with the durable sign-out record, so the failed
                            // save stays failed. The next login replaces the record.
                            if let Err(mark) = self.mark_signed_out() {
                                return Err(mark.context(format!(
                                    "failed save could not be recorded as signed out; remove the previous plaintext session failed: {e:#}; keyring rollback also failed: {rollback:#}"
                                )));
                            }
                            bail!(
                                "remove the previous plaintext session: {e:#} (keyring rollback also failed: {rollback:#})"
                            );
                        }
                        return Err(anyhow::Error::from(e).context("remove the previous plaintext session"));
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
            if self.fallback.exists() {
                fs::remove_file(&self.fallback)?;
            }
            return Ok(CredentialStorage::MemoryOnly);
        }
        // Restrictive permissions at creation, never a chmod-after-write window.
        private_write(&self.fallback, text.as_bytes())?;
        Ok(CredentialStorage::PlaintextFile)
    }

    pub fn clear(&self) -> Result<()> {
        let mut keyring_error = false;
        if let Some(entry) = &self.entry {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => (),
                Err(_) => keyring_error = true,
            }
        }
        if self.fallback.exists() {
            fs::remove_file(&self.fallback)?;
        }
        // An interrupted private_write can leave the plaintext session in a staging file.
        // The data directory is locked to this engine, so no other write is in flight.
        if let Some(dir) = self.fallback.parent() {
            for entry in fs::read_dir(dir)? {
                let name = entry?.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("session") && name.ends_with(".tmp") {
                    fs::remove_file(dir.join(name.as_ref()))?;
                }
            }
        }
        if keyring_error {
            bail!("could not remove OS keyring credential; local replica was cleared");
        }
        Ok(())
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

/// `private_write` plus the directory entry: the rename itself survives a power loss.
/// Windows has no directory fsync; NTFS journals the rename.
fn durable_write(path: &Path, bytes: &[u8]) -> Result<()> {
    private_write(path, bytes)?;
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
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
