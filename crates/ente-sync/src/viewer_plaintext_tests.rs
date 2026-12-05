//! Viewer plaintext lifetime: refusal ownership, queued-deletion reclamation
//! and the total-file admission bound.
use super::*;

#[test]
fn refused_decode_returns_its_fetched_lease() -> Result<()> {
    // A refused Decode owns the only reference to a decrypted plaintext. The
    // refusal returns the command, so dropping the error must not delete the
    // file; a caller can retry the same lease instead of refetching.
    use crate::{ViewerTicket, viewer::DecodeSource, viewer_execution::FetchedFile};
    crate::viewer_execution::start_cleanup()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("held.viewer");
    std::fs::write(&path, b"fixture")?;
    let lease = FetchedFile::new(&path)?;
    let events = test_events();
    let (commands, receiver) = tokio::sync::mpsc::channel(1);
    let engine = crate::Engine::fixture_with_bound(
        commands,
        events,
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        1,
        usize::MAX,
    );
    // Fill the one-slot command channel so the Decode is refused.
    engine.send(crate::Command::Sync).unwrap();
    let refused = engine
        .send(crate::Command::Viewer(crate::viewer::ViewerCommand::Decode {
            ticket: ViewerTicket {
                generation: 1,
                attempt: 1,
                file_id: 9,
            },
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(10),
            max_bytes: 16,
            source: DecodeSource::Fetched(lease),
        }))
        .unwrap_err();
    assert_eq!(refused.reason, crate::SendRefusal::QueueFullOrClosed);
    let crate::Command::Viewer(crate::viewer::ViewerCommand::Decode {
        source: DecodeSource::Fetched(lease),
        ..
    }) = refused.command
    else {
        panic!("refusal did not return the fetched lease");
    };
    drop(engine);
    drop(receiver);
    // A checkpoint processes every removal queued before it. If the refusal
    // had dropped the command, the lease's removal would be done now; nothing
    // else owns the file, so it must still exist.
    crate::viewer_execution::cleanup_checkpoint()?;
    assert!(path.exists(), "refusal dropped the fetched lease");
    drop(lease);
    crate::viewer_execution::cleanup_checkpoint()?;
    assert!(!path.exists(), "returned lease cleanup did not run");
    Ok(())
}
#[test]
fn startup_sweep_reclaims_a_viewer_with_a_queued_deletion() -> Result<()> {
    use crate::viewer_execution::FetchedFile;
    crate::viewer_execution::start_cleanup()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("queued.viewer");
    std::fs::write(&path, b"fixture")?;
    let lease = FetchedFile::new(&path)?;
    // Park the worker so the deletion is still queued when the sweep runs.
    let (release, hold) = std::sync::mpsc::channel();
    let (entered, ready) = std::sync::mpsc::sync_channel(0);
    crate::viewer_execution::cleanup_hold(hold, entered);
    ready
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("cleanup worker did not take the hold");
    drop(lease);
    // A queued deletion is not a confirmed deletion: only a live lease may
    // protect a file from the startup sweep.
    crate::media::clear_full_staging(dir.path())?;
    assert!(!path.exists(), "sweep skipped a queued deletion and left plaintext");
    drop(release);
    crate::viewer_execution::cleanup_checkpoint()?;
    assert!(!path.exists());
    Ok(())
}
#[test]
fn viewer_plaintext_bound_refuses_and_recovers() {
    let output = isolated_case("tests::viewer_plaintext::viewer_plaintext_bound_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
#[test]
#[ignore = "isolated child invoked by viewer_plaintext_bound_refuses_and_recovers"]
fn viewer_plaintext_bound_child() -> Result<()> {
    use crate::viewer_execution::FetchedFile;
    crate::viewer_execution::start_cleanup()?;
    let events = test_events();
    let (commands, _receiver) = tokio::sync::mpsc::channel(32);
    let engine = crate::Engine::fixture_with_bound(
        commands,
        events,
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        1,
        crate::send_refused::MAX_VIEWER_PLAINTEXT_FILES,
    );
    let dir = tempfile::tempdir()?;
    let mut leases = Vec::new();
    for i in 0..crate::send_refused::MAX_VIEWER_PLAINTEXT_FILES {
        let path = dir.path().join(format!("{i}.viewer"));
        std::fs::write(&path, b"fixture")?;
        leases.push(FetchedFile::new(&path)?);
    }
    let fetch = || {
        crate::Command::Viewer(crate::viewer::ViewerCommand::Fetch {
            ticket: crate::ViewerTicket {
                generation: 1,
                attempt: 1,
                file_id: 9,
            },
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(10),
            reservation: None,
        })
    };
    let refused = engine.send(fetch()).unwrap_err();
    assert_eq!(refused.reason, crate::SendRefusal::ViewerPlaintextBound);
    // Releasing one lease makes room once its pending deletion is processed.
    drop(leases.pop());
    crate::viewer_execution::cleanup_checkpoint()?;
    engine
        .send(fetch())
        .expect("fetch admitted after one lease was released");
    Ok(())
}

#[test]
fn installed_lease_consumes_its_reservation_once() {
    let output = isolated_case("tests::viewer_plaintext::installed_lease_consumes_reservation_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "isolated child invoked by installed_lease_consumes_its_reservation_once"]
fn installed_lease_consumes_reservation_child() -> Result<()> {
    use crate::viewer_execution::{FetchedFile, plaintext_files, reserve_plaintext, start_cleanup};
    start_cleanup()?;
    let dir = tempfile::tempdir()?;
    let mut leases = Vec::new();
    for i in 0..3 {
        let path = dir.path().join(format!("{i}.viewer"));
        std::fs::write(&path, b"fixture")?;
        leases.push(FetchedFile::new(&path)?);
    }
    assert_eq!(plaintext_files(), 3);
    let slot = reserve_plaintext(4).expect("reserved below the bound");
    assert_eq!(plaintext_files(), 4, "the reservation was not charged");
    let path = dir.path().join("installed.viewer");
    std::fs::write(&path, b"fixture")?;
    let installed = FetchedFile::install(&path, Some(slot)).map_err(|failed| failed.error)?;
    assert_eq!(
        plaintext_files(),
        4,
        "installation kept charging its reservation beside the live lease"
    );
    drop(installed);
    crate::viewer_execution::cleanup_checkpoint()?;
    assert_eq!(plaintext_files(), 3);
    Ok(())
}

#[test]
fn failed_plaintext_deletion_stays_charged() {
    let output = isolated_case("tests::viewer_plaintext::failed_plaintext_deletion_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "isolated child invoked by failed_plaintext_deletion_stays_charged"]
fn failed_plaintext_deletion_child() -> Result<()> {
    use crate::viewer_execution::{FetchedFile, cleanup_checkpoint, plaintext_files, start_cleanup};
    start_cleanup()?;
    let dir = tempfile::tempdir()?;
    // A directory cannot be unlinked by remove_file: the worker's delete fails
    // with something other than NotFound, so the slot must stay charged.
    let path = dir.path().join("stuck.viewer");
    std::fs::create_dir(&path)?;
    let lease = FetchedFile::new(&path)?;
    assert_eq!(plaintext_files(), 1);
    drop(lease);
    cleanup_checkpoint()?;
    assert!(path.exists());
    assert_eq!(plaintext_files(), 1, "failed deletion released its plaintext slot");
    Ok(())
}

#[test]
fn install_failure_charge_transfers_to_the_startup_sweep() {
    let output = isolated_case("tests::viewer_plaintext::install_failure_charge_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "isolated child invoked by install_failure_charge_transfers_to_the_startup_sweep"]
fn install_failure_charge_child() -> Result<()> {
    use crate::viewer_execution::{FetchedFile, charge_orphan, plaintext_files, reserve_plaintext, start_cleanup};
    start_cleanup()?;
    let dir = tempfile::tempdir()?;
    // A failed install returns its reservation: the rollback keeps the created
    // file charged until removal is confirmed.
    let missing = dir.path().join("missing.viewer");
    let slot = reserve_plaintext(4).expect("reserved below the bound");
    let failed = FetchedFile::install(&missing, Some(slot)).expect_err("a missing path installed");
    assert!(failed.reservation.is_some(), "failed install dropped its reservation");
    assert_eq!(plaintext_files(), 1);
    drop(failed);
    assert_eq!(plaintext_files(), 0);

    // The rollback's transfer keeps the orphan charged; the startup sweep that
    // removes the file transfers the charge back out.
    let path = dir.path().join("orphan.viewer");
    std::fs::write(&path, b"fixture")?;
    let slot = reserve_plaintext(4).expect("reserved below the bound");
    charge_orphan(&path, Some(slot));
    assert_eq!(plaintext_files(), 1, "orphan charge did not transfer");
    crate::media::clear_full_staging(dir.path())?;
    assert!(!path.exists());
    assert_eq!(plaintext_files(), 0, "sweep left the reclaimed path charged");
    Ok(())
}

#[test]
fn install_failure_rollback_charges_the_orphan_until_the_sweep() {
    let output = isolated_case("tests::viewer_plaintext::install_failure_rollback_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "isolated child invoked by install_failure_rollback_charges_the_orphan_until_the_sweep"]
fn install_failure_rollback_child() -> Result<()> {
    use crate::viewer_execution::{
        FetchedFile, plaintext_files, reserve_plaintext, rollback_failed_install, start_cleanup,
    };
    start_cleanup()?;
    let dir = tempfile::tempdir()?;
    // A never-created file unlinks as NotFound: the production rollback
    // releases its slot with no sweep.
    let missing = dir.path().join("missing.viewer");
    let slot = reserve_plaintext(4).expect("reserved below the bound");
    let failed = FetchedFile::install(&missing, Some(slot)).expect_err("a missing path installed");
    assert_eq!(plaintext_files(), 1);
    rollback_failed_install(&missing, failed);
    assert_eq!(plaintext_files(), 0, "NotFound rollback kept the slot charged");

    // An unlink error other than NotFound keeps the orphan charged through the
    // production rollback until the sweep reclaims it. A directory cannot be
    // unlinked by remove_file on any platform.
    let stuck = dir.path().join("stuck.viewer");
    let slot = reserve_plaintext(4).expect("reserved below the bound");
    let failed = FetchedFile::install(&stuck, Some(slot)).expect_err("a missing path installed");
    std::fs::create_dir(&stuck)?;
    rollback_failed_install(&stuck, failed);
    assert!(stuck.exists());
    assert_eq!(plaintext_files(), 1, "production rollback did not charge the orphan");
    std::fs::remove_dir(&stuck)?;
    crate::media::clear_full_staging(dir.path())?;
    assert_eq!(plaintext_files(), 0, "sweep left the reclaimed path charged");
    Ok(())
}

#[test]
fn wiped_pending_viewer_charge_is_released() {
    let output = isolated_case("tests::viewer_plaintext::wiped_pending_charge_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "isolated child invoked by wiped_pending_viewer_charge_is_released"]
fn wiped_pending_charge_child() -> Result<()> {
    use crate::viewer_execution::{
        FetchedFile, charge_orphan, cleanup_checkpoint, plaintext_files, reserve_plaintext, start_cleanup,
    };
    start_cleanup()?;
    let dir = tempfile::tempdir()?;

    // A failed cleanup deletion keeps the path charged. The logout/account-switch
    // cache wipe removes the file; the charge must be reconciled, not survive
    // until process exit.
    let stuck = dir.path().join("stuck.viewer");
    std::fs::create_dir(&stuck)?;
    let lease = FetchedFile::new(&stuck)?;
    drop(lease);
    cleanup_checkpoint()?;
    assert_eq!(plaintext_files(), 1, "failed deletion did not stay charged");
    crate::clear_cache(dir.path())?;
    assert!(!stuck.exists());
    assert_eq!(plaintext_files(), 0, "cache wipe left the viewer charge pending");

    // The startup walk only visits files that still exist; an absent pending
    // path must still be reconciled.
    let gone = dir.path().join("gone.viewer");
    let slot = reserve_plaintext(4).expect("reserved below the bound");
    charge_orphan(&gone, Some(slot));
    assert_eq!(plaintext_files(), 1);
    crate::media::clear_full_staging(dir.path())?;
    assert_eq!(plaintext_files(), 0, "startup walk left an absent path charged");

    // Reconciliation releases only confirmed-absent paths: a pending file that
    // still exists (a sweep skipped it, or its delete failed) stays charged.
    let present = dir.path().join("present.viewer");
    std::fs::write(&present, b"fixture")?;
    let slot = reserve_plaintext(4).expect("reserved below the bound");
    charge_orphan(&present, Some(slot));
    crate::viewer_execution::reconcile_absent(dir.path());
    assert_eq!(plaintext_files(), 1, "reconcile released a file still on disk");
    std::fs::remove_file(&present)?;
    crate::viewer_execution::reconcile_absent(dir.path());
    assert_eq!(plaintext_files(), 0, "reconcile kept an absent path charged");
    Ok(())
}

#[test]
fn partial_cache_wipe_reconciles_removed_viewer_charges() {
    let output = isolated_case("tests::viewer_plaintext::partial_wipe_reconciles_child");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "isolated child invoked by partial_cache_wipe_reconciles_removed_viewer_charges"]
fn partial_wipe_reconciles_child() -> Result<()> {
    use crate::viewer_execution::{charge_orphan, plaintext_files, reconcile_absent, reserve_plaintext, start_cleanup};
    use std::sync::atomic::{AtomicUsize, Ordering};
    start_cleanup()?;
    let dir = tempfile::tempdir()?;
    let mut viewers = Vec::new();
    for i in 0..4 {
        let path = dir.path().join(format!("{i}.viewer"));
        std::fs::write(&path, b"fixture")?;
        let slot = reserve_plaintext(8).expect("reserved below the bound");
        charge_orphan(&path, Some(slot));
        viewers.push(path);
    }
    // Fail the third removal with a real error kind while the first two
    // removals really delete: deletion order no longer matters, exactly two
    // viewers are gone when the wipe reports the injected error.
    let calls = AtomicUsize::new(0);
    let outcome = crate::clear_cache_with(dir.path(), &|path: &std::path::Path, is_dir: bool| {
        if calls.fetch_add(1, Ordering::SeqCst) == 2 {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected wipe failure").into());
        }
        crate::remove_cache_entry(path, is_dir)
    });
    assert!(
        outcome.is_err_and(|error| error.to_string().contains("injected wipe failure")),
        "the wipe did not return the original failure"
    );
    let removed: Vec<_> = viewers.iter().filter(|path| !path.exists()).collect();
    assert_eq!(removed.len(), 2, "exactly two viewers precede the injected failure");
    assert_eq!(
        plaintext_files(),
        viewers.len() - removed.len(),
        "partial wipe left removed viewer paths charged"
    );
    // Files that survived the failed wipe stay charged: only
    // confirmed-absent paths are released.
    reconcile_absent(dir.path());
    assert_eq!(
        plaintext_files(),
        viewers.len() - removed.len(),
        "reconcile released a viewer file still on disk"
    );
    Ok(())
}
