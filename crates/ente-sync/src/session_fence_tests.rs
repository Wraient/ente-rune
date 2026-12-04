//! A login over a fenced profile finishes the file cleanup the previous logout or failed
//! save owed before it writes a credential (CodeRabbit review 6187962933).

use super::*;

#[test]
fn fenced_save_sweeps_the_previous_files_and_clears_the_fence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = mock_vault(dir.path());
    // Files a previous account left behind: its plaintext session and interrupted writes
    // for the session and the fence.
    private_write(&vault.fallback, saved(9, 5)?.as_bytes())?;
    private_write(&vault.fallback.with_extension("tmp"), b"previous plaintext key")?;
    private_write(&vault.tombstone().with_extension("tmp"), b"previous key")?;
    vault.mark_signed_out(FenceReason::UnconfirmedSave)?;
    let (client, storage) = vault.save(&test_account(1))?;
    assert_eq!(client.user_id, 1);
    assert_eq!(storage, CredentialStorage::Keyring);
    assert!(!vault.signed_out(), "the commit point left the fence");
    assert_eq!(vault.load()?.unwrap().user_id, 1);
    // Neither prefix of interrupted write survives the login's file cleanup.
    let leftovers: Vec<_> = fs::read_dir(dir.path())?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| is_staging_file(name))
        .collect();
    assert!(
        leftovers.is_empty(),
        "a staging file survived the fenced login: {leftovers:?}"
    );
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
