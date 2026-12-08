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
/// An explicit `--run-dir` gets the same protection: a symlinked or foreign-owned
/// dir is refused before anything is written under it.
pub fn make_run_dir(requested: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(dir) = requested {
        // A preexisting path must be the operator's own dir, never a planted link.
        if let Ok(meta) = std::fs::symlink_metadata(&dir) {
            if meta.is_symlink() {
                return Err(format!("run dir {} must not be a symlink", dir.display()));
            }
            check_owner(&dir, &meta)?;
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("run dir {}: {e}", dir.display()))?;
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

#[cfg(not(unix))]
fn check_owner(_dir: &Path, _meta: &std::fs::Metadata) -> Result<(), String> {
    Ok(())
}

/// Open the transcript sink, readable only by its owner. A planted symlink is
/// refused; an existing regular file is truncated as fresh evidence for this
/// run (the dir itself is owner-verified above).
pub fn open_transcript(run_dir: &Path) -> Result<Mutex<std::fs::File>, String> {
    let path = run_dir.join("transcript.jsonl");
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink()) {
        return Err(format!("transcript {} must not be a symlink", path.display()));
    }
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("transcript {}: {e}", path.display()))?
    };
    #[cfg(not(unix))]
    let file = std::fs::File::create(&path).map_err(|e| format!("transcript {}: {e}", path.display()))?;
    restrict_file(&path)?;
    Ok(Mutex::new(file))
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

/// Write an evidence file (`final.json`) readable only by its owner.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("evidence {}: {e}", path.display()))?;
    restrict_file(path)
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

/// Whether an `expect.state` object matches (gallery compared field-wise).
pub(crate) fn expect_state_matches(expected: &serde_json::Value, actual: &serde_json::Value) -> bool {
    let Some(expected) = expected.as_object() else {
        return false;
    };
    expected.iter().all(|(key, value)| {
        if key == "gallery" {
            let (Some(want), Some(got)) = (value.as_object(), actual.get("gallery").and_then(|g| g.as_object())) else {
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
        "find" | "tap" | "move" => &["cmd", "expect", "key", "text", "label", "x", "y"],
        "drag" => &["cmd", "expect", "from", "dy", "dx", "steps"],
        "wheel" => &["cmd", "expect", "dy", "dx", "x", "y"],
        "key" => &["cmd", "expect", "name", "mods"],
        "type" => &["cmd", "expect", "text"],
        "type_env" => &["cmd", "expect", "var"],
        "resize" => &["cmd", "expect", "w", "h"],
        "wait" => &["cmd", "expect", "for", "timeout_ms"],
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
/// purposes. The sign-out confirmation and its progress overlay keep the old
/// session, so leaving them must not re-arm the fixture reseed and wipe the
/// gallery on cancel.
pub(crate) fn seed_signed_in(auth: &ente_feature_auth::AuthState) -> bool {
    use ente_feature_auth::AuthState;
    matches!(
        auth,
        AuthState::SignedIn(_) | AuthState::SigningOutConfirm(_) | AuthState::SigningOutInProgress(_)
    )
}
/// Reject `expect` values that `check_expect` would skip without evaluating, so a
/// malformed expectation cannot pass: the value must be a non-empty object of
/// known predicates. An empty object would pass every command, silently removing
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
                if let Some(gallery) = state.get("gallery")
                    && !gallery.is_object()
                {
                    return Err("expect.state.gallery must be an object".to_string());
                }
            }
            "tree_contains" | "a11y_contains" if value.is_string() => {}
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

/// Whether an evidence row sits inside an OTP/code box: the box key itself or a
/// path segment under it (`auth-code-0`, ...). Code boxes render entered digits
/// as ordinary text rows, so evidence must redact them (see `tree`).
fn is_code_box_row(key: &Option<String>, path: &str) -> bool {
    key.as_deref().is_some_and(|key| key.starts_with("auth-code-"))
        || path.split('/').any(|segment| segment.starts_with("auth-code-"))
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
            // reason: OTP digits render as plain text rows under `auth-code-*`; redact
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
/// entered digits render as node names/values under `auth-code-*` keys.
pub(crate) fn a11y_json(rt: &rune::Runtime<State>) -> serde_json::Value {
    let mut dump = rt.accessibility_json();
    scrub_code_box_nodes(&mut dump, false);
    dump
}

/// Walk an a11y JSON subtree; inside an `auth-code-*` node (or below one), drop
/// the human-readable fields that carry the entered digits. Keys, roles, bounds
/// and states stay, so the dump still shows where the boxes are.
fn scrub_code_box_nodes(node: &mut serde_json::Value, inside: bool) {
    let inside = inside
        || node
            .get("key")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|key| key.starts_with("auth-code-"));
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
    serde_json::json!({
        "auth": auth, "root": root_name(&rt.state.root()), "gallery": gallery_json,
        "viewer": viewer_name(rt.state.viewer.state()),
    })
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

#[cfg(test)]
mod protocol_tests {
    use super::*;

    #[test]
    fn secret_classification_fails_closed() {
        // The only plain names are the known non-secrets; everything else,
        // including names no suffix list would catch, is a secret.
        assert!(!is_secret_var("ENTE_TEST_EMAIL"));
        assert!(!is_secret_var("ENTE_TEST_HOST"));
        for secret in [
            "ENTE_TEST_PASSWORD",
            "ENTE_TEST_CODE",
            "ENTE_TEST_PIN",
            "ENTE_TEST_TOKEN",
            "ENTE_TEST_PROBE",
            "ENTE_TEST_ANYTHING_NEW",
        ] {
            assert!(is_secret_var(secret), "{secret} must classify as secret");
        }
    }

    #[test]
    fn empty_expect_is_rejected() {
        assert!(validate_expect(&serde_json::json!({})).is_err());
        assert!(validate_expect(&serde_json::json!({"state": {"auth": "SignedIn"}})).is_ok());
    }

    #[test]
    fn unknown_command_fields_are_rejected() {
        // A typo must fail loudly instead of silently doing less.
        assert!(check_command_fields(&serde_json::json!({"cmd": "tree", "dy": 1.0})).is_err());
        assert!(check_command_fields(&serde_json::json!({"cmd": "tap", "key": "k", "bogus": 1})).is_err());
        // A missing required field is dispatch's error, not the field check's.
        assert!(check_command_fields(&serde_json::json!({"cmd": "wait"})).is_ok());
        // Every field the sample scripts use is accepted.
        for command in [
            serde_json::json!({"cmd": "tree"}),
            serde_json::json!({"cmd": "a11y"}),
            serde_json::json!({"cmd": "state"}),
            serde_json::json!({"cmd": "quit"}),
            serde_json::json!({"cmd": "tap", "key": "auth-email"}),
            serde_json::json!({"cmd": "tap", "text": "Login"}),
            serde_json::json!({"cmd": "find", "label": "Email address"}),
            serde_json::json!({"cmd": "tap", "x": 1.0, "y": 2.0}),
            serde_json::json!({"cmd": "move", "key": "k"}),
            serde_json::json!({"cmd": "drag", "from": {"key": "k"}, "dy": -200.0, "steps": 12}),
            serde_json::json!({"cmd": "drag", "from": {"key": "k"}, "dy": 1.0, "dx": 2.0}),
            serde_json::json!({"cmd": "wheel", "dy": 100.0}),
            serde_json::json!({"cmd": "wheel", "dy": 100.0, "dx": 5.0, "x": 10.0, "y": 20.0}),
            serde_json::json!({"cmd": "key", "name": "Enter"}),
            serde_json::json!({"cmd": "type", "text": "x"}),
            serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_EMAIL"}),
            serde_json::json!({"cmd": "resize", "w": 800.0, "h": 600.0}),
            serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 1000}),
            serde_json::json!({"cmd": "wait", "for": {"key": "k"}}),
            serde_json::json!({"cmd": "snap", "path": "/tmp/s.png"}),
            serde_json::json!({"cmd": "snap"}),
        ] {
            assert!(
                check_command_fields(&command).is_ok(),
                "valid command rejected: {command}"
            );
        }
    }

    #[test]
    fn code_box_rows_match_by_key_or_path() {
        assert!(is_code_box_row(&Some("auth-code-0".into()), "root/auth-code-screen/#3"));
        assert!(is_code_box_row(&None, "root/auth-code-screen/auth-code-2/#0"));
        assert!(!is_code_box_row(
            &Some("auth-email".into()),
            "root/auth-email-screen/#1"
        ));
        assert!(!is_code_box_row(&None, "root/grid/#12"));
    }

    #[test]
    fn a11y_scrub_drops_code_box_names_and_values() {
        let mut dump = serde_json::json!({
            "role": "window", "children": [
                {"role": "textbox", "key": "auth-code-1", "name": "Verification code digit 2 of 6",
                 "value": "4", "children": [{"role": "label", "name": "4", "value": "4"}]},
                {"role": "textbox", "key": "auth-email", "name": "Email address", "value": "a@b.c"},
            ],
        });
        scrub_code_box_nodes(&mut dump, false);
        let text = serde_json::to_string(&dump).unwrap();
        assert!(!text.contains("\"4\""), "digit leaked: {text}");
        assert!(text.contains("auth-code-1"), "box position lost: {text}");
        assert!(text.contains("Email address"), "unrelated node scrubbed: {text}");
    }

    #[test]
    fn explicit_run_dir_refuses_symlinks_and_holds_files_private() {
        let dir = tempfile::tempdir().unwrap();
        // A symlinked dir is refused before anything is written under it.
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(dir.path(), &link).unwrap();
            assert!(make_run_dir(Some(link)).is_err());
        }
        // A fresh dir is accepted, and evidence files in it are owner-only.
        let run = make_run_dir(Some(dir.path().join("run"))).unwrap();
        let transcript = open_transcript(&run).unwrap();
        drop(transcript);
        write_private(&run.join("final.json"), b"{}").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            for name in ["transcript.jsonl", "final.json"] {
                let mode = std::fs::metadata(run.join(name)).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{name} is not owner-only");
            }
        }
    }
}
