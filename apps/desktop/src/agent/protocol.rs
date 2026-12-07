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
pub fn make_run_dir(requested: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(dir) = requested {
        std::fs::create_dir_all(&dir).map_err(|e| format!("run dir {}: {e}", dir.display()))?;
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

/// Open the transcript sink.
pub fn open_transcript(run_dir: &Path) -> Result<Mutex<std::fs::File>, String> {
    let path = run_dir.join("transcript.jsonl");
    let file = std::fs::File::create(&path).map_err(|e| format!("transcript {}: {e}", path.display()))?;
    Ok(Mutex::new(file))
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

/// Whether a `type_env` variable holds a secret, recognized by suffix, so operator
/// emails and hosts paste anywhere while passwords, codes and tokens are confined
/// to secure destinations (see `Driver::secret_destination_ok`).
pub(crate) fn is_secret_var(name: &str) -> bool {
    [
        "_PASSWORD",
        "_PASSWD",
        "_PASS",
        "_SECRET",
        "_TOKEN",
        "_KEY",
        "_CODE",
        "_OTP",
        "_PIN",
    ]
    .iter()
    .any(|suffix| name.ends_with(suffix))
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

/// Reject `expect` values that `check_expect` would skip without evaluating, so a
/// malformed expectation cannot pass: the value must be an object of known predicates.
pub(crate) fn validate_expect(expect: &serde_json::Value) -> Result<(), String> {
    let object = expect.as_object().ok_or("expect must be a JSON object".to_string())?;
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

/// Read-only summaries of the presented app: the redacted element tree, the focused
/// key, a content hash for idle detection, and the redacted machine summary. These
/// borrow the runtime; the session in `driver.rs` owns it.

/// One redacted row per element (secure fields carry no text, as in `--tree`).
pub(crate) fn tree(rt: &rune::Runtime<State>) -> Vec<serde_json::Value> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .map(|e| {
            serde_json::json!({
                "key": e.key, "role": e.role, "label": e.label, "text": e.text,
                "rect": e.rect, "focused": e.focused,
            })
        })
        .collect()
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
        "viewer": viewer_name(&rt.state.viewer.state()),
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
