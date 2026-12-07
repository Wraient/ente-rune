use super::*;
use std::fs;
use std::io;
use tempfile::tempdir;

fn root_path(directory: &tempfile::TempDir) -> PathBuf {
    directory.path().join(scratch_directory_name())
}

#[test]
fn prepare_creates_a_private_root() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let path = root_path(&directory);
    assert_eq!(root.path(), path);
    assert!(path.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).expect("metadata").permissions().mode() & 0o7777,
            0o700
        );
    }
}

#[test]
fn parent_components_are_refused_before_sweeping() {
    let directory = tempdir().expect("tempdir");
    let sentinel = directory.path().join("keep");
    fs::write(&sentinel, b"keep me").expect("write sentinel");
    let base = directory.path().join("scratch").join("..");
    let error = ScratchRoot::prepare(&base)
        .map(|_| ())
        .expect_err("a parent component must be refused");
    assert!(matches!(error, ScratchError::UnsafePath { .. }));
    assert_eq!(fs::read(&sentinel).expect("sentinel"), b"keep me");
}

#[cfg(windows)]
#[test]
fn drive_relative_roots_are_refused() {
    let error = normalize_root(Path::new("C:scratch")).expect_err("drive-relative root must be refused");
    assert!(matches!(error, ScratchError::UnsafePath { .. }));
}

#[test]
fn relative_bases_are_resolved_to_absolute_paths() {
    let root = normalize_root(Path::new("scratch-base")).expect("relative base resolves");
    assert!(root.is_absolute());
    assert!(root.ends_with("scratch-base"));
}

#[cfg(unix)]
#[test]
fn prepare_refuses_a_loose_root_instead_of_chmodding_it() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempdir().expect("tempdir");
    let path = root_path(&directory);
    fs::create_dir(&path).expect("mkdir");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    let error = ScratchRoot::prepare(directory.path())
        .map(|_| ())
        .expect_err("a loose root must be refused");
    assert!(matches!(error, ScratchError::InsecureMode { path: refused, .. } if refused == path));
    assert_eq!(
        fs::metadata(&path).expect("metadata").permissions().mode() & 0o7777,
        0o755
    );
}

#[test]
fn a_previous_scratch_leaf_is_left_untouched() {
    let directory = tempdir().expect("tempdir");
    let legacy = directory.path().join(scratch_directory_name().replace("-v2", ""));
    fs::create_dir(&legacy).expect("mkdir legacy");
    fs::write(legacy.join("live-input.heic"), b"old").expect("write legacy");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    assert_ne!(root.path(), legacy);
    assert!(
        legacy.join("live-input.heic").exists(),
        "old versions keep their leaf during upgrade/rollback"
    );
}

#[test]
fn open_does_not_sweep_a_live_session() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::open(directory.path()).expect("open");
    let session = root.session("live").expect("session");
    let session_path = session.path().to_path_buf();
    let mut file = session.create_file("input.heic").expect("create file");
    std::io::Write::write_all(&mut file, b"plaintext").expect("write");
    drop(file);
    drop(root);
    let root = ScratchRoot::open(directory.path()).expect("open again");
    assert!(session_path.exists(), "open must not sweep a live session");
    fail_next_removal();
    drop(session);
    assert!(session_path.exists(), "the failed drop is left for the startup sweep");
    drop(root);
    let _ = ScratchRoot::prepare(directory.path()).expect("sweep");
    assert!(!session_path.exists());
}

fn stale_count(root: &ScratchRoot) -> usize {
    fs::read_dir(root.path())
        .expect("read root")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() != ROOT_LOCK_NAME)
        .count()
}

#[test]
fn sweep_bounds_the_entries_it_retains() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::open(directory.path()).expect("open");
    for index in 0..=MAX_SWEEP_ENTRIES {
        fs::write(root.path().join(format!("stale-{index:05}")), b"x").expect("write stale");
    }
    // One sweep collects at most MAX_SWEEP_ENTRIES, so at least one entry is never
    // collected and survives no matter how much of the wall-clock removal budget a
    // loaded machine leaves this sweep.
    let _ = ScratchRoot::prepare(directory.path()).expect("bounded sweep");
    let remaining = stale_count(&root);
    assert!(
        remaining >= 1,
        "a bounded sweep leaves at least one entry for the next sweep, left {remaining}"
    );
    // Later sweeps finish the leftovers; each runs with a fresh removal budget.
    for _ in 0..8 {
        if stale_count(&root) == 0 {
            break;
        }
        let _ = ScratchRoot::prepare(directory.path()).expect("follow-up sweep");
    }
    assert_eq!(stale_count(&root), 0, "later sweeps finish what the bounded sweep left");
}

#[test]
fn sweep_batch_bound_pins_exactly_max_entries() {
    let root = PathBuf::from("scratch-test-root");
    let listed: Vec<Result<PathBuf, io::Error>> = (0..=MAX_SWEEP_ENTRIES)
        .map(|index| Ok(root.join(format!("stale-{index:05}"))))
        .collect();
    let (batch, bound) = apply_sweep_bound(&root, listed);
    assert_eq!(batch.len(), MAX_SWEEP_ENTRIES);
    assert!(
        batch
            .iter()
            .enumerate()
            .all(|(index, path)| *path == root.join(format!("stale-{index:05}"))),
        "the batch keeps listing order so the tail is left for the next sweep"
    );
    let bound = bound.expect("an over-full listing reports the sweep bound");
    assert!(
        matches!(&bound, ScratchError::Io { action, .. } if *action == "read scratch root"),
        "an over-full listing reports the bound error, got {bound:?}"
    );
}

#[test]
fn sweep_batch_collects_a_small_listing_whole() {
    let root = PathBuf::from("scratch-test-root");
    let listed: Vec<Result<PathBuf, io::Error>> =
        (0..3).map(|index| Ok(root.join(format!("stale-{index:05}")))).collect();
    let (batch, bound) = apply_sweep_bound(&root, listed);
    assert_eq!(batch.len(), 3);
    assert!(bound.is_none(), "a small listing reports no bound, got {bound:?}");
}

#[test]
fn sweep_batch_byte_bound_binds_before_the_entry_bound() {
    let root = PathBuf::from("scratch-test-root");
    let listed: Vec<Result<PathBuf, io::Error>> = vec![
        Ok(root.join("x".repeat(MAX_SWEEP_PATH_BYTES))),
        Ok(root.join("stale-00001")),
    ];
    let (batch, bound) = apply_sweep_bound(&root, listed);
    assert!(
        batch.is_empty(),
        "an over-size listing collects nothing, got {}",
        batch.len()
    );
    assert!(bound.is_some(), "an over-size listing reports the sweep bound");
}

#[test]
fn sweep_batch_reports_a_listing_error_without_stopping() {
    let root = PathBuf::from("scratch-test-root");
    let listed: Vec<Result<PathBuf, io::Error>> =
        vec![Err(io::Error::from(io::ErrorKind::Other)), Ok(root.join("stale-00000"))];
    let (batch, bound) = apply_sweep_bound(&root, listed);
    assert_eq!(batch.len(), 1);
    let bound = bound.expect("a listing error is reported");
    assert!(
        matches!(&bound, ScratchError::Io { action, .. } if *action == "read scratch entry"),
        "a listing error reports its own step, got {bound:?}"
    );
}

#[test]
fn prepare_keeps_a_locked_live_session() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let session = root.session("live").expect("session");
    let session_path = session.path().to_path_buf();
    let _again = ScratchRoot::prepare(directory.path()).expect("prepare again");
    assert!(session_path.exists(), "a live locked session must survive the sweep");
    drop(session);
    let _swept = ScratchRoot::prepare(directory.path()).expect("sweep");
    assert!(!session_path.exists());
}

#[test]
fn open_skips_a_busy_sweep_instead_of_waiting() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let stale = root.path().join("stale-input.heic");
    fs::write(&stale, b"plaintext").expect("write stale");
    drop(root);
    let held = lock_root(&root_path(&directory)).expect("root lock");
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let base = directory.path().to_path_buf();
    let handle = std::thread::Builder::new()
        .name("open-root-lock".into())
        .spawn(move || {
            let opened = ScratchRoot::open(&base).expect("open");
            done_tx.send(opened.path().to_path_buf()).expect("send");
        })
        .expect("spawn open");
    done_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("open must not wait for the root lock");
    handle.join().expect("join");
    assert!(stale.exists(), "a busy sweep is skipped, not waited for");
    drop(held);
    let _root = ScratchRoot::open(directory.path()).expect("open retries");
    assert!(!stale.exists());
}

#[test]
fn try_session_does_not_wait_for_a_busy_root() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let held = lock_root(root.path()).expect("root lock");
    assert!(root.try_session("work").expect("try").is_none());
    drop(held);
    assert!(root.try_session("work").expect("try again").is_some());
}

#[test]
fn a_failed_session_lock_does_not_deadlock_on_drop() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let session_path = root.path().join("work");
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("failed-session-lock".into())
        .spawn(move || {
            fail_next_session_lock();
            let result = root.try_session("work");
            let _ = sender.send(result.map(|_| ()));
        })
        .expect("spawn failed-lock worker");
    let result = receiver
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("a failed session lock must not deadlock its destructor");
    assert!(matches!(result, Err(ScratchError::Io { .. })), "{result:?}");
    assert!(
        !session_path.exists(),
        "the partial session is removed while the root lock is still held"
    );
    worker.join().expect("join");
}

#[test]
fn open_sweeps_a_stale_session_left_by_a_failed_drop() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::open(directory.path()).expect("open");
    let session = root.session("stale").expect("session");
    let session_path = session.path().to_path_buf();
    fail_next_removal();
    drop(session);
    assert!(session_path.exists());
    let _root = ScratchRoot::open(directory.path()).expect("open again");
    assert!(!session_path.exists(), "open retries stale cleanup");
}

#[cfg(unix)]
#[test]
fn prepare_rejects_a_symlinked_root_without_touching_its_target() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempdir().expect("tempdir");
    let outside = directory.path().join("outside");
    let path = root_path(&directory);
    fs::create_dir(&outside).expect("mkdir outside");
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o777)).expect("chmod outside");
    std::os::unix::fs::symlink(&outside, &path).expect("symlink");
    let error = ScratchRoot::prepare(directory.path())
        .map(|_| ())
        .expect_err("symlinked root must be refused");
    assert!(matches!(error, ScratchError::Symlink { path: refused } if refused == path));
    assert_eq!(
        fs::metadata(&outside).expect("metadata").permissions().mode() & 0o7777,
        0o777
    );
}

#[cfg(unix)]
#[test]
fn a_trailing_separator_does_not_bypass_the_symlink_check() {
    let directory = tempdir().expect("tempdir");
    let outside = directory.path().join("outside");
    let path = root_path(&directory);
    fs::create_dir(&outside).expect("mkdir outside");
    fs::write(outside.join("sentinel"), b"keep me").expect("write sentinel");
    std::os::unix::fs::symlink(&outside, &path).expect("symlink");
    let trailing = PathBuf::from(format!("{}/", directory.path().display()));
    let error = ScratchRoot::prepare(&trailing)
        .map(|_| ())
        .expect_err("a trailing slash must not hide the symlink");
    assert!(matches!(error, ScratchError::Symlink { .. }));
    assert_eq!(fs::read(outside.join("sentinel")).expect("sentinel"), b"keep me");
}

#[cfg(unix)]
#[test]
fn prepare_rejects_a_foreign_owned_root_without_chmod() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempdir().expect("tempdir");
    let path = root_path(&directory);
    fs::create_dir(&path).expect("mkdir");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    let dir = open_directory(&path).expect("open root");
    let owner = rustix::process::geteuid().as_raw();
    let error = validate_directory(&dir, &path, owner.wrapping_add(1)).expect_err("foreign owner must be refused");
    assert!(matches!(error, ScratchError::NotOwned { path: refused } if refused == path));
    assert_eq!(
        fs::metadata(&path).expect("metadata").permissions().mode() & 0o7777,
        0o755
    );
}

#[test]
fn prepare_rejects_a_regular_file() {
    let directory = tempdir().expect("tempdir");
    let path = root_path(&directory);
    fs::write(&path, b"not a directory").expect("write file");
    let error = ScratchRoot::prepare(directory.path())
        .map(|_| ())
        .expect_err("regular file must be refused");
    assert!(matches!(error, ScratchError::NotDirectory { .. }));
}

#[test]
fn prepare_requires_the_base_directory() {
    let directory = tempdir().expect("tempdir");
    let error = ScratchRoot::prepare(&directory.path().join("missing"))
        .map(|_| ())
        .expect_err("missing base must be refused");
    assert!(matches!(
        error,
        ScratchError::Io {
            source,
            ..
        } if source.kind() == io::ErrorKind::NotFound
    ));
}

#[cfg(unix)]
#[test]
fn prepare_sweeps_stale_entries_without_following_symlinks() {
    let directory = tempdir().expect("tempdir");
    let path = root_path(&directory);
    let outside = directory.path().join("outside.txt");
    fs::write(&outside, b"keep me").expect("write outside");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    fs::write(path.join("z-stale-input.heic"), b"plaintext").expect("write stale file");
    let nested = path.join("stale-session");
    fs::create_dir(&nested).expect("mkdir stale session");
    fs::write(nested.join("output.jpeg"), b"plaintext").expect("write nested");
    std::os::unix::fs::symlink(&outside, path.join("link")).expect("symlink");
    drop(root);

    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    assert_eq!(root.path(), path);
    let remaining: Vec<_> = fs::read_dir(&path)
        .expect("read root")
        .map(|entry| entry.expect("entry").file_name())
        .filter(|name| name != ROOT_LOCK_NAME)
        .collect();
    assert!(remaining.is_empty(), "stale entries survived: {remaining:?}");
    assert_eq!(fs::read(&outside).expect("outside survives"), b"keep me");
}

#[cfg(windows)]
#[test]
fn prepare_removes_a_stale_directory_link() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let outside = directory.path().join("outside");
    fs::create_dir(&outside).expect("mkdir outside");
    match std::os::windows::fs::symlink_dir(&outside, root.path().join("stale")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return,
        Err(error) => panic!("symlink_dir: {error}"),
    }
    drop(root);
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    assert!(!root.path().join("stale").exists());
    assert!(outside.is_dir());
}

#[cfg(unix)]
#[test]
fn prepare_continues_when_a_stale_entry_cannot_be_removed() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        return;
    }
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let stuck = root.path().join("stuck");
    fs::create_dir(&stuck).expect("mkdir stuck");
    fs::write(stuck.join("plaintext"), b"left behind").expect("write stuck file");
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).expect("chmod stuck");
    let other = root.path().join("z-z-stale-input.heic");
    fs::write(&other, b"plaintext").expect("write other stale file");
    drop(root);

    let _root = ScratchRoot::prepare(directory.path()).expect("best-effort sweep");
    assert!(stuck.exists(), "the unremovable entry remains for a later retry");
    assert!(!other.exists(), "the sweep continues after a failed entry");

    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).expect("restore mode");
}

#[test]
fn session_files_are_private_and_drop_removes_the_directory() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let session = root.session("work").expect("session");
    let session_path = session.path().to_path_buf();
    assert_eq!(session_path, root.path().join("work"));
    let mut file = session.create_file("input.heic").expect("create input");
    std::io::Write::write_all(&mut file, b"plaintext").expect("write");
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(session_path.join("input.heic"))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o7777,
            0o600
        );
    }
    drop(session);
    assert!(!session_path.exists());
}

#[test]
fn close_removes_the_session() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let session = root.session("work").expect("session");
    let session_path = session.path().to_path_buf();
    session.close().expect("close");
    assert!(!session_path.exists());
}

#[test]
fn close_waits_for_the_root_lock_before_removing() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let session = root.session("work").expect("session");
    let session_path = session.path().to_path_buf();
    let held = lock_root(root.path()).expect("root lock");
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = std::thread::Builder::new()
        .name("close-root-lock".into())
        .spawn(move || {
            started_tx.send(()).expect("started");
            session.close().expect("close");
            done_tx.send(()).expect("done");
        })
        .expect("spawn close");
    started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("close started");
    assert!(
        done_rx.recv_timeout(std::time::Duration::from_millis(500)).is_err(),
        "close removed the session while the root lock was held"
    );
    assert!(session_path.exists());
    drop(held);
    done_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("close completes");
    handle.join().expect("join");
    assert!(!session_path.exists());
}

#[test]
fn drop_waits_for_the_root_lock_before_removing() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let session = root.session("work").expect("session");
    let session_path = session.path().to_path_buf();
    let held = lock_root(root.path()).expect("root lock");
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = std::thread::Builder::new()
        .name("drop-root-lock".into())
        .spawn(move || {
            started_tx.send(()).expect("started");
            drop(session);
            done_tx.send(()).expect("done");
        })
        .expect("spawn drop");
    started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("drop started");
    assert!(
        done_rx.recv_timeout(std::time::Duration::from_millis(500)).is_err(),
        "drop removed the session while the root lock was held"
    );
    assert!(session_path.exists());
    drop(held);
    done_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("drop completes");
    handle.join().expect("join");
    assert!(!session_path.exists());
}

#[test]
fn names_cannot_escape_the_root() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let long = "x".repeat(129);
    for name in [
        "",
        ".",
        "..",
        ".hidden",
        "a/b",
        "a\\b",
        "a:b",
        "a.",
        "CON",
        "nul.txt",
        "Com1.log",
        long.as_str(),
    ] {
        assert!(
            matches!(root.session(name), Err(ScratchError::UnsafePath { .. })),
            "session name {name:?} was accepted"
        );
    }
    let session = root.session("work").expect("session");
    for name in ["", "..", ".hidden", "a/b", "a\\b"] {
        assert!(
            matches!(session.create_file(name), Err(ScratchError::UnsafePath { .. })),
            "file name {name:?} was accepted"
        );
    }
}

#[test]
fn a_second_session_with_the_same_label_is_refused() {
    let directory = tempdir().expect("tempdir");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let _first = root.session("work").expect("first session");
    let error = root
        .session("work")
        .map(|_| ())
        .expect_err("duplicate label must be refused");
    assert!(matches!(
        error,
        ScratchError::Io {
            source,
            ..
        } if source.kind() == io::ErrorKind::AlreadyExists
    ));
}

#[cfg(unix)]
#[test]
fn create_file_refuses_an_existing_symlink() {
    let directory = tempdir().expect("tempdir");
    let outside = directory.path().join("outside.txt");
    fs::write(&outside, b"keep me").expect("write outside");
    let root = ScratchRoot::prepare(directory.path()).expect("prepare");
    let session = root.session("work").expect("session");
    std::os::unix::fs::symlink(&outside, session.path().join("input.heic")).expect("symlink");
    let error = session
        .create_file("input.heic")
        .expect_err("symlink must not be followed");
    assert!(matches!(
        error,
        ScratchError::Io {
            path,
            ..
        } if path == session.path().join("input.heic")
    ));
    assert_eq!(fs::read(&outside).expect("outside survives"), b"keep me");
    fs::remove_file(session.path().join("input.heic")).expect("remove symlink");
    session
        .create_file("input.heic")
        .expect("create after removing symlink");
}
