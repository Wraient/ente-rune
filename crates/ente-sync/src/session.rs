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
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

impl Vault {
    pub fn new(data_dir: &Path, origin: &str, allow_fallback: bool) -> Result<Self> {
        // Separate origins and separate application profiles never share credentials.
        let identity = format!("{origin}:{}", data_dir.display());
        let entry = match keyring::Entry::new("io.ente.rune", &identity) {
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

    pub fn load(&self) -> Result<Option<Client>> {
        // A logout that has not finished never resumes, whatever credentials survived it.
        if self.signed_out() {
            return Ok(None);
        }
        let (keyring, fallback) = self.read_both()?;
        // Either backend can hold a stale copy after an outage; resume the newest save.
        // Ties (records without `generation`) keep the old rule: a fallback is only left
        // beside a keyring entry when it was written after the keyring failed.
        let saved = match (keyring, fallback) {
            (Some(k), Some(f)) if f.generation >= k.generation => f,
            (Some(k), _) => k,
            // A newer save may sit in a keyring that cannot be read right now (e.g. its write
            // succeeded but removing this older file failed). Never resume below the newest
            // issued generation; signing in again is the safe outcome.
            (None, Some(f)) if f.generation < self.issued_generation() => {
                log::warn!("not resuming a plaintext session older than the newest save");
                return Ok(None);
            }
            (None, Some(f)) => f,
            (None, None) => return Ok(None),
        };
        if saved.origin != self.origin {
            bail!("session endpoint mismatch");
        }
        saved.to_session().map(Some)
    }

    /// Issues the next save generation. The highest issued one is also kept in a
    /// non-secret counter file, so a keyring that is unreadable right now cannot hold a
    /// higher generation than the next save. Damaged records count as 0 and never
    /// block a fresh login from replacing them.
    fn reserve_generation(&self) -> Result<u64> {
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
        let next = [keyring, fallback, Some(self.issued_generation())]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(0)
            + 1;
        private_write(&self.counter_path(), next.to_string().as_bytes())?;
        Ok(next)
    }

    /// The highest generation ever reserved (0 when unknown).
    fn issued_generation(&self) -> u64 {
        fs::read_to_string(self.counter_path())
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0)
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
        let fallback = self.read_fallback()?.and_then(|text| parse(text, "fallback file"));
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
        if damaged && keyring.is_none() && fallback.is_none() {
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
        let saved = SavedSession {
            origin: self.origin.clone(),
            user_id: account.user_id,
            token: b64::encode_url_safe(&account.secrets.token),
            master_key: account.secrets.master_key.clone(),
            secret_key: account.secrets.secret_key.clone(),
            recovery_key: ente_accounts::auth::recovery_key_from_mnemonic_or_hex(&account.recovery_key)?.to_vec(),
            generation: self.reserve_generation()?,
        };
        let text = Zeroizing::new(serde_json::to_string(&saved)?);
        let storage = self.store(&text)?;
        if storage == CredentialStorage::MemoryOnly {
            // Nothing was saved: an older credential for this endpoint, perhaps in a keyring
            // that is unreachable right now, must not resume at the next start either.
            self.mark_signed_out()?;
        } else {
            // Removed only after the new session is durable: a crash in between signs out.
            self.unmark_signed_out()?;
        }
        Ok((saved.to_session()?, storage))
    }

    /// One record per endpoint, like the keyring entry: cleaning up another endpoint's
    /// session in the same data directory never clears this endpoint's record.
    fn tombstone(&self) -> PathBuf {
        self.fallback
            .with_file_name(format!("signed-out-{}", hex(&self.origin)))
    }

    /// Durable record that a logout started; written before any credential is removed.
    pub fn mark_signed_out(&self) -> Result<()> {
        let path = self.tombstone();
        private_write(&path, b"")?;
        // Persist the rename itself. Windows has no directory fsync; NTFS journals the rename.
        #[cfg(unix)]
        if let Some(dir) = path.parent() {
            fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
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
        if let Some(entry) = &self.entry {
            // The previous fallback survives until its replacement is durable.
            match entry.set_password(text) {
                Ok(()) => {
                    if self.fallback.exists() {
                        fs::remove_file(&self.fallback)?;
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
    };
    vault.store(&serde_json::to_string(&saved)?)?;
    Ok(vault)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    #[test]
    fn private_fallback_roundtrip_endpoint_binding_and_clear() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = Vault::with_entry(None, dir.path(), "https://test.invalid", true);
        let saved = SavedSession {
            origin: vault.origin.clone(),
            user_id: 7,
            token: "test-token".into(),
            master_key: vec![1; 32],
            secret_key: vec![2; 32],
            recovery_key: vec![3; 32],
            generation: 0,
        };
        private_write(&vault.fallback, serde_json::to_string(&saved)?.as_bytes())?;
        let loaded = vault.load()?.unwrap();
        assert_eq!(loaded.user_id, 7);
        assert_eq!(loaded.master_key.as_bytes(), &[1; 32]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&vault.fallback)?.permissions().mode() & 0o777, 0o600);
        }
        // A record of another origin, copied over this origin's file, is still refused.
        let other = Vault::with_entry(None, dir.path(), "https://other.invalid", true);
        fs::copy(&vault.fallback, &other.fallback)?;
        assert!(other.load().is_err());
        fs::remove_file(&other.fallback)?;
        let staging = vault.fallback.with_extension("tmp");
        std::fs::write(&staging, b"interrupted plaintext session")?;
        vault.clear()?;
        assert!(vault.load()?.is_none());
        assert!(!staging.exists(), "clear left the fallback staging file");
        Ok(())
    }

    fn saved(user_id: i64, generation: u64) -> Result<String> {
        Ok(serde_json::to_string(&SavedSession {
            origin: "https://test.invalid".into(),
            user_id,
            token: "test-token".into(),
            master_key: vec![1; 32],
            secret_key: vec![2; 32],
            recovery_key: vec![3; 32],
            generation,
        })?)
    }

    #[test]
    fn stale_keyring_entry_does_not_shadow_newer_fallback_session() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let credential = keyring::mock::MockCredential::default();
        let vault = Vault::with_entry(
            Some(keyring::Entry::new_with_credential(Box::new(credential))),
            dir.path(),
            "https://test.invalid",
            true,
        );
        let mock = || {
            vault
                .entry
                .as_ref()
                .unwrap()
                .get_credential()
                .downcast_ref::<keyring::mock::MockCredential>()
                .unwrap()
        };
        assert_eq!(CredentialStorage::Keyring, vault.store(&saved(1, 10)?)?);
        // Keyring outage: account 2 is saved only to the fallback, account 1 stays in the keyring.
        mock().set_error(keyring::Error::PlatformFailure("outage".into()));
        assert_eq!(CredentialStorage::PlaintextFile, vault.store(&saved(2, 20)?)?);
        assert_eq!(vault.load()?.unwrap().user_id, 2);
        // A rejected keyring write keeps the last successful fallback.
        mock().set_error(keyring::Error::Invalid("entry".into(), "rejected".into()));
        assert!(vault.store(&saved(9, 25)?).is_err());
        assert_eq!(vault.load()?.unwrap().user_id, 2);
        // Keyring available again: the newer keyring save wins and the fallback is removed.
        assert_eq!(CredentialStorage::Keyring, vault.store(&saved(3, 30)?)?);
        assert!(!vault.fallback.exists());
        assert_eq!(vault.load()?.unwrap().user_id, 3);
        Ok(())
    }

    #[test]
    fn legacy_sessions_without_generation_prefer_the_fallback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let credential = keyring::mock::MockCredential::default();
        let vault = Vault::with_entry(
            Some(keyring::Entry::new_with_credential(Box::new(credential))),
            dir.path(),
            "https://test.invalid",
            true,
        );
        let legacy = |user_id: i64| -> Result<String> {
            let mut value: serde_json::Value = serde_json::from_str(&saved(user_id, 0)?)?;
            value.as_object_mut().unwrap().remove("generation");
            Ok(value.to_string())
        };
        // Pre-generation code left a fallback beside the keyring only after a keyring outage.
        vault.entry.as_ref().unwrap().set_password(&legacy(1)?)?;
        private_write(&vault.fallback, legacy(2)?.as_bytes())?;
        assert_eq!(vault.load()?.unwrap().user_id, 2);
        Ok(())
    }

    #[test]
    fn older_fallback_never_shadows_newer_keyring_save() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let credential = keyring::mock::MockCredential::default();
        let vault = Vault::with_entry(
            Some(keyring::Entry::new_with_credential(Box::new(credential))),
            dir.path(),
            "https://test.invalid",
            true,
        );
        assert_eq!(CredentialStorage::Keyring, vault.store(&saved(3, 30)?)?);
        // Even if removing the old fallback had failed, it cannot shadow the newer save.
        private_write(&vault.fallback, saved(2, 20)?.as_bytes())?;
        assert_eq!(vault.load()?.unwrap().user_id, 3);
        Ok(())
    }

    #[test]
    fn clock_step_back_does_not_resume_older_account() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let credential = keyring::mock::MockCredential::default();
        let vault = Vault::with_entry(
            Some(keyring::Entry::new_with_credential(Box::new(credential))),
            dir.path(),
            "https://test.invalid",
            true,
        );
        // Account 1 was saved by the previous build with a wall-clock stamp far in the
        // future relative to the next save (the clock later stepped backwards).
        let mut future: serde_json::Value = serde_json::from_str(&saved(1, 0)?)?;
        let object = future.as_object_mut().unwrap();
        object.remove("generation");
        object.insert("saved_at".into(), u64::MAX.into());
        vault.entry.as_ref().unwrap().set_password(&future.to_string())?;
        // That real-world record still resumes.
        assert_eq!(vault.load()?.unwrap().user_id, 1);
        // Keyring outage: account 2 lands in the fallback with a higher generation.
        let generation = vault.reserve_generation()?;
        assert_eq!(generation, 1);
        vault
            .entry
            .as_ref()
            .unwrap()
            .get_credential()
            .downcast_ref::<keyring::mock::MockCredential>()
            .unwrap()
            .set_error(keyring::Error::PlatformFailure("outage".into()));
        assert_eq!(CredentialStorage::PlaintextFile, vault.store(&saved(2, generation)?)?);
        assert_eq!(vault.load()?.unwrap().user_id, 2);
        // Keyring back: the next save outranks both, regardless of any timestamp.
        let generation = vault.reserve_generation()?;
        assert_eq!(generation, 2);
        assert_eq!(CredentialStorage::Keyring, vault.store(&saved(3, generation)?)?);
        assert_eq!(vault.load()?.unwrap().user_id, 3);
        Ok(())
    }

    fn mock_vault(dir: &Path) -> Vault {
        Vault::with_entry(
            Some(keyring::Entry::new_with_credential(Box::new(
                keyring::mock::MockCredential::default(),
            ))),
            dir,
            "https://test.invalid",
            true,
        )
    }

    fn fail_keyring_once(vault: &Vault) {
        vault
            .entry
            .as_ref()
            .unwrap()
            .get_credential()
            .downcast_ref::<keyring::mock::MockCredential>()
            .unwrap()
            .set_error(keyring::Error::PlatformFailure("outage".into()));
    }

    #[test]
    fn unreadable_keyring_at_login_does_not_resume_older_session_later() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = mock_vault(dir.path());
        assert_eq!(
            CredentialStorage::Keyring,
            vault.store(&saved(1, vault.reserve_generation()?)?)?
        );
        assert_eq!(
            CredentialStorage::Keyring,
            vault.store(&saved(2, vault.reserve_generation()?)?)?
        );
        // Outage during login: the keyring (generation 2) can be neither read nor written.
        fail_keyring_once(&vault);
        let generation = vault.reserve_generation()?;
        assert_eq!(generation, 3);
        fail_keyring_once(&vault);
        assert_eq!(CredentialStorage::PlaintextFile, vault.store(&saved(3, generation)?)?);
        // Keyring readable again with its older record: the newest login still wins.
        assert_eq!(vault.load()?.unwrap().user_id, 3);
        Ok(())
    }

    #[test]
    fn damaged_record_in_one_backend_does_not_hide_valid_session_in_other() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = mock_vault(dir.path());
        vault.entry.as_ref().unwrap().set_password("{damaged")?;
        private_write(&vault.fallback, saved(5, 5)?.as_bytes())?;
        assert_eq!(vault.load()?.unwrap().user_id, 5);
        vault.entry.as_ref().unwrap().set_password(&saved(6, 6)?)?;
        private_write(&vault.fallback, b"not json")?;
        assert_eq!(vault.load()?.unwrap().user_id, 6);
        Ok(())
    }

    #[test]
    fn generation_survives_a_record_with_unexpected_secret_fields() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = mock_vault(dir.path());
        // A record a newer build wrote with fields this build does not know still yields its
        // generation, even though it is not a valid SavedSession here.
        let mut future: serde_json::Value = serde_json::from_str(&saved(1, 41)?)?;
        future.as_object_mut().unwrap().remove("token");
        vault.entry.as_ref().unwrap().set_password(&future.to_string())?;
        assert_eq!(vault.reserve_generation()?, 42);
        Ok(())
    }

    #[test]
    fn unfinished_logout_never_resumes_and_a_new_login_clears_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = mock_vault(dir.path());
        assert_eq!(
            CredentialStorage::Keyring,
            vault.store(&saved(1, vault.reserve_generation()?)?)?
        );
        vault.mark_signed_out()?;
        // The keyring delete failed (or the process died) after the record was written.
        fail_keyring_once(&vault);
        assert!(vault.clear().is_err());
        assert!(vault.signed_out());
        assert!(vault.load()?.is_none(), "surviving credential resumed after logout");
        // Retrying finishes the cleanup; the record goes only when the caller says so.
        vault.clear()?;
        vault.unmark_signed_out()?;
        assert!(!vault.signed_out());
        assert!(vault.load()?.is_none());
        Ok(())
    }

    #[test]
    fn another_endpoints_cleanup_never_clears_this_endpoints_sign_out_record() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = mock_vault(dir.path());
        let b = Vault::with_entry(None, dir.path(), "https://other.invalid", true);
        a.mark_signed_out()?;
        assert!(!b.signed_out());
        b.mark_signed_out()?;
        b.unmark_signed_out()?;
        assert!(a.signed_out(), "endpoint B removed endpoint A's record");
        Ok(())
    }

    #[test]
    fn concurrent_writes_of_one_destination_use_separate_staging_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("33.jpg");
        let writers: Vec<_> = (0..8u8)
            .map(|i| {
                let path = path.clone();
                std::thread::Builder::new()
                    .name(format!("writer-{i}"))
                    .spawn(move || private_write(&path, &[i; 4096]))
            })
            .collect();
        for writer in writers {
            writer?.join().expect("writer panicked")?;
        }
        let bytes = fs::read(&path)?;
        assert_eq!(bytes.len(), 4096);
        assert!(
            bytes.iter().all(|b| *b == bytes[0]),
            "a torn or mixed write was renamed into place"
        );
        assert_eq!(fs::read_dir(dir.path())?.count(), 1, "a staging file was left behind");
        Ok(())
    }

    #[test]
    fn damaged_saved_session_does_not_block_fresh_login() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = mock_vault(dir.path());
        vault.entry.as_ref().unwrap().set_password("{damaged")?;
        private_write(&vault.fallback, b"not json")?;
        assert!(vault.load().is_err());
        assert_eq!(
            CredentialStorage::Keyring,
            vault.store(&saved(4, vault.reserve_generation()?)?)?
        );
        assert_eq!(vault.load()?.unwrap().user_id, 4);
        Ok(())
    }

    #[test]
    fn without_keyring_or_opt_in_the_session_stays_in_memory_and_never_resumes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = Vault::with_entry(None, dir.path(), "https://test.invalid", false);
        // An older plaintext record from when the user had opted in.
        private_write(&vault.fallback, saved(1, 1)?.as_bytes())?;
        assert!(vault.load()?.is_none(), "opted-out vault read the plaintext file");
        assert_eq!(vault.store(&saved(2, 2)?)?, CredentialStorage::MemoryOnly);
        assert_eq!(
            fs::read_to_string(&vault.fallback)?,
            saved(1, 1)?,
            "memory-only save wrote plaintext"
        );
        // `save` marks memory-only sessions signed out, so nothing older resumes later.
        vault.mark_signed_out()?;
        let opted_in = Vault::with_entry(None, dir.path(), "https://test.invalid", true);
        assert!(opted_in.load()?.is_none());
        // Logout removes the plaintext file even when the fallback is off.
        vault.clear()?;
        assert!(!vault.fallback.exists());
        Ok(())
    }

    #[test]
    fn older_fallback_is_not_resumed_while_a_newer_keyring_save_is_unreadable() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = mock_vault(dir.path());
        // Keyring outage at the first login: account 1 lands in the fallback.
        fail_keyring_once(&vault);
        let first = vault.reserve_generation()?;
        fail_keyring_once(&vault);
        assert_eq!(vault.store(&saved(1, first)?)?, CredentialStorage::PlaintextFile);
        // Account 2 is saved to the keyring, but removing the older fallback failed.
        let fallback = fs::read(&vault.fallback)?;
        assert_eq!(
            vault.store(&saved(2, vault.reserve_generation()?)?)?,
            CredentialStorage::Keyring
        );
        private_write(&vault.fallback, &fallback)?;
        // The keyring is unreadable at the next start: account 1 must not come back.
        fail_keyring_once(&vault);
        assert!(vault.load()?.is_none(), "older account resumed");
        assert_eq!(vault.load()?.unwrap().user_id, 2);
        Ok(())
    }

    #[test]
    fn another_endpoints_save_never_makes_this_endpoints_fallback_stale() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = Vault::with_entry(None, dir.path(), "https://test.invalid", true);
        let b = Vault::with_entry(None, dir.path(), "https://other.invalid", true);
        let record = |origin: &str, user_id: i64, generation: u64| -> Result<String> {
            let mut value: serde_json::Value = serde_json::from_str(&saved(user_id, generation)?)?;
            value["origin"] = origin.into();
            Ok(value.to_string())
        };
        a.store(&record("https://test.invalid", 1, a.reserve_generation()?)?)?;
        b.store(&record("https://other.invalid", 2, b.reserve_generation()?)?)?;
        b.store(&record("https://other.invalid", 2, b.reserve_generation()?)?)?;
        assert_eq!(a.load()?.context("endpoint A's session looked stale")?.user_id, 1);
        assert_eq!(b.load()?.unwrap().user_id, 2);
        Ok(())
    }

    #[test]
    fn fallback_files_are_per_origin() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = Vault::with_entry(None, dir.path(), "https://test.invalid", true);
        let b = Vault::with_entry(None, dir.path(), "https://other.invalid", true);
        let record = |origin: &str, user_id: i64| -> Result<String> {
            let mut value: serde_json::Value = serde_json::from_str(&saved(user_id, 1)?)?;
            value["origin"] = origin.into();
            Ok(value.to_string())
        };
        a.store(&record("https://test.invalid", 1)?)?;
        b.store(&record("https://other.invalid", 2)?)?;
        assert_eq!(a.load()?.unwrap().user_id, 1);
        b.clear()?;
        assert_eq!(
            a.load()?.unwrap().user_id,
            1,
            "endpoint B's logout removed endpoint A's session"
        );
        assert!(b.load()?.is_none());
        Ok(())
    }
}
