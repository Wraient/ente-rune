//! Validated private scratch space for the converter helper.
//!
//! The vips/sips adapter writes plaintext paths (`image.ts:18-30`); the official app uses
//! private 0600 files deleted in `finally`. This module owns a fixed `ente-<uid>-converter`
//! leaf below the caller's base: it creates it 0700, refuses an existing non-0700 or
//! foreign-owned directory instead of chmodding it, creates sessions and 0600 files relative
//! to opened handles with `O_EXCL | O_NOFOLLOW`, and sweeps at startup. It does not encrypt
//! the disk backing; that and Windows ACL/owner checks remain slice-10 work. The base parent
//! must be private; multi-instance sweeping is recorded in #62.

use std::env;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

const MAX_NAME_LEN: usize = 128;

pub struct ScratchRoot {
    path: PathBuf,
    #[cfg(unix)]
    dir: std::os::fd::OwnedFd,
    #[cfg(unix)]
    owner: u32,
}

impl ScratchRoot {
    /// Create or open the fixed leaf below `base`, verify it is 0700 and owned by this user,
    /// and remove leftovers; refuse a loose directory. Call once at startup.
    pub fn prepare(base: &Path) -> Result<Self, ScratchError> {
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
    pub fn session(&self, label: &str) -> Result<ScratchSession, ScratchError> {
        check_name(label)?;
        #[cfg(unix)]
        {
            session_unix(self, label)
        }
        #[cfg(not(unix))]
        {
            session_windows(self, label)
        }
    }
}

pub struct ScratchSession {
    path: Option<PathBuf>,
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
    /// Remove the session and report failure; disarm the destructor so a later same-label
    /// session is never removed by this one.
    pub fn close(mut self) -> Result<(), ScratchError> {
        match self.path.take() {
            Some(path) => remove_session(&path),
            None => Ok(()),
        }
    }
}

impl Drop for ScratchSession {
    fn drop(&mut self) {
        // Best effort for a session that was not explicitly closed.
        if let Some(path) = self.path.take() {
            let _ = remove_session(&path);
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
    UnsafeName {
        name: String,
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
            Self::UnsafeName { name } => write!(formatter, "unsafe scratch name: {name:?}"),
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
        format!("ente-{}-converter", rustix::process::geteuid().as_raw())
    }
    #[cfg(not(unix))]
    {
        "ente-converter".to_owned()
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
        Err(ScratchError::UnsafeName { name: name.to_owned() })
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

fn remove_session(path: &Path) -> Result<(), ScratchError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error("remove scratch session", path, error)),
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
    sweep_entries(root)?;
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
    Ok(ScratchSession { path: Some(path), dir })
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
    sweep_entries(root)?;
    Ok(ScratchRoot {
        path: root.to_path_buf(),
    })
}

#[cfg(not(unix))]
fn session_windows(root: &ScratchRoot, label: &str) -> Result<ScratchSession, ScratchError> {
    let path = root.path.join(label);
    fs::create_dir(&path).map_err(|error| io_error("create scratch session", &path, error))?;
    inspect_directory(&path)?;
    Ok(ScratchSession { path: Some(path) })
}

#[cfg(not(unix))]
fn inspect_directory(path: &Path) -> Result<(), ScratchError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| io_error("inspect scratch directory", path, error))?;
    if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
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

fn sweep_entries(path: &Path) -> Result<(), ScratchError> {
    let entries = fs::read_dir(path).map_err(|error| io_error("read scratch root", path, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| io_error("read scratch entry", path, error))?;
        let entry_path = entry.path();
        let metadata =
            fs::symlink_metadata(&entry_path).map_err(|error| io_error("inspect scratch entry", &entry_path, error))?;
        let removal = if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
            if is_directory_link(&metadata) {
                fs::remove_dir(&entry_path)
            } else {
                fs::remove_file(&entry_path)
            }
        } else if metadata.is_dir() {
            fs::remove_dir_all(&entry_path)
        } else {
            fs::remove_file(&entry_path)
        };
        removal.map_err(|error| io_error("remove stale scratch entry", &entry_path, error))?;
    }
    Ok(())
}

fn is_directory_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x10 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

#[cfg(test)]
#[path = "scratch_tests.rs"]
mod tests;
