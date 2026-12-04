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
        epoch: None,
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
    let fence_staging = vault.tombstone().with_extension("tmp");
    std::fs::write(&fence_staging, b"interrupted sign-out record")?;
    let unrelated = dir.path().join("keep.txt");
    std::fs::write(&unrelated, b"not ours")?;
    vault.clear()?;
    assert!(vault.load()?.is_none());
    assert!(!staging.exists(), "clear left the fallback staging file");
    assert!(!fence_staging.exists(), "clear left the sign-out staging file");
    assert!(unrelated.exists(), "clear removed a file it does not own");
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
        epoch: None,
    })?)
}

/// A record issued under `epoch`: what `reserve_generation` hands out must be stored.
fn saved_with_epoch(user_id: i64, generation: u64, epoch: &str) -> Result<String> {
    let mut value: serde_json::Value = serde_json::from_str(&saved(user_id, generation)?)?;
    value["epoch"] = epoch.into();
    Ok(value.to_string())
}

/// A power-loss harness is out of reach; this pins that every save-path rename and unlink
/// reaches the parent-directory fsync, and that a missing fence is a no-op.
#[cfg(unix)]
#[test]
fn save_path_directory_entries_are_synced_after_rename_and_unlink() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = Vault::with_entry(None, dir.path(), "https://test.invalid", true);
    let _ = take_parent_syncs();
    assert_eq!(vault.store(&saved(1, 1)?)?, CredentialStorage::PlaintextFile);
    let synced = take_parent_syncs();
    assert!(
        synced.contains(&vault.fallback),
        "fallback rename was not made durable: {synced:?}"
    );
    assert_eq!(
        synced.iter().filter(|path| **path == vault.tombstone()).count(),
        2,
        "the fence write and its removal were not both made durable: {synced:?}"
    );
    // A commit-point removal with no fence is already the wanted state.
    vault.unmark_signed_out(FenceReason::Logout)?;
    assert!(
        take_parent_syncs().is_empty(),
        "NotFound unlink still opened the parent"
    );
    Ok(())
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
    // A rejected keyring write fences the last successful fallback.
    mock().set_error(keyring::Error::Invalid("entry".into(), "rejected".into()));
    assert!(vault.store(&saved(9, 25)?).is_err());
    assert!(vault.load()?.is_none());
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
    let (epoch, generation) = vault.reserve_generation()?;
    assert_eq!(generation, 1);
    vault
        .entry
        .as_ref()
        .unwrap()
        .get_credential()
        .downcast_ref::<keyring::mock::MockCredential>()
        .unwrap()
        .set_error(keyring::Error::PlatformFailure("outage".into()));
    assert_eq!(
        CredentialStorage::PlaintextFile,
        vault.store(&saved_with_epoch(2, generation, &epoch)?)?
    );
    assert_eq!(vault.load()?.unwrap().user_id, 2);
    // Keyring back: the next save outranks both, regardless of any timestamp.
    let (epoch, generation) = vault.reserve_generation()?;
    assert_eq!(generation, 2);
    assert_eq!(
        CredentialStorage::Keyring,
        vault.store(&saved_with_epoch(3, generation, &epoch)?)?
    );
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
    let (epoch, generation) = vault.reserve_generation()?;
    assert_eq!(
        CredentialStorage::Keyring,
        vault.store(&saved_with_epoch(1, generation, &epoch)?)?
    );
    let (epoch, generation) = vault.reserve_generation()?;
    assert_eq!(
        CredentialStorage::Keyring,
        vault.store(&saved_with_epoch(2, generation, &epoch)?)?
    );
    // Outage during login: the keyring (generation 2) can be neither read nor written.
    fail_keyring_once(&vault);
    let (epoch, generation) = vault.reserve_generation()?;
    assert_eq!(generation, 3);
    fail_keyring_once(&vault);
    assert_eq!(
        CredentialStorage::PlaintextFile,
        vault.store(&saved_with_epoch(3, generation, &epoch)?)?
    );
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
    assert_eq!(vault.reserve_generation()?.1, 42);
    Ok(())
}

#[test]
fn unfinished_logout_never_resumes_and_a_new_login_clears_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    let (epoch, generation) = vault.reserve_generation()?;
    assert_eq!(
        CredentialStorage::Keyring,
        vault.store(&saved_with_epoch(1, generation, &epoch)?)?
    );
    vault.mark_signed_out(FenceReason::Logout)?;
    // The keyring delete failed (or the process died) after the record was written.
    fail_keyring_once(&vault);
    assert!(vault.clear().is_err());
    assert!(vault.signed_out());
    assert!(vault.load()?.is_none(), "surviving credential resumed after logout");
    // Retrying finishes the cleanup; the record goes only when the caller says so.
    vault.clear()?;
    vault.unmark_signed_out(FenceReason::Logout)?;
    assert!(!vault.signed_out());
    assert!(vault.load()?.is_none());
    Ok(())
}

#[test]
fn another_endpoints_cleanup_never_clears_this_endpoints_sign_out_record() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let a = mock_vault(dir.path());
    let b = Vault::with_entry(None, dir.path(), "https://other.invalid", true);
    a.mark_signed_out(FenceReason::Logout)?;
    assert!(!b.signed_out());
    b.mark_signed_out(FenceReason::Logout)?;
    b.unmark_signed_out(FenceReason::Logout)?;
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
        // 4 KiB private writes finish immediately; the join is bounded by the
        // filesystem, and a panic is reported as a test error, never unwrapped.
        writer
            .map_err(|e| anyhow::anyhow!("writer spawn failed: {e}"))?
            .join()
            .map_err(|_| anyhow::anyhow!("writer panicked"))??;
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
    let (epoch, generation) = vault.reserve_generation()?;
    assert_eq!(
        CredentialStorage::Keyring,
        vault.store(&saved_with_epoch(4, generation, &epoch)?)?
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
    assert!(!vault.fallback.exists(), "superseded plaintext session left on disk");
    // `save` fences a memory-only session as an unconfirmed save, so nothing older resumes.
    vault.mark_signed_out(FenceReason::UnconfirmedSave)?;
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
    let (epoch, first) = vault.reserve_generation()?;
    fail_keyring_once(&vault);
    assert_eq!(
        vault.store(&saved_with_epoch(1, first, &epoch)?)?,
        CredentialStorage::PlaintextFile
    );
    // Account 2 is saved to the keyring, but removing the older fallback failed.
    let fallback = fs::read(&vault.fallback)?;
    let (epoch, generation) = vault.reserve_generation()?;
    assert_eq!(
        vault.store(&saved_with_epoch(2, generation, &epoch)?)?,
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
    let record = |origin: &str, user_id: i64, generation: u64, epoch: &str| -> Result<String> {
        let mut value: serde_json::Value = serde_json::from_str(&saved(user_id, generation)?)?;
        value["origin"] = origin.into();
        value["epoch"] = epoch.into();
        Ok(value.to_string())
    };
    let (epoch, generation) = a.reserve_generation()?;
    a.store(&record("https://test.invalid", 1, generation, &epoch)?)?;
    let (epoch, generation) = b.reserve_generation()?;
    b.store(&record("https://other.invalid", 2, generation, &epoch)?)?;
    let (epoch, generation) = b.reserve_generation()?;
    b.store(&record("https://other.invalid", 2, generation, &epoch)?)?;
    assert_eq!(a.load()?.context("endpoint A's session looked stale")?.user_id, 1);
    assert_eq!(b.load()?.unwrap().user_id, 2);
    Ok(())
}

#[test]
fn keyring_save_older_than_a_now_disabled_fallback_save_does_not_resume() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    let (epoch, generation) = vault.reserve_generation()?;
    assert_eq!(
        vault.store(&saved_with_epoch(1, generation, &epoch)?)?,
        CredentialStorage::Keyring
    );
    // Keyring outage: account 2 is saved only to the (opted-in) fallback.
    fail_keyring_once(&vault);
    let (epoch, generation) = vault.reserve_generation()?;
    fail_keyring_once(&vault);
    assert_eq!(
        vault.store(&saved_with_epoch(2, generation, &epoch)?)?,
        CredentialStorage::PlaintextFile
    );
    // The user turns the fallback off; account 1 in the keyring is older than the newest save.
    let opted_out = Vault {
        allow_fallback: false,
        ..mock_vault(dir.path())
    };
    opted_out.entry.as_ref().unwrap().set_password(&saved(1, 1)?)?;
    assert!(opted_out.load()?.is_none(), "superseded account resumed");
    Ok(())
}

#[test]
fn every_spelling_of_a_profile_names_one_keyring_entry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("profile");
    fs::create_dir(&profile)?;
    let dotted = dir.path().join("profile").join("..").join("profile");
    let canonical = identity(&profile, "https://test.invalid")?;
    assert_eq!(identity(&dotted, "https://test.invalid")?, canonical);
    #[cfg(unix)]
    {
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&profile, &link)?;
        assert_eq!(identity(&link, "https://test.invalid")?, canonical);
    }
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

#[test]
fn keyring_save_is_rolled_back_when_the_old_fallback_cannot_be_removed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    // A non-empty directory where the fallback file is makes its removal fail.
    fs::create_dir(&vault.fallback)?;
    fs::write(vault.fallback.join("x"), b"")?;
    let (epoch, generation) = vault.reserve_generation()?;
    assert!(vault.store(&saved_with_epoch(1, generation, &epoch)?).is_err());
    assert!(
        matches!(
            vault.entry.as_ref().unwrap().get_password(),
            Err(keyring::Error::NoEntry)
        ),
        "a failed save left its credential in the keyring"
    );
    Ok(())
}

#[path = "session_test_support.rs"]
mod support;
use support::{AfterSet, DeleteFailingCredential, delete_failing_vault, test_account};

#[test]
fn failed_save_with_failed_rollback_never_resumes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = delete_failing_vault(dir.path(), AfterSet::None);
    // A previous fallback exists, so its removal is attempted; the fault makes that fail
    // deterministically (permission bits are bypassed by root/CAP_DAC_OVERRIDE) and the
    // mock rejects the keyring rollback delete.
    private_write(&vault.fallback, saved(9, 1)?.as_bytes())?;
    vault.fail_next(Fault::FallbackRemove);
    let (epoch, generation) = vault.reserve_generation()?;
    assert!(vault.store(&saved_with_epoch(1, generation, &epoch)?).is_err());
    assert!(
        vault.signed_out(),
        "double failure left no sign-out record; the failed save could resume"
    );
    assert!(vault.load()?.is_none(), "a save the UI saw fail resumed");
    // The new keyring record survived the failed rollback; only the fence blocks it.
    assert!(vault.entry.as_ref().unwrap().get_password().is_ok());
    let restarted = Vault::with_entry(vault.entry, dir.path(), "https://test.invalid", true);
    assert!(restarted.load()?.is_none(), "a save the UI saw fail resumed");
    Ok(())
}

#[test]
fn failed_fence_clear_after_keyring_write_never_resumes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    // The keyring record is written, then the commit-point fence removal fails.
    vault.fail_next(Fault::FenceClear);
    assert!(vault.save(&test_account(1)).is_err());
    assert!(vault.entry.as_ref().unwrap().get_password().is_ok());
    assert!(vault.signed_out(), "the failed fence clear removed the fence");
    assert_eq!(vault.fence_reason(), FenceReason::UnconfirmedSave);
    let restarted = Vault::with_entry(vault.entry, dir.path(), "https://test.invalid", true);
    assert!(restarted.load()?.is_none(), "failed fence clear resumed");
    Ok(())
}

#[test]
fn panic_after_keyring_write_never_resumes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = Vault::with_entry(
        Some(keyring::Entry::new_with_credential(Box::new(DeleteFailingCredential {
            after_set: AfterSet::Panic,
            ..Default::default()
        }))),
        dir.path(),
        "https://test.invalid",
        true,
    );
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vault.save(&test_account(1))));
    assert!(result.is_err(), "injected panic did not fire");
    assert!(vault.entry.as_ref().unwrap().get_password().is_ok());
    let restarted = Vault::with_entry(vault.entry, dir.path(), "https://test.invalid", true);
    assert!(restarted.load()?.is_none(), "panicking save resumed");
    Ok(())
}

#[test]
fn failed_initial_fence_write_never_writes_credentials() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    vault.fail_next(Fault::FenceWrite);
    assert!(vault.save(&test_account(1)).is_err());
    assert!(matches!(
        vault.entry.as_ref().unwrap().get_password(),
        Err(keyring::Error::NoEntry)
    ));
    Ok(())
}

#[test]
fn invalid_client_is_rejected_before_credential_write() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    let mut account = test_account(1);
    account.secrets.master_key.clear();
    assert!(vault.save(&account).is_err());
    assert!(matches!(
        vault.entry.as_ref().unwrap().get_password(),
        Err(keyring::Error::NoEntry)
    ));
    Ok(())
}

#[test]
fn newer_unrestorable_record_does_not_resurrect_another_account() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    // A newer keyring record with truncated keys deserializes but cannot be restored.
    let mut bad: serde_json::Value = serde_json::from_str(&saved(9, 30)?)?;
    bad["master_key"] = vec![1; 31].into();
    vault.entry.as_ref().unwrap().set_password(&bad.to_string())?;
    // An older record for another account is never resurrected by that failure.
    private_write(&vault.fallback, saved(2, 20)?.as_bytes())?;
    assert!(vault.load().is_err(), "superseded account resumed");
    // The same account in the older record still recovers (a keyring-outage copy).
    private_write(&vault.fallback, saved(9, 20)?.as_bytes())?;
    assert_eq!(vault.load()?.unwrap().user_id, 9);
    // With nothing usable the failure stays loud instead of silently signing out.
    private_write(&vault.fallback, b"not json")?;
    assert!(vault.load().is_err());
    Ok(())
}

#[test]
fn corrupt_issued_counter_fails_closed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    vault.entry.as_ref().unwrap().set_password(&saved(1, 1)?)?;
    // Garbage where the counter should be: with no trustworthy floor, nothing resumes.
    private_write(&vault.counter_path(), b"not-a-number")?;
    assert!(vault.load().is_err());
    Ok(())
}

#[test]
fn corrupt_counter_blocks_resume_but_not_a_fresh_login() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    vault.entry.as_ref().unwrap().set_password(&saved(1, 1)?)?;
    private_write(&vault.counter_path(), b"not-a-number")?;
    assert!(vault.load().is_err());
    // A fresh login after a successful server authentication repairs the counter with a
    // fresh epoch, and the new session resumes afterwards.
    let (client, storage) = vault.save(&test_account(2))?;
    assert_eq!(client.user_id, 2);
    assert_eq!(storage, CredentialStorage::Keyring);
    let counter: serde_json::Value = serde_json::from_str(&fs::read_to_string(vault.counter_path())?)?;
    assert_eq!(counter["generation"], 2);
    assert_eq!(counter["epoch"].as_str().map(str::len), Some(32));
    assert_eq!(vault.load()?.unwrap().user_id, 2);
    Ok(())
}

#[test]
fn legacy_counter_and_records_migrate_on_next_login() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    // Pre-epoch layout: a bare-number counter and epoch-less records in both backends.
    private_write(&vault.counter_path(), b"5")?;
    vault.entry.as_ref().unwrap().set_password(&saved(1, 5)?)?;
    private_write(&vault.fallback, saved(2, 6)?.as_bytes())?;
    // Newest-first across backends still works without epochs on either side.
    assert_eq!(vault.load()?.unwrap().user_id, 2);
    // The next successful login upgrades the counter: the new record carries the fresh
    // epoch and resumes, while the legacy records can never resume again.
    let (client, _) = vault.save(&test_account(3))?;
    assert_eq!(client.user_id, 3);
    let counter: serde_json::Value = serde_json::from_str(&fs::read_to_string(vault.counter_path())?)?;
    assert_eq!(counter["epoch"].as_str().map(str::len), Some(32));
    assert_eq!(vault.load()?.unwrap().user_id, 3);
    // A leftover legacy record, even with a higher generation, can never resume again.
    private_write(&vault.fallback, saved(9, 99)?.as_bytes())?;
    assert_eq!(vault.load()?.unwrap().user_id, 3);
    Ok(())
}

#[test]
fn repair_outranks_a_keyring_record_hidden_during_save() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    // Account A in the keyring, but the keyring is unreadable while B logs in.
    vault.entry.as_ref().unwrap().set_password(&saved(1, 7)?)?;
    private_write(&vault.counter_path(), b"not-a-number")?;
    fail_keyring_once(&vault);
    let (epoch, generation) = vault.reserve_generation()?;
    fail_keyring_once(&vault);
    assert_eq!(
        vault.store(&saved_with_epoch(2, generation, &epoch)?)?,
        CredentialStorage::PlaintextFile,
        "B should land in the fallback while the keyring is out"
    );
    // Restart with the keyring readable again: B resumes, A never does, although A
    // outranks anything the repair could have computed from readable records alone.
    assert_eq!(vault.load()?.unwrap().user_id, 2);
    Ok(())
}

#[test]
fn unreadable_issued_counter_fails_closed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    vault.entry.as_ref().unwrap().set_password(&saved(1, 1)?)?;
    // The counter exists but cannot be read: with no trustworthy floor, nothing resumes.
    fs::create_dir(vault.counter_path())?;
    assert!(vault.load().is_err());
    // And a fresh login cannot issue a generation either: the save fails loudly.
    assert!(vault.save(&test_account(2)).is_err());
    Ok(())
}

#[test]
fn superseded_session_below_the_issued_floor_never_resumes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    // Previous account in the keyring, newer account in the fallback with damaged keys.
    vault.entry.as_ref().unwrap().set_password(&saved(1, 20)?)?;
    let mut bad: serde_json::Value = serde_json::from_str(&saved(2, 30)?)?;
    bad["master_key"] = vec![1; 31].into();
    private_write(&vault.fallback, bad.to_string().as_bytes())?;
    // The counter saw generation 30 issued: account 1 is superseded either way.
    private_write(&vault.counter_path(), b"30")?;
    assert!(vault.load().is_err(), "superseded account resumed");
    Ok(())
}

#[test]
fn undecodable_fallback_does_not_hide_keyring_session() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    vault.entry.as_ref().unwrap().set_password(&saved(6, 6)?)?;
    fs::write(&vault.fallback, b"\xff\xfe not utf-8")?;
    assert_eq!(vault.load()?.unwrap().user_id, 6);
    Ok(())
}

#[test]
fn utf8_identity_is_unchanged_and_other_paths_never_collide() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("profile");
    fs::create_dir(&profile)?;
    let canonical = profile.canonicalize()?;
    assert_eq!(
        identity(&profile, "https://test.invalid")?,
        format!("https://test.invalid:{}", canonical.display())
    );
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        // Both names render as the same replacement character under a lossy display.
        let a = dir.path().join(std::ffi::OsStr::from_bytes(b"p\xff"));
        let b = dir.path().join(std::ffi::OsStr::from_bytes(b"p\xfe"));
        fs::create_dir(&a)?;
        fs::create_dir(&b)?;
        let (a, b) = (identity(&a, "o")?, identity(&b, "o")?);
        assert_ne!(a, b);
        assert!(a.starts_with("o:raw:") && a.ends_with("ff"), "{a}");
    }
    Ok(())
}

#[test]
fn load_with_backend_reports_the_winning_backend() -> Result<()> {
    // reason: resume reports this backend in `Event::SessionStorage` right after
    // `Event::AuthChanged(SignedIn)`; the UI ignores a pre-sign-in storage event, so
    // the value must name the record that actually resumed.
    let dir = tempfile::tempdir()?;
    let fallback = Vault::with_entry(None, dir.path(), "https://test.invalid", true);
    private_write(&fallback.fallback, saved(7, 10)?.as_bytes())?;
    let (client, backend) = fallback.load_with_backend()?.unwrap();
    assert_eq!(client.user_id, 7);
    assert_eq!(backend, CredentialStorage::PlaintextFile);

    let credential = keyring::mock::MockCredential::default();
    let vault = Vault::with_entry(
        Some(keyring::Entry::new_with_credential(Box::new(credential))),
        dir.path(),
        "https://test.invalid",
        true,
    );
    vault.store(&saved(8, 10)?)?;
    let (client, backend) = vault.load_with_backend()?.unwrap();
    assert_eq!(client.user_id, 8);
    assert_eq!(backend, CredentialStorage::Keyring);
    Ok(())
}

#[path = "session_fence_tests.rs"]
mod fence_tests;
