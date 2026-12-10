//! The agent protocol plumbing: command parsing, secret handling, assertion matching
//! and the run-dir evidence files. The live session itself lives in `driver.rs`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ente_feature_auth::Secret;
use ente_sync::Config;
use rune::{Key, Mods};

use crate::options::Options;
use crate::{Root, State};

/// Create the evidence directory: the operator's `--run-dir` as given, else a fresh
/// private temp dir. The default path is created exclusively (`create_dir`, never
/// `create_dir_all`): on a shared temp filesystem another local user must not be able
/// to precreate the directory or plant a `transcript.jsonl` symlink inside it.
/// An explicit `--run-dir` gets the same protection: a symlink the operator could
/// have planted in any component (including a trailing-slash `link/`) or a
/// foreign-owned dir is refused before anything is written under it. A system
/// ancestor symlink the operator could not have planted (macOS `/var` ->
/// `private/var`) is tolerated (see `system_symlink`).
pub fn make_run_dir(requested: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(dir) = requested {
        // Check every component without a trailing slash: `symlink_metadata("link/")`
        // follows the link, so the full path alone cannot catch it.
        reject_symlink_components(&dir)?;
        // A preexisting path must be the operator's own dir, never a planted link.
        if let Ok(meta) = std::fs::symlink_metadata(&dir) {
            if meta.is_symlink() {
                return Err(format!("run dir {} must not be a symlink", dir.display()));
            }
            check_owner(&dir, &meta)?;
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("run dir {}: {e}", dir.display()))?;
        // Re-check after creating: a just-created dir is ours, but an ancestor
        // planted between the check and the create would have been followed.
        reject_symlink_components(&dir)?;
        // Re-stat after creating: a just-created dir is ours; a preexisting one
        // must be, or the evidence would land where someone else can read it.
        let meta = std::fs::symlink_metadata(&dir).map_err(|e| format!("run dir {}: {e}", dir.display()))?;
        if meta.is_symlink() {
            return Err(format!("run dir {} must not be a symlink", dir.display()));
        }
        check_owner(&dir, &meta)?;
        return Ok(dir);
    }
    // Bounded attempts; the pid plus a counter makes collision essentially impossible,
    // and exclusivity turns the residue into an error instead of a reuse.
    for n in 0..1000u32 {
        let dir = std::env::temp_dir().join(format!("ente-agent-{}-{n}", std::process::id()));
        match private_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("run dir {}: {e}", dir.display())),
        }
    }
    Err("could not create a fresh run dir".into())
}

/// Create a directory readable only by its owner. Exclusivity (`create`, not
/// `create_all`) is the point: a preexisting path is someone else's.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(dir)
    }
}

/// Refuse a run dir owned by another user: evidence files must never land where
/// someone else planted the directory.
#[cfg(unix)]
fn check_owner(dir: &Path, meta: &std::fs::Metadata) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt as _;
    if meta.uid() != rustix::process::getuid().as_raw() {
        return Err(format!("run dir {} is not owned by this user", dir.display()));
    }
    Ok(())
}

/// Reject a `--run-dir` with a planted symlink in any component. The walk rebuilds
/// each prefix without a trailing slash, so `link/` (whose `symlink_metadata`
/// follows the link) is still caught. `..` is refused: it would escape the
/// checked prefixes. A system ancestor symlink the operator could not have
/// planted (macOS `/var` -> `private/var`) is tolerated: refusing it would
/// reject `--run-dir "$(mktemp -d)"` on every Mac.
pub(crate) fn reject_symlink_components(dir: &Path) -> Result<(), String> {
    use std::path::Component;
    let mut prefix = PathBuf::new();
    for component in dir.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                prefix.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!("run dir {} must not contain `..`", dir.display()));
            }
            Component::Normal(part) => {
                prefix.push(part);
                if let Ok(meta) = std::fs::symlink_metadata(&prefix)
                    && meta.is_symlink()
                    && !tolerated_system_symlink(&prefix, &meta)
                {
                    return Err(format!(
                        "run dir {} must not be a symlink (component {})",
                        dir.display(),
                        prefix.display()
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Whether a symlinked run-dir component is a system ancestor the operator
/// could not have planted: a root-owned link inside a root-owned directory
/// nobody else can write to. Anything the operator (or another local user)
/// could have created — an owned link, or a link in a writable dir like
/// `/tmp` — is refused. An unreadable parent stats as refused (fail closed).
#[cfg(unix)]
fn tolerated_system_symlink(link: &Path, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let parent = link.parent().unwrap_or(Path::new(""));
    let Ok(parent_meta) = std::fs::metadata(parent) else {
        return false;
    };
    system_symlink(meta.uid(), parent_meta.uid(), parent_meta.mode())
}

/// No system ancestors on Windows: every symlink component is refused.
#[cfg(not(unix))]
fn tolerated_system_symlink(_link: &Path, _meta: &std::fs::Metadata) -> bool {
    false
}

/// Whether a symlinked component is a system ancestor the operator could not
/// have planted (macOS `/var` -> `private/var`): a root-owned link in a
/// root-owned directory with no group/other write bit. Pure over the two
/// `stat`s so the macOS shape is unit-testable without a Mac (see
/// `system_ancestor_symlinks_are_tolerated_but_user_planted_ones_are_not`).
pub(crate) fn system_symlink(link_uid: u32, parent_uid: u32, parent_mode: u32) -> bool {
    link_uid == 0 && parent_uid == 0 && parent_mode & 0o022 == 0
}

#[cfg(not(unix))]
fn check_owner(_dir: &Path, _meta: &std::fs::Metadata) -> Result<(), String> {
    Ok(())
}

/// Open the transcript sink, readable only by its owner. On unix the open itself
/// refuses a planted symlink (`O_NOFOLLOW`), so a link swapped in after the
/// check cannot redirect the truncate; on Windows the pre-check below plus the
/// owner-verified dir is the whole protection. An existing regular file is
/// truncated as fresh evidence for this run (the dir itself is owner-verified
/// above).
pub fn open_transcript(run_dir: &Path) -> Result<Mutex<std::fs::File>, String> {
    let path = run_dir.join("transcript.jsonl");
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink()) {
        return Err(format!("transcript {} must not be a symlink", path.display()));
    }
    let file = open_transcript_file(&path)?;
    restrict_file(&path)?;
    Ok(Mutex::new(file))
}

/// Open the transcript file itself. On unix the open refuses a planted symlink
/// itself (`O_NOFOLLOW`), closing the swap-in-after-the-check race the
/// pre-check in `open_transcript` leaves. On Windows no `O_NOFOLLOW` open
/// exists, so the pre-check plus the owner-verified run dir is the whole
/// protection (see `open_transcript_file_std`). Split out from `open_transcript`
/// so tests pin the unix flag directly, bypassing the pre-check above.
pub(crate) fn open_transcript_file(path: &Path) -> Result<std::fs::File, String> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags};
        let fd = rustix::fs::open(
            path,
            OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|e| format!("transcript {}: {e}", path.display()))?;
        Ok(std::fs::File::from(fd))
    }
    #[cfg(not(unix))]
    {
        open_transcript_file_std(path)
    }
}

/// Open-or-create without following a planted link, over plain `std`: the
/// Windows transcript path, where no `O_NOFOLLOW` open exists. Refuses a
/// symlink up front (the run dir itself is owner-verified, so only a link
/// planted between the check and the create remains); an existing regular file
/// truncates as fresh evidence for this run. Shared with unix tests so the
/// refusal is pinned where it can run.
#[cfg(any(not(unix), test))]
pub(crate) fn open_transcript_file_std(path: &Path) -> Result<std::fs::File, String> {
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()) {
        return Err(format!("transcript {} must not be a symlink", path.display()));
    }
    std::fs::File::create(path).map_err(|e| format!("transcript {}: {e}", path.display()))
}

/// Hold an evidence file private to its owner: the transcript after opening,
/// PNG snapshots after `write_png` (which cannot set the mode itself).
pub(crate) fn restrict_file(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("evidence {}: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Write an evidence file (`final.json`) readable only by its owner. The bytes
/// stage to a privately created temp file and rename into place: renaming
/// replaces a planted `final.json` symlink itself instead of truncating its
/// target. On unix the staging file is 0600 at creation (`O_NOFOLLOW`), so no
/// 0644 window ever exists; on Windows (no `O_NOFOLLOW`) it is created
/// exclusively and inherits the owner-verified dir's ACLs, with the same
/// replace-don't-follow rename.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = path
            .parent()
            .ok_or_else(|| format!("evidence {} has no parent", path.display()))?;
        // Reason: `rustix` (already a dependency) creates 0600 exclusively with
        // `O_NOFOLLOW`, so the staging file is private from the first byte;
        // `rename` then replaces a planted link without following it.
        for _ in 0..100u32 {
            let attempt = COUNTER.fetch_add(1, Ordering::Relaxed);
            let tmp = dir.join(format!(".final-{}-{attempt}.tmp", std::process::id()));
            let fd = match rustix::fs::open(
                &tmp,
                rustix::fs::OFlags::WRONLY
                    | rustix::fs::OFlags::CREATE
                    | rustix::fs::OFlags::EXCL
                    | rustix::fs::OFlags::NOFOLLOW
                    | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            ) {
                Ok(fd) => fd,
                Err(rustix::io::Errno::EXIST) => continue,
                Err(e) => return Err(format!("evidence {}: {e}", path.display())),
            };
            let staged = std::fs::File::from(fd);
            let write_result = (|| -> std::io::Result<()> {
                use std::io::Write as _;
                let mut staged = staged;
                staged.write_all(bytes)?;
                staged.flush()?;
                Ok(())
            })();
            if let Err(e) = write_result {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("evidence {}: {e}", path.display()));
            }
            if let Err(e) = std::fs::rename(&tmp, path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("evidence {}: {e}", path.display()));
            }
            // The staged temp was 0600; the rename keeps that mode.
            return restrict_file(path);
        }
        Err(format!(
            "evidence {}: could not stage a private temp file",
            path.display()
        ))
    }
    #[cfg(not(unix))]
    {
        write_private_std(path, bytes)
    }
}

/// Stage-then-rename over plain `std`: the Windows evidence path, where no
/// `O_NOFOLLOW` open exists. The staging file is created exclusively
/// (`create_new`, so a planted name is never reused) and `rename` replaces a
/// planted destination link instead of following it. Shared with unix tests so
/// the replace-don't-follow guarantee is pinned where it can run; the unix
/// path above additionally forces 0600-at-creation with `O_NOFOLLOW`.
#[cfg(any(not(unix), test))]
pub(crate) fn write_private_std(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = path
        .parent()
        .ok_or_else(|| format!("evidence {} has no parent", path.display()))?;
    for _ in 0..100u32 {
        let attempt = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".final-{}-{attempt}.tmp", std::process::id()));
        // Reason: `create_new` (not `create`) turns a planted staging name into
        // an error instead of a reuse; `rename` then replaces a planted
        // destination link without following it.
        let staged = match std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(staged) => staged,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("evidence {}: {e}", path.display())),
        };
        let write_result = (|| -> std::io::Result<()> {
            use std::io::Write as _;
            let mut staged = staged;
            staged.write_all(bytes)?;
            staged.flush()?;
            Ok(())
        })();
        if let Err(e) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("evidence {}: {e}", path.display()));
        }
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("evidence {}: {e}", path.display()));
        }
        return restrict_file(path);
    }
    Err(format!(
        "evidence {}: could not stage a private temp file",
        path.display()
    ))
}

/// Append a command/reply line to the transcript; a failed write aborts the run
/// instead of recording success without evidence.
pub fn record_line(transcript: &Mutex<std::fs::File>, dir: &str, value: &serde_json::Value) -> std::io::Result<()> {
    let value = if dir == "in" {
        crate::agent::scrub_command(value)
    } else {
        value.clone()
    };
    crate::agent::write_line(transcript, &serde_json::json!({dir: value}).to_string())
}

/// Snapshot every `ENTE_TEST_*` variable once at startup; later exports never apply,
/// so a recorded script replays against the same secrets. Reads through `vars_os` so
/// an unrelated non-Unicode entry cannot abort startup; undecodable values are skipped.
/// Values live in redacting, zeroizing [`Secret`] buffers, never plain `String`s.
pub(crate) fn snapshot_secrets() -> HashMap<String, Secret> {
    std::env::vars_os()
        .filter_map(|(name, value)| {
            let name = name.into_string().ok()?;
            if !valid_secret_name(&name) {
                return None;
            }
            match value.into_string() {
                Ok(secret) => Some((name, Secret::new(secret))),
                Err(_) => {
                    eprintln!("ente-desktop --agent: ignoring undecodable ${name}");
                    None
                }
            }
        })
        .collect()
}

/// Only `^ENTE_TEST_[A-Z_]+$` names resolve.
pub(crate) fn valid_secret_name(name: &str) -> bool {
    name.starts_with("ENTE_TEST_")
        && name.len() > "ENTE_TEST_".len()
        && name
            .bytes()
            .skip("ENTE_TEST_".len())
            .all(|b| b == b'_' || b.is_ascii_uppercase())
}

/// Whether a `type_env` variable holds a secret. Fail-closed: only the known
/// plain names paste anywhere; every other `ENTE_TEST_*` name is a secret and
/// needs a secure destination (see `Driver::secret_destination_ok`), so a new
/// variable can never leak through a plain field by default.
pub(crate) fn is_secret_var(name: &str) -> bool {
    !matches!(name, "ENTE_TEST_EMAIL" | "ENTE_TEST_HOST")
}

/// Build the engine config (scratch dirs, else `Config::standard`).
pub(crate) fn engine_config(options: &Options, endpoint: &str, scratch: &Path) -> Result<Config, String> {
    if options.mock {
        let base = options.profile_dir.clone().unwrap_or_else(|| scratch.to_path_buf());
        std::fs::create_dir_all(&base).map_err(|e| format!("mock profile {}: {e}", base.display()))?;
        return Ok(Config {
            endpoint: endpoint.to_string(),
            data_dir: base.join("data"),
            cache_dir: base.join("cache"),
            thumbnail_cache_bytes: 1024 * 1024,
            plaintext_session_fallback: true,
        });
    }
    if let Some(dir) = &options.profile_dir {
        std::fs::create_dir_all(dir).map_err(|e| format!("profile dir {}: {e}", dir.display()))?;
        return Ok(Config {
            endpoint: endpoint.to_string(),
            data_dir: dir.join("data"),
            cache_dir: dir.join("cache"),
            thumbnail_cache_bytes: 512 * 1024 * 1024,
            plaintext_session_fallback: false,
        });
    }
    Config::standard().map_err(|e| format!("{e:#}"))
}

/// Parse a `{"name": ...}` key plus optional held modifiers.
pub(crate) fn parse_key(name: &str) -> Result<Key, String> {
    let key = match name {
        "Enter" => Key::Enter,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        "Tab" => Key::Tab,
        "Escape" => Key::Escape,
        "Left" => Key::Left,
        "Right" => Key::Right,
        "Up" => Key::Up,
        "Down" => Key::Down,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "Insert" => Key::Insert,
        "Space" => Key::Text(" ".into()),
        _ if name.len() == 1 => Key::Text(name.to_string()),
        _ if name.starts_with('F') => {
            // The name is never echoed: a mistyped `key` name can carry secret text,
            // which would otherwise land in the reply and the transcript.
            let n: u8 = name[1..].parse().map_err(|_| "unknown function key".to_string())?;
            if (1..=24).contains(&n) {
                Key::Function(n)
            } else {
                return Err("unknown function key".into());
            }
        }
        _ => return Err("unknown key".into()),
    };
    Ok(key)
}

/// Parse held modifiers; everything defaults to released.
pub(crate) fn parse_mods(mods: Option<&serde_json::Value>) -> Result<Mods, String> {
    let flag = |name: &str| {
        mods.and_then(|m| m.get(name))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    Ok(Mods {
        shift: flag("shift"),
        cmd: flag("cmd"),
        alt: flag("alt"),
        ctrl: flag("ctrl"),
        logo: flag("logo"),
    })
}

/// Whether an `expect.state` object matches (gallery and upload compared
/// field-wise, so a script can pin the session state without pinning every
/// counter beside it).
pub(crate) fn expect_state_matches(expected: &serde_json::Value, actual: &serde_json::Value) -> bool {
    let Some(expected) = expected.as_object() else {
        return false;
    };
    expected.iter().all(|(key, value)| {
        if key == "gallery" || key == "upload" || key == "trash" || key == "archive" {
            let (Some(want), Some(got)) = (value.as_object(), actual.get(key).and_then(|g| g.as_object())) else {
                return false;
            };
            want.iter().all(|(field, shape)| got.get(field) == Some(shape))
        } else {
            actual.get(key) == Some(value)
        }
    })
}

/// Reject unknown top-level command fields before dispatch, so a typo (`"dy"` on
/// `tree`, a renamed predicate) fails loudly instead of silently doing less.
/// Every command also accepts `cmd` and `expect`.
pub(crate) fn check_command_fields(command: &serde_json::Value) -> Result<(), String> {
    let cmd = command
        .get("cmd")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let allowed: &[&str] = match cmd {
        "tree" | "a11y" | "state" | "quit" => &["cmd", "expect"],
        "find" | "tap" | "move" => &["cmd", "expect", "key", "key_prefix", "text", "label", "x", "y"],
        "drag" => &["cmd", "expect", "from", "dy", "dx", "steps"],
        "wheel" => &["cmd", "expect", "dy", "dx", "x", "y"],
        "key" => &["cmd", "expect", "name", "mods"],
        "type" => &["cmd", "expect", "text"],
        "type_env" => &["cmd", "expect", "var"],
        "resize" => &["cmd", "expect", "w", "h"],
        "wait" => &["cmd", "expect", "for", "timeout_ms"],
        "drop_files" => &["cmd", "expect", "paths"],
        "snap" => &["cmd", "expect", "path"],
        _ => &["cmd", "expect"],
    };
    if let Some(object) = command.as_object() {
        for key in object.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(format!("unknown field \"{key}\" for cmd \"{cmd}\""));
            }
        }
    }
    Ok(())
}

/// Whether the presented auth state counts as signed in for gallery-seed
/// purposes. The sign-out confirmation, its progress overlay and the refused-logout
/// notice all keep the old session, so leaving them must not re-arm the fixture
/// reseed and wipe the gallery on cancel.
pub(crate) fn seed_signed_in(auth: &ente_feature_auth::AuthState) -> bool {
    use ente_feature_auth::AuthState;
    matches!(
        auth,
        AuthState::SignedIn(_)
            | AuthState::SigningOutConfirm(_)
            | AuthState::SigningOutInProgress(_)
            | AuthState::SignOutNotAdmitted(_)
    )
}
/// Reject `expect` values that `check_expect` would skip without evaluating, so a
/// malformed expectation cannot pass: the value must be a non-empty object of
/// known predicates with at least one field per object and a non-empty needle per
/// substring check. An empty object would pass every command, silently removing
/// the assertion the script thought it had.
pub(crate) fn validate_expect(expect: &serde_json::Value) -> Result<(), String> {
    let object = expect.as_object().ok_or("expect must be a JSON object".to_string())?;
    if object.is_empty() {
        return Err("expect must not be empty".to_string());
    }
    for (key, value) in object {
        match key.as_str() {
            "state" => {
                let state = value.as_object().ok_or("expect.state must be an object".to_string())?;
                if state.is_empty() {
                    return Err("expect.state must not be empty".to_string());
                }
                if let Some(gallery) = state.get("gallery") {
                    let gallery = gallery
                        .as_object()
                        .ok_or("expect.state.gallery must be an object".to_string())?;
                    if gallery.is_empty() {
                        return Err("expect.state.gallery must not be empty".to_string());
                    }
                }
                if let Some(upload) = state.get("upload") {
                    let upload = upload
                        .as_object()
                        .ok_or("expect.state.upload must be an object".to_string())?;
                    if upload.is_empty() {
                        return Err("expect.state.upload must not be empty".to_string());
                    }
                }
                for key in ["trash", "archive"] {
                    if let Some(screen) = state.get(key) {
                        let screen = screen
                            .as_object()
                            .ok_or_else(|| format!("expect.state.{key} must be an object"))?;
                        if screen.is_empty() {
                            return Err(format!("expect.state.{key} must not be empty"));
                        }
                    }
                }
            }
            "tree_contains" | "a11y_contains" if value.as_str().is_some_and(|needle| !needle.is_empty()) => {}
            "tree_contains" | "a11y_contains" if value.is_string() => {
                return Err(format!("expect.{key} must not be empty"));
            }
            "tree_contains" | "a11y_contains" => {
                return Err(format!("expect.{key} must be a string"));
            }
            "focus" if value.is_null() || value.is_string() => {}
            "focus" => return Err("expect.focus must be a string or null".into()),
            other => return Err(format!("unknown expect predicate: {other}")),
        }
    }
    Ok(())
}

/// Whether a key is exactly one OTP/code box (`auth-code-0` … `auth-code-5`).
/// The parent `auth-code-screen` shares the prefix but is not a box: matching it
/// would redact the heading and controls.
pub(crate) fn is_otp_box_key(key: &str) -> bool {
    matches!(
        key,
        "auth-code-0" | "auth-code-1" | "auth-code-2" | "auth-code-3" | "auth-code-4" | "auth-code-5"
    )
}

/// Whether an evidence row sits inside an OTP/code box: the box key itself or a
/// path segment under it (`auth-code-0`, ...). Code boxes render entered digits
/// as ordinary text rows, so evidence must redact them (see `tree`).
pub(crate) fn is_code_box_row(key: &Option<String>, path: &str) -> bool {
    key.as_deref().is_some_and(is_otp_box_key) || path.split('/').any(is_otp_box_key)
}

/// Read-only summaries of the presented app: the redacted element tree, the focused
/// key, a content hash for idle detection, and the redacted machine summary. These
/// borrow the runtime; the session in `driver.rs` owns it.
/// One redacted row per element (secure fields carry no text, as in `--tree`;
/// OTP/code-box digits are redacted the same way, since they render as plain text).
pub(crate) fn tree(rt: &rune::Runtime<State>) -> Vec<serde_json::Value> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .map(|e| {
            // reason: OTP digits render as plain text rows under `auth-code-0` … `auth-code-5`; redact
            // them on every evidence path, never only in replies.
            let text = if is_code_box_row(&e.key, &e.path) { None } else { e.text };
            serde_json::json!({
                "key": e.key, "role": e.role, "label": e.label, "text": text,
                "rect": e.rect, "focused": e.focused,
            })
        })
        .collect()
}

/// The accessibility dump with OTP/code-box contents redacted (see `tree`): the
/// entered digits render as node names/values under `auth-code-0` … `auth-code-5` keys.
pub(crate) fn a11y_json(rt: &rune::Runtime<State>) -> serde_json::Value {
    let mut dump = rt.accessibility_json();
    scrub_code_box_nodes(&mut dump, false);
    dump
}

/// Walk an a11y JSON subtree; inside an OTP-box node (or below one), drop
/// the human-readable fields that carry the entered digits. Keys, roles, bounds
/// and states stay, so the dump still shows where the boxes are.
pub(crate) fn scrub_code_box_nodes(node: &mut serde_json::Value, inside: bool) {
    let inside = inside
        || node
            .get("key")
            .and_then(serde_json::Value::as_str)
            .is_some_and(is_otp_box_key);
    let Some(object) = node.as_object_mut() else {
        return;
    };
    if inside {
        for field in ["name", "value", "description"] {
            object.remove(field);
        }
    }
    if let Some(children) = object.get_mut("children")
        && let Some(children) = children.as_array_mut()
    {
        for child in children {
            scrub_code_box_nodes(child, inside);
        }
    }
}

pub(crate) fn focus_key(rt: &rune::Runtime<State>) -> Option<String> {
    rt.presented_focus_key().map(str::to_string)
}

/// Whether a tap aimed at `target` lands when `top` is the topmost element at
/// the point. The tap lands on the target itself or on a container it bubbles
/// through, in either direction along the tree path.
pub(crate) fn hit_lands(target: &str, top: &str) -> bool {
    top == target || top.starts_with(&format!("{target}/")) || target.starts_with(&format!("{top}/"))
}

/// Centre and tree path of the first element (tree order) whose key starts with
/// `prefix`, optionally narrowed by label/text substrings. `text` never matches
/// OTP boxes, as in the plain text search. Real gallery tiles are
/// `tile-<file id>`, so a scripted journey that must not embed runtime ids
/// targets the family (`key_prefix: "tile-"`, `label: "Photo"`) instead.
pub(crate) fn prefix_target(
    elements: &[rune::ElementInfo],
    prefix: &str,
    label: Option<&str>,
    text: Option<&str>,
) -> Option<(f32, f32, String, Option<String>)> {
    let hit = elements.iter().find(|e| {
        e.key.as_deref().is_some_and(|k| k.starts_with(prefix))
            && label.is_none_or(|n| e.label.as_ref().is_some_and(|t| t.contains(n)))
            && text.is_none_or(|n| !is_code_box_row(&e.key, &e.path) && e.text.as_ref().is_some_and(|t| t.contains(n)))
    })?;
    let r = hit.rect;
    Some((
        r[0] + r[2] * 0.5,
        r[1] + r[3] * 0.5,
        format!("key_prefix:{prefix}"),
        Some(hit.path.clone()),
    ))
}

/// One drag interpolation step. The fraction comes first: `dx * i` overflows
/// for huge deltas (for example `dx: 1e38`, `steps: 10` overflows on step 4)
/// even though the endpoint is finite.
pub(crate) fn drag_step_pos(x: f32, y: f32, dx: f32, dy: f32, i: u64, steps: u64) -> (f32, f32) {
    let t = i as f32 / steps as f32;
    (x + dx * t, y + dy * t)
}

/// Whether a code box is presented: OTP digits are on screen as pixels, so an
/// automatic failure snap would leak them and the caller skips it.
pub(crate) fn code_box_presented(rt: &rune::Runtime<State>) -> bool {
    rt.elements()
        .into_iter()
        .any(|e| !e.exiting && e.key.as_deref().is_some_and(is_otp_box_key))
}

/// Whether a revealed password is currently on screen: the password field is
/// presented, the view says shown, and the buffer is non-empty, so pixels
/// would show it. The tree and a11y dumps stay redacted either way (a secure
/// field carries no text, hidden or shown), so only the PNG would leak and
/// the `expect` failure path skips its auto snap in exactly this state.
pub(crate) fn password_revealed(rt: &rune::Runtime<State>) -> bool {
    use ente_feature_auth::PasswordShown;
    if rt.state.auth.shown() != PasswordShown::Shown {
        return false;
    }
    if rt.state.auth.password_edit().text.is_empty() {
        return false;
    }
    rt.elements()
        .into_iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(ente_feature_auth::screen::PASSWORD_KEY))
}

/// A hash of the redacted tree for idle comparison. Process-local only: never
/// leaves the driver, so hasher randomization cannot affect transcripts.
pub(crate) fn tree_hash(rt: &rune::Runtime<State>) -> u64 {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    let mut hasher = DefaultHasher::new();
    serde_json::to_string(&tree(rt)).unwrap_or_default().hash(&mut hasher);
    hasher.finish()
}

/// Redacted summary: variant names and counts only, never secrets or tokens.
pub(crate) fn state_summary(rt: &rune::Runtime<State>) -> serde_json::Value {
    use ente_feature_auth::AuthState;
    let auth = match rt.state.auth.auth() {
        AuthState::Booting => "Booting",
        AuthState::Email(_) => "Email",
        AuthState::EmailCode { .. } => "EmailCode",
        AuthState::Password { .. } => "Password",
        AuthState::SecondFactor(_) => "SecondFactor",
        AuthState::PasskeyWaiting { .. } => "PasskeyWaiting",
        AuthState::Recovery { .. } => "Recovery",
        AuthState::RecoveryHelp { .. } => "RecoveryHelp",
        AuthState::ChangePassword { .. } => "ChangePassword",
        AuthState::Busy { .. } => "Busy",
        AuthState::Failed { .. } => "Failed",
        AuthState::SignedIn(_) => "SignedIn",
        AuthState::SigningOutConfirm(_) => "SigningOutConfirm",
        AuthState::SigningOutInProgress(_) => "SigningOutInProgress",
        AuthState::SignOutNotAdmitted(_) => "SignOutNotAdmitted",
        AuthState::SignOutFailed => "SignOutFailed",
        AuthState::BootFailed { .. } => "BootFailed",
    };
    let gallery = &rt.state.gallery;
    let stats = gallery.stats();
    let (screen, retryable) = match gallery.screen() {
        ente_feature_gallery::Screen::Grid => ("Grid", None),
        ente_feature_gallery::Screen::Degraded(_) => ("Degraded", None),
        ente_feature_gallery::Screen::Empty => ("Empty", None),
        ente_feature_gallery::Screen::SignedOut => ("SignedOut", None),
        ente_feature_gallery::Screen::Starting => ("Starting", None),
        ente_feature_gallery::Screen::Failed { retryable, .. } => ("Failed", Some(retryable)),
    };
    let mut gallery_json = serde_json::json!({"screen": screen,
        "items": stats.items, "tiles_ready": stats.tiles_ready});
    if let Some(retryable) = retryable {
        gallery_json["retryable"] = retryable.into();
    }
    let mut summary = serde_json::json!({
        "auth": auth, "root": root_name(&rt.state.root()), "gallery": gallery_json,
        "viewer": viewer_name(rt.state.viewer.state()), "upload": super::upload::summary(rt.state.upload.state()),
    });
    if let (Some(summary), Some(extra)) = (
        summary.as_object_mut(),
        crate::trash_link::state_json(&rt.state).as_object().cloned(),
    ) {
        summary.extend(extra);
    }
    summary
}

fn root_name(root: &Root) -> &'static str {
    match root {
        Root::Main => "Main",
        Root::Auth => "Auth",
        Root::Viewer => "Viewer",
    }
}

fn viewer_name(state: &ente_feature_viewer::ViewerState) -> &'static str {
    match state {
        ente_feature_viewer::ViewerState::Closed { .. } => "Closed",
        ente_feature_viewer::ViewerState::Open(_) => "Open",
    }
}
