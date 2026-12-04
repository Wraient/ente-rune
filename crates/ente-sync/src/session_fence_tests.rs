//! A login over a fenced profile finishes the file cleanup the previous logout or failed
//! save owed before it writes a credential (CodeRabbit reviews 6187962933 and 6189309749).

use super::support::WriteFailingCredential;
use super::*;

#[test]
fn fenced_save_sweeps_the_previous_files_and_clears_the_fence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    // Files a previous account left behind: its plaintext session and interrupted writes
    // for the session and the fence. The exact paths are asserted below, not the predicate.
    let session_staging = vault.fallback.with_extension("tmp");
    let fence_staging = vault.tombstone().with_extension("tmp");
    private_write(&vault.fallback, saved(9, 5)?.as_bytes())?;
    private_write(&session_staging, b"previous plaintext key")?;
    private_write(&fence_staging, b"previous key")?;
    let unrelated = dir.path().join("notes.tmp");
    std::fs::write(&unrelated, b"not ours")?;
    vault.mark_signed_out(FenceReason::UnconfirmedSave)?;
    let (client, storage) = vault.save(&test_account(1))?;
    assert_eq!(client.user_id, 1);
    assert_eq!(storage, CredentialStorage::Keyring);
    assert!(!vault.signed_out(), "the commit point left the fence");
    assert_eq!(vault.load()?.unwrap().user_id, 1);
    assert!(
        !session_staging.exists(),
        "the plaintext staging file survived the login"
    );
    assert!(!fence_staging.exists(), "the sign-out staging file survived the login");
    assert!(unrelated.exists(), "the sweep removed an unrelated file");
    let tmp_leftovers: Vec<_> = fs::read_dir(dir.path())?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp") && name != "notes.tmp")
        .collect();
    assert!(tmp_leftovers.is_empty(), "a .tmp file survived: {tmp_leftovers:?}");
    assert!(!vault.fallback.exists(), "the previous plaintext session survived");
    Ok(())
}

#[test]
fn a_failed_file_cleanup_on_a_fenced_save_writes_no_credential() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    vault.mark_signed_out(FenceReason::Logout)?;
    vault.fail_next(Fault::FallbackRemove);
    assert!(vault.save(&test_account(1)).is_err());
    assert!(vault.signed_out(), "the failed save removed the fence");
    assert_eq!(
        vault.fence_reason(),
        FenceReason::Logout,
        "the failed save downgraded the logout fence"
    );
    assert!(
        matches!(
            vault.entry.as_ref().unwrap().get_password(),
            Err(keyring::Error::NoEntry)
        ),
        "a failed file cleanup still wrote a credential"
    );
    assert!(vault.load()?.is_none());
    Ok(())
}

#[test]
fn a_fenced_save_never_retries_a_failing_keyring_delete() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // The mock rejects deletes but accepts reads and writes, like a keyring that cannot
    // remove this entry. A full `clear` would fail here and block the login; `set_password`
    // overwrites the one per-endpoint entry instead.
    let vault = delete_failing_vault(dir.path(), AfterSet::None);
    vault.mark_signed_out(FenceReason::UnconfirmedSave)?;
    let (client, storage) = vault.save(&test_account(1))?;
    assert_eq!(client.user_id, 1);
    assert_eq!(storage, CredentialStorage::Keyring);
    assert!(!vault.signed_out());
    assert_eq!(vault.load()?.unwrap().user_id, 1);
    Ok(())
}

#[test]
fn fence_reason_reads_empty_or_unknown_as_logout() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    vault.mark_signed_out(FenceReason::Logout)?;
    assert_eq!(fs::read(vault.tombstone())?, b"");
    assert_eq!(vault.fence_reason(), FenceReason::Logout);
    private_write(&vault.tombstone(), b"save")?;
    assert_eq!(vault.fence_reason(), FenceReason::UnconfirmedSave);
    private_write(&vault.tombstone(), b"other")?;
    assert_eq!(vault.fence_reason(), FenceReason::Logout);
    Ok(())
}

#[cfg(unix)]
#[test]
fn staging_removal_is_parent_synced() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    let staging = vault.fallback.with_extension("tmp");
    private_write(&staging, b"staged key")?;
    let _ = super::super::take_parent_syncs();
    vault.clear_files()?;
    assert!(
        super::super::take_parent_syncs().contains(&staging),
        "staging removal was not made durable"
    );
    assert!(!staging.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_staging_sweep_retry_syncs_even_with_nothing_to_remove() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    let staging = vault.fallback.with_extension("tmp");
    private_write(&staging, b"staged key")?;
    vault.fail_next(Fault::SweepSync);
    assert!(vault.clear_files().is_err());
    assert!(!staging.exists());
    let _ = take_parent_syncs();
    vault.clear_files()?;
    assert!(
        take_parent_syncs().contains(&vault.fallback),
        "a retry with nothing to remove did not sync the parent"
    );
    Ok(())
}

#[test]
fn a_post_unlink_sync_failure_restores_the_fence_and_never_resumes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    // The credential and the unlink happen; only the fence's parent sync fails.
    vault.fail_next(Fault::FenceSync);
    assert!(vault.save(&test_account(1)).is_err());
    assert!(vault.signed_out(), "a delivered save error lost the fence");
    assert_eq!(vault.fence_reason(), FenceReason::UnconfirmedSave);
    assert!(vault.entry.as_ref().unwrap().get_password().is_ok());
    let restarted = Vault::with_entry(vault.entry, dir.path(), "https://test.invalid", true);
    assert!(restarted.load()?.is_none(), "a delivered save error resumed");
    Ok(())
}

#[test]
fn a_post_unlink_sync_and_fence_restore_failure_is_reported() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    // A pre-existing fence keeps the save's initial mark out of the FenceWrite fault.
    vault.mark_signed_out(FenceReason::UnconfirmedSave)?;
    vault.fail_next(Fault::FenceSync);
    vault.fail_next(Fault::FenceWrite);
    let error = vault
        .save(&test_account(1))
        .err()
        .expect("save succeeded through the double fault")
        .to_string();
    assert!(error.contains("restoring it failed"), "{error}");
    // Residual double fault: the unlink landed and the fence could not be restored.
    assert!(!vault.signed_out());
    Ok(())
}

#[test]
fn a_failed_save_keeps_the_explicit_logout_fence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    vault.mark_signed_out(FenceReason::Logout)?;
    vault.fail_next(Fault::FenceClear);
    assert!(vault.save(&test_account(1)).is_err());
    assert_eq!(
        vault.fence_reason(),
        FenceReason::Logout,
        "a failed save downgraded an explicit logout fence"
    );
    assert!(vault.load()?.is_none());
    Ok(())
}

#[test]
fn a_successful_save_removes_a_logout_fence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    vault.mark_signed_out(FenceReason::Logout)?;
    let (client, storage) = vault.save(&test_account(1))?;
    assert_eq!(client.user_id, 1);
    assert_eq!(storage, CredentialStorage::Keyring);
    assert!(!vault.signed_out(), "the successful save kept the logout fence");
    assert_eq!(vault.load()?.unwrap().user_id, 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_sweep_retry_syncs_even_with_nothing_to_remove() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    let staging = vault.fallback.with_extension("tmp");
    private_write(&staging, b"staged key")?;
    vault.fail_next(Fault::SweepSync);
    assert!(vault.clear_files().is_err());
    assert!(!staging.exists());
    let _ = super::super::take_parent_syncs();
    vault.clear_files()?;
    assert!(
        super::super::take_parent_syncs().contains(&vault.fallback),
        "the retry sweep did not sync the parent directory"
    );
    Ok(())
}

fn write_failing_vault(dir: &Path, delete_fails: bool) -> Vault {
    Vault::with_entry(
        Some(keyring::Entry::new_with_credential(Box::new(WriteFailingCredential {
            delete_fails,
            ..Default::default()
        }))),
        dir,
        "https://test.invalid",
        true,
    )
}

fn write_failing_mock(vault: &Vault) -> &WriteFailingCredential {
    vault
        .entry
        .as_ref()
        .unwrap()
        .get_credential()
        .downcast_ref::<WriteFailingCredential>()
        .unwrap()
}

#[test]
fn a_fenced_fallback_login_deletes_the_prior_keyring_entry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = write_failing_vault(dir.path(), false);
    write_failing_mock(&vault).seed(b"previous-account-key")?;
    vault.mark_signed_out(FenceReason::Logout)?;
    let (client, storage) = vault.save(&test_account(1))?;
    assert_eq!(client.user_id, 1);
    assert_eq!(storage, CredentialStorage::PlaintextFile);
    assert!(vault.fallback.exists(), "the fallback was not written");
    assert!(!vault.signed_out(), "the commit point left the fence");
    assert!(
        matches!(
            vault.entry.as_ref().unwrap().get_password(),
            Err(keyring::Error::NoEntry)
        ),
        "the previous keyring credential survived the fallback commit"
    );
    assert_eq!(vault.load()?.unwrap().user_id, 1);
    Ok(())
}

#[test]
fn a_fenced_fallback_login_keeps_the_fence_when_the_keyring_delete_fails() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = write_failing_vault(dir.path(), true);
    write_failing_mock(&vault).seed(b"previous-account-key")?;
    vault.mark_signed_out(FenceReason::Logout)?;
    assert!(vault.save(&test_account(1)).is_err());
    assert!(
        !vault.fallback.exists(),
        "a failed keyring delete still wrote the fallback"
    );
    assert_eq!(vault.fence_reason(), FenceReason::Logout);
    assert!(vault.entry.as_ref().unwrap().get_password().is_ok());
    Ok(())
}
