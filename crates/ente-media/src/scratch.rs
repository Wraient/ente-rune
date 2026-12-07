//! Validated private scratch space for the converter helper.
//!
//! Owns a fixed `ente-<uid>-converter-v2` leaf below the caller's base: creates it 0700,
//! refuses an existing non-0700/foreign directory (no chmod), and creates sessions/0600 files
//! relative to opened handles with `O_EXCL | O_NOFOLLOW`; best-effort sweep at startup.
//! Plaintext backing is not encrypted; Windows ACL/owner and multi-instance sweeps are
//! slice-10/#62 work. The v2 leaf isolates locked sessions from the previous unlocked format.

use std::env;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_NAME_LEN: usize = 128;
const MAX_SWEEP_ENTRIES: usize = 1024;
const MAX_SWEEP_PATH_BYTES: usize = 1024 * 1024;
const SWEEP_BUDGET: Duration = Duration::from_secs(1);
const SESSION_RETRY: Duration = Duration::from_millis(5);
// Leading dot: `check_name` rejects it, so no session can collide with the root lock.
const ROOT_LOCK_NAME: &str = ".sweep.lock";

pub struct ScratchRoot {
    path: PathBuf,
    #[cfg(unix)]
    dir: std::os::fd::OwnedFd,
    #[cfg(unix)]
    owner: u32,
}

impl ScratchRoot {
    /// Create/open the fixed leaf, verify 0700 ownership, and best-effort sweep leftovers.
    /// The startup caller runs this once under the cache lock; the base must not be writable
    /// by others.
    pub fn prepare(base: &Path) -> Result<Self, ScratchError> {
        Self::open(base)
    }

    /// Open the fixed leaf and best-effort sweep **stale unlocked** sessions. The sweep is
    /// skipped while another owner holds the root lock, so opening never waits for
    /// maintenance. A live session or a retained [`ScratchSession`] holds its `owner.lock`,
    /// so a second open/start cannot delete it. [`Self::prepare`] is the startup alias.
    pub fn open(base: &Path) -> Result<Self, ScratchError> {
        let root = normalize_root(base)?.join(scratch_directory_name());
        #[cfg(unix)]
        {
            prepare_unix(&root)
        }
        #[cfg(not(unix))]
        {
            prepare_windows(&root)
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Create a fresh 0700 session; an existing label is an error, never a reused directory.
    /// Blocks while another thread/process holds the root lock; interruptible callers should
    /// poll [`Self::try_session`] and observe their own cancellation/deadline.
    pub fn session(&self, label: &str) -> Result<ScratchSession, ScratchError> {
        loop {
            if let Some(session) = self.try_session(label)? {
                return Ok(session);
            }
            std::thread::sleep(SESSION_RETRY);
        }
    }
    /// Try to create a fresh session without waiting for a sweep or another session creation.
    /// `Ok(None)` means the root lock is busy; retry later.
    pub fn try_session(&self, label: &str) -> Result<Option<ScratchSession>, ScratchError> {
        check_name(label)?;
        let Some(_root_lock) = try_lock_root(&self.path)? else {
            return Ok(None);
        };
        #[cfg(unix)]
        {
            session_unix(self, label).map(Some)
        }
        #[cfg(not(unix))]
        {
            session_windows(self, label).map(Some)
        }
    }
}
pub struct ScratchSession {
    root: PathBuf,
    path: Option<PathBuf>,
    lock: Option<File>,
    #[cfg(unix)]
    dir: std::os::fd::OwnedFd,
}

impl ScratchSession {
    #[expect(clippy::expect_used)] // reason: a live session always carries its path
    pub fn path(&self) -> &Path {
        self.path.as_deref().expect("a live scratch session has a path")
    }
    /// Create a 0600 file; an existing entry (including a symlink) is refused, never followed.
    pub fn create_file(&self, name: &str) -> Result<File, ScratchError> {
        check_name(name)?;
        let path = self.path().join(name);
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, openat};
            let descriptor = openat(
                &self.dir,
                name,
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(|error| ScratchError::Io {
                action: "create scratch file",
                path: path.clone(),
                source: io::Error::from(error),
            })?;
            Ok(File::from(descriptor))
        }
        #[cfg(not(unix))]
        {
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            options.open(&path).map_err(|error| ScratchError::Io {
                action: "create scratch file",
                path,
                source: error,
            })
        }
    }
    /// Remove the session and disarm the destructor so a later same-label session survives.
    /// Holds the root lock while releasing ownership and removing, so a sweep or a new
    /// same-label session cannot interleave with the path-based removal.
    pub fn close(mut self) -> Result<(), ScratchError> {
        let _root_lock = match lock_root(&self.root) {
            Ok(lock) => Some(lock),
            Err(ScratchError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        self.lock = None;
        match self.path.take() {
            Some(path) => remove_session(&path),
            None => Ok(()),
        }
    }
}

impl Drop for ScratchSession {
    fn drop(&mut self) {
        if self.path.is_none() {
            self.lock = None;
            return;
        }
        // Release the owner lock and remove under the root lock. If the root lock is
        // unavailable, dropping `lock` at the end lets the next sweep retry the removal.
        if let Ok(_root_lock) = lock_root(&self.root) {
            self.lock = None;
            if let Some(path) = self.path.take() {
                let _ = remove_session(&path);
            }
        }
    }
}

#[derive(Debug)]
pub enum ScratchError {
    NotDirectory {
        path: PathBuf,
    },
    Symlink {
        path: PathBuf,
    },
    NotOwned {
        path: PathBuf,
    },
    InsecureMode {
        path: PathBuf,
        mode: u64,
    },
    UnsafePath {
        path: PathBuf,
    },
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

impl std::fmt::Display for ScratchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotDirectory { path } => write!(formatter, "not a directory: {}", path.display()),
            Self::Symlink { path } => write!(formatter, "symlink or reparse point: {}", path.display()),
            Self::NotOwned { path } => write!(formatter, "not owned by this user: {}", path.display()),
            Self::InsecureMode { path, mode } => {
                write!(formatter, "mode {mode:04o} is not private: {}", path.display())
            }
            Self::UnsafePath { path } => write!(formatter, "unsafe scratch path: {}", path.display()),
            Self::Io { action, path, source } => write!(formatter, "cannot {action} {}: {source}", path.display()),
        }
    }
}

impl std::error::Error for ScratchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ScratchError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn scratch_directory_name() -> String {
    #[cfg(unix)]
    {
        // v2: the locked-session format. The previous leaf is left untouched so a new
        // standalone lookup cannot delete a live session created by an older build.
        format!("ente-{}-converter-v2", rustix::process::geteuid().as_raw())
    }
    #[cfg(not(unix))]
    {
        "ente-converter-v2".to_owned()
    }
}

fn normalize_root(path: &Path) -> Result<PathBuf, ScratchError> {
    use std::path::Component;
    let normalized: PathBuf = path.components().collect();
    if normalized.as_os_str().is_empty()
        || normalized.parent().is_none()
        || normalized.components().any(|part| part == Component::ParentDir)
    {
        return Err(ScratchError::UnsafePath { path: normalized });
    }
    let absolute = if normalized.is_absolute() {
        normalized
    } else {
        env::current_dir()
            .map_err(|error| io_error("resolve scratch root", path, error))?
            .join(normalized)
    };
    if absolute.is_absolute() {
        Ok(absolute)
    } else {
        Err(ScratchError::UnsafePath { path: absolute })
    }
}

fn check_name(name: &str) -> Result<(), ScratchError> {
    let valid = !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !is_reserved_windows_name(name)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
    if valid {
        Ok(())
    } else {
        Err(ScratchError::UnsafePath {
            path: PathBuf::from(name),
        })
    }
}

fn is_reserved_windows_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem[3..].parse::<u8>().is_ok_and(|n| (1..=9).contains(&n)))
}

fn io_error(action: &'static str, path: &Path, source: io::Error) -> ScratchError {
    ScratchError::Io {
        action,
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
thread_local! {
    static FAIL_NEXT_REMOVAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_NEXT_SESSION_LOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn fail_next_removal() {
    FAIL_NEXT_REMOVAL.with(|fault| fault.set(true));
}

#[cfg(test)]
pub(crate) fn fail_next_session_lock() {
    FAIL_NEXT_SESSION_LOCK.with(|fault| fault.set(true));
}

fn remove_session(path: &Path) -> Result<(), ScratchError> {
    #[cfg(test)]
    if FAIL_NEXT_REMOVAL.with(|fault| fault.replace(false)) {
        return Err(ScratchError::Io {
            action: "remove scratch session",
            path: path.to_path_buf(),
            source: io::Error::from(io::ErrorKind::PermissionDenied),
        });
    }
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error("remove scratch session", path, error)),
    }
}

/// Cleanup is best effort: another process may own the sweep, and a failure must never stop
/// a caller from opening a valid root. The next open/start retries.
fn sweep_best_effort(root: &Path) {
    match try_lock_root(root) {
        Ok(Some(_root_lock)) => {
            if let Err(error) = sweep_entries(root) {
                log::warn!("converter scratch sweep failed: {error}");
            }
        }
        Ok(None) => log::debug!("converter scratch sweep skipped: root is busy"),
        Err(error) => log::warn!("converter scratch sweep lock failed: {error}"),
    }
}

#[cfg(unix)]
fn prepare_unix(path: &Path) -> Result<ScratchRoot, ScratchError> {
    prepare_unix_for_owner(path, rustix::process::geteuid().as_raw())
}

#[cfg(unix)]
fn prepare_unix_for_owner(root: &Path, owner: u32) -> Result<ScratchRoot, ScratchError> {
    match create_root(root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            // Linux reports ENOTDIR, not ELOOP, for O_NOFOLLOW|O_DIRECTORY on a symlink.
            // Refuse it here as well so the typed reason stays precise and the target is
            // never swept; the no-follow open below remains authoritative.
            let metadata = fs::symlink_metadata(root).map_err(|error| io_error("inspect scratch root", root, error))?;
            if metadata.file_type().is_symlink() {
                return Err(ScratchError::Symlink {
                    path: root.to_path_buf(),
                });
            }
        }
        Err(error) => return Err(io_error("create scratch root", root, error)),
    }
    let dir = open_directory(root)?;
    validate_directory(&dir, root, owner)?;
    sweep_best_effort(root);
    Ok(ScratchRoot {
        path: root.to_path_buf(),
        dir,
        owner,
    })
}

#[cfg(unix)]
fn create_root(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    builder.create(path)
}

#[cfg(unix)]
fn session_unix(root: &ScratchRoot, label: &str) -> Result<ScratchSession, ScratchError> {
    use rustix::fs::{Mode, OFlags, mkdirat, openat};
    let path = root.path.join(label);
    mkdirat(&root.dir, label, Mode::RWXU)
        .map_err(|error| io_error("create scratch session", &path, io::Error::from(error)))?;
    let dir = openat(
        &root.dir,
        label,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| open_directory_error(&path, error))?;
    validate_directory(&dir, &path, root.owner)?;
    let mut session = ScratchSession {
        root: root.path.clone(),
        path: Some(path),
        lock: None,
        dir,
    };
    match lock_session(&session) {
        Ok(lock) => {
            session.lock = Some(lock);
            Ok(session)
        }
        Err(error) => {
            // The caller still holds the root lock. Remove the partial session here so
            // its destructor does not try to reacquire that same lock and deadlock.
            if let Some(path) = session.path.take() {
                let _ = remove_session(&path);
            }
            Err(error)
        }
    }
}

#[cfg(unix)]
fn open_directory(path: &Path) -> Result<std::os::fd::OwnedFd, ScratchError> {
    use rustix::fs::{Mode, OFlags, open};
    open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| open_directory_error(path, error))
}

#[cfg(unix)]
fn open_directory_error(path: &Path, error: rustix::io::Errno) -> ScratchError {
    if error == rustix::io::Errno::LOOP || error == rustix::io::Errno::MLINK {
        ScratchError::Symlink {
            path: path.to_path_buf(),
        }
    } else if error == rustix::io::Errno::NOTDIR {
        ScratchError::NotDirectory {
            path: path.to_path_buf(),
        }
    } else {
        io_error("open scratch directory", path, io::Error::from(error))
    }
}

#[cfg(unix)]
fn validate_directory(dir: &std::os::fd::OwnedFd, path: &Path, owner: u32) -> Result<(), ScratchError> {
    use rustix::fs::{FileType, fstat};
    let metadata = fstat(dir).map_err(|error| io_error("inspect scratch directory", path, io::Error::from(error)))?;
    if FileType::from_raw_mode(metadata.st_mode) != FileType::Directory {
        return Err(ScratchError::NotDirectory {
            path: path.to_path_buf(),
        });
    }
    if metadata.st_uid != owner {
        return Err(ScratchError::NotOwned {
            path: path.to_path_buf(),
        });
    }
    if metadata.st_mode & 0o7777 != 0o700 {
        return Err(ScratchError::InsecureMode {
            path: path.to_path_buf(),
            mode: u64::from(metadata.st_mode & 0o7777),
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn prepare_windows(root: &Path) -> Result<ScratchRoot, ScratchError> {
    match fs::create_dir(root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(io_error("create scratch root", root, error)),
    }
    inspect_directory(root)?;
    sweep_best_effort(root);
    Ok(ScratchRoot {
        path: root.to_path_buf(),
    })
}

#[cfg(not(unix))]
fn session_windows(root: &ScratchRoot, label: &str) -> Result<ScratchSession, ScratchError> {
    let path = root.path.join(label);
    fs::create_dir(&path).map_err(|error| io_error("create scratch session", &path, error))?;
    inspect_directory(&path)?;
    let mut session = ScratchSession {
        root: root.path.clone(),
        path: Some(path),
        lock: None,
    };
    match lock_session(&session) {
        Ok(lock) => {
            session.lock = Some(lock);
            Ok(session)
        }
        Err(error) => {
            // The caller still holds the root lock; remove the partial session here so
            // its destructor cannot reacquire the same lock and deadlock.
            if let Some(path) = session.path.take() {
                let _ = remove_session(&path);
            }
            Err(error)
        }
    }
}

#[cfg(not(unix))]
fn inspect_directory(path: &Path) -> Result<(), ScratchError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| io_error("inspect scratch directory", path, error))?;
    if metadata.file_type().is_symlink() || windows_attributes(&metadata) & 0x400 != 0 {
        return Err(ScratchError::Symlink {
            path: path.to_path_buf(),
        });
    }
    if !metadata.is_dir() {
        return Err(ScratchError::NotDirectory {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

fn open_root_lock(root: &Path) -> Result<(File, PathBuf), ScratchError> {
    let path = root.join(ROOT_LOCK_NAME);
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(&path)
        .map_err(|error| io_error("open scratch root lock", &path, error))?;
    Ok((file, path))
}

#[cfg(test)]
pub(crate) fn hold_root_lock_for_test(root: &Path) -> File {
    lock_root(root).expect("test root lock")
}

fn lock_root(root: &Path) -> Result<File, ScratchError> {
    let (file, path) = open_root_lock(root)?;
    file.lock()
        .map_err(|error| io_error("lock scratch root", &path, error))?;
    Ok(file)
}

/// Non-blocking root lock. `Ok(None)` means another sweep or session creation owns it.
fn try_lock_root(root: &Path) -> Result<Option<File>, ScratchError> {
    let (file, path) = open_root_lock(root)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(io_error("lock scratch root", &path, error)),
    }
}

fn lock_session(session: &ScratchSession) -> Result<File, ScratchError> {
    let path = session.path().join("owner.lock");
    #[cfg(test)]
    if FAIL_NEXT_SESSION_LOCK.with(|fault| fault.replace(false)) {
        return Err(io_error(
            "lock scratch session",
            &path,
            io::Error::from(io::ErrorKind::PermissionDenied),
        ));
    }
    let file = session.create_file("owner.lock")?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(io_error(
            "lock scratch session",
            &path,
            io::Error::from(io::ErrorKind::AlreadyExists),
        )),
        Err(std::fs::TryLockError::Error(error)) => Err(io_error("lock scratch session", &path, error)),
    }
}

fn session_is_live(path: &Path) -> Result<bool, ScratchError> {
    let lock_path = path.join("owner.lock");
    let file = match fs::OpenOptions::new().read(true).write(true).open(&lock_path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io_error("inspect scratch session lock", &lock_path, error)),
    };
    match file.try_lock() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(error)) => Err(io_error("lock scratch session", &lock_path, error)),
    }
}

fn sweep_entries(path: &Path) -> Result<(), ScratchError> {
    let (mut paths, mut first_error) = collect_sweep_batch(path)?;
    paths.sort();
    let deadline = Instant::now() + SWEEP_BUDGET;
    for entry_path in paths {
        if Instant::now() >= deadline {
            first_error.get_or_insert_with(|| {
                io_error(
                    "sweep scratch root",
                    path,
                    io::Error::other("scratch sweep budget exceeded"),
                )
            });
            break;
        }
        let metadata = match fs::symlink_metadata(&entry_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                first_error.get_or_insert_with(|| io_error("inspect scratch entry", &entry_path, error));
                continue;
            }
        };
        if metadata.is_dir() && !metadata.file_type().is_symlink() && windows_attributes(&metadata) & 0x400 == 0 {
            match session_is_live(&entry_path) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => {
                    first_error.get_or_insert(error);
                    continue;
                }
            }
            if let Err(error) = fs::remove_dir_all(&entry_path)
                && error.kind() != io::ErrorKind::NotFound
            {
                first_error.get_or_insert_with(|| io_error("remove stale scratch entry", &entry_path, error));
            }
        } else {
            let removal = if windows_attributes(&metadata) & 0x10 != 0 {
                fs::remove_dir(&entry_path)
            } else {
                fs::remove_file(&entry_path)
            };
            if let Err(error) = removal
                && error.kind() != io::ErrorKind::NotFound
            {
                first_error.get_or_insert_with(|| io_error("remove stale scratch entry", &entry_path, error));
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// List this sweep's batch: every entry except the root lock, capped by the sweep bound.
/// No clock is read here, so the bound is exact no matter how slow the filesystem is; the
/// caller removes the batch within `SWEEP_BUDGET`. A directory read failure is returned,
/// while per-entry failures are reported alongside the batch and still allow a sweep.
fn collect_sweep_batch(path: &Path) -> Result<(Vec<PathBuf>, Option<ScratchError>), ScratchError> {
    let entries = fs::read_dir(path).map_err(|error| io_error("read scratch root", path, error))?;
    let listed = entries.filter_map(|entry| match entry {
        Ok(entry) => {
            let entry_path = entry.path();
            (entry_path.file_name() != Some(OsStr::new(ROOT_LOCK_NAME))).then_some(Ok(entry_path))
        }
        Err(error) => Some(Err(error)),
    });
    Ok(apply_sweep_bound(path, listed))
}

/// Split a root listing into this sweep's batch. The batch holds at most
/// `MAX_SWEEP_ENTRIES` / `MAX_SWEEP_PATH_BYTES`; anything beyond is left for a later
/// sweep and reported as the bound error. The listing is consumed lazily, so an over-full
/// root never materialises more than one batch. Pure: no clock, no IO.
fn apply_sweep_bound(
    root: &Path,
    listed: impl IntoIterator<Item = Result<PathBuf, io::Error>>,
) -> (Vec<PathBuf>, Option<ScratchError>) {
    let mut paths = Vec::new();
    let mut path_bytes = 0usize;
    let mut bound = None;
    for entry in listed {
        match entry {
            Ok(entry_path) => {
                path_bytes = path_bytes.saturating_add(entry_path.as_os_str().len());
                if paths.len() >= MAX_SWEEP_ENTRIES || path_bytes > MAX_SWEEP_PATH_BYTES {
                    bound.get_or_insert_with(|| {
                        io_error(
                            "read scratch root",
                            root,
                            io::Error::other("scratch root exceeds the sweep bound"),
                        )
                    });
                    break;
                }
                paths.push(entry_path);
            }
            Err(error) => {
                bound.get_or_insert_with(|| io_error("read scratch entry", root, error));
            }
        }
    }
    (paths, bound)
}

fn windows_attributes(metadata: &fs::Metadata) -> u32 {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes()
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        0
    }
}

#[cfg(test)]
#[path = "scratch_tests.rs"]
mod tests;
