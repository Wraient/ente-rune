//! Protocol unit tests: redaction predicates, expect validation and run-dir hardening.
//! Lives beside `protocol.rs` so `protocol.rs` stays under the 800-line file cap.

use super::protocol::*;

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
    // Nested empties are vacuous: zero fields would match every state.
    assert!(validate_expect(&serde_json::json!({"state": {}})).is_err());
    assert!(validate_expect(&serde_json::json!({"state": {"gallery": {}}})).is_err());
    assert!(validate_expect(&serde_json::json!({"state": {"upload": {}}})).is_err());
    assert!(validate_expect(&serde_json::json!({"state": {"upload": {"state": "Done"}}})).is_ok());
    assert!(validate_expect(&serde_json::json!({"state": {"gallery": {"screen": "Grid"}}})).is_ok());
    // Empty needles match every dump.
    assert!(validate_expect(&serde_json::json!({"tree_contains": ""})).is_err());
    assert!(validate_expect(&serde_json::json!({"a11y_contains": ""})).is_err());
    assert!(validate_expect(&serde_json::json!({"tree_contains": "Grid"})).is_ok());
}

#[test]
fn upload_expect_matches_field_wise() {
    let actual = serde_json::json!({
        "auth": "SignedIn",
        "upload": {"state": "Done", "session": 1, "collection": 7, "sources": 0,
            "files": [{"job": 65, "state": "Finished", "outcome": "Uploaded"}]},
    });
    // Named fields must equal; unnamed fields (session, files) stay free.
    assert!(expect_state_matches(
        &serde_json::json!({"upload": {"state": "Done"}}),
        &actual,
    ));
    assert!(expect_state_matches(
        &serde_json::json!({"upload": {"state": "Done", "files": [{"job": 65, "state": "Finished", "outcome": "Uploaded"}]}}),
        &actual,
    ));
    assert!(!expect_state_matches(
        &serde_json::json!({"upload": {"state": "Uploading"}}),
        &actual,
    ));
    assert!(!expect_state_matches(
        &serde_json::json!({"upload": {"files": []}}),
        &actual,
    ));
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
        serde_json::json!({"cmd": "drop_files", "paths": ["/fixture/a.jpg", "/fixture/b.jpg"]}),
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
    assert!(is_otp_box_key("auth-code-0"));
    assert!(is_otp_box_key("auth-code-5"));
    assert!(!is_otp_box_key("auth-code-screen"));
    assert!(!is_otp_box_key("auth-code-6"));
    assert!(!is_otp_box_key("auth-email"));
    assert!(is_code_box_row(&Some("auth-code-0".into()), "root/auth-code-screen/#3"));
    assert!(is_code_box_row(&None, "root/auth-code-screen/auth-code-2/#0"));
    assert!(!is_code_box_row(
        &Some("auth-code-screen".into()),
        "root/auth-code-screen/#0"
    ));
    assert!(!is_code_box_row(&None, "root/auth-code-screen/#0"));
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
fn a11y_scrub_keeps_the_code_screen_heading() {
    // The parent `auth-code-screen` is not a box: its heading and controls
    // stay available to assertions while the digits go.
    let mut dump = serde_json::json!({
        "role": "window", "key": "auth-code-screen", "name": "Check your inbox",
        "children": [
            {"role": "textbox", "key": "auth-code-0", "name": "Verification code digit 1 of 6", "value": "4"},
            {"role": "button", "key": "auth-primary", "name": "Verify"},
        ],
    });
    scrub_code_box_nodes(&mut dump, false);
    let text = serde_json::to_string(&dump).unwrap();
    assert!(!text.contains("\"4\""), "digit leaked: {text}");
    assert!(text.contains("Check your inbox"), "heading scrubbed: {text}");
    assert!(text.contains("Verify"), "controls scrubbed: {text}");
}

#[test]
fn explicit_run_dir_refuses_symlinks_and_holds_files_private() {
    let dir = tempfile::tempdir().unwrap();
    // A symlinked dir is refused before anything is written under it.
    #[cfg(unix)]
    {
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        assert!(make_run_dir(Some(link.clone())).is_err());
        // A trailing slash follows the link: the components walk still catches it.
        let slash = format!("{}/", link.display());
        assert!(make_run_dir(Some(std::path::PathBuf::from(slash))).is_err());
        // A symlinked ancestor is refused even when the leaf is the operator's own.
        let ancestor = dir.path().join("ancestor");
        std::fs::create_dir_all(&ancestor).unwrap();
        let evil = dir.path().join("evil-target");
        std::fs::create_dir_all(&evil).unwrap();
        let mid = ancestor.join("mid");
        std::os::unix::fs::symlink(&evil, &mid).unwrap();
        assert!(make_run_dir(Some(mid.join("leaf"))).is_err());
        // `..` escapes the checked prefixes and is refused outright.
        assert!(make_run_dir(Some(dir.path().join("run/../evil"))).is_err());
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

#[test]
fn write_private_replaces_a_planted_symlink_instead_of_truncating_it() {
    let dir = tempfile::tempdir().unwrap();
    let run = make_run_dir(Some(dir.path().join("run"))).unwrap();
    let target = run.join("target.txt");
    std::fs::write(&target, b"keep").unwrap();
    #[cfg(unix)]
    {
        let link = run.join("final.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        write_private(&link, b"{}").unwrap();
        // The rename replaced the link itself: the target is untouched and the
        // link path is now a regular private file.
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        assert!(
            std::fs::symlink_metadata(&link).unwrap().is_file(),
            "final.json is still a symlink"
        );
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&link).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "final.json is not owner-only");
    }
}

#[test]
fn system_ancestor_symlinks_are_tolerated_but_user_planted_ones_are_not() {
    // The macOS shape (`/var` -> `private/var`): a root-owned link in a
    // root-owned directory nobody else can write to. The operator could not
    // have planted it, so run dirs beneath it are accepted.
    assert!(system_symlink(0, 0, 0o755));
    assert!(system_symlink(0, 0, 0o555));
    // A link the operator owns is plantable, whatever its parent is.
    assert!(!system_symlink(501, 0, 0o755));
    assert!(!system_symlink(501, 501, 0o700));
    // A root-owned link where the operator could have planted it: a
    // world-writable parent (`/tmp` is 1777), a user-owned parent, or a
    // group-writable parent another local user shares.
    assert!(!system_symlink(0, 0, 0o777));
    assert!(!system_symlink(0, 0, 0o1777));
    assert!(!system_symlink(0, 501, 0o755));
    assert!(!system_symlink(0, 0, 0o775));
}

#[cfg(unix)]
#[test]
fn run_dir_tolerates_a_live_system_ancestor_symlink() {
    use std::os::unix::fs::MetadataExt as _;
    // A user-planted link in the walk is refused on every machine; this half
    // never skips.
    let dir = tempfile::tempdir().unwrap();
    let evil = dir.path().join("evil-target");
    std::fs::create_dir_all(&evil).unwrap();
    let mid = dir.path().join("mid");
    std::os::unix::fs::symlink(&evil, &mid).unwrap();
    assert!(reject_symlink_components(&mid.join("leaf")).is_err());
    // The feasible half of the macOS case on Linux: beneath a root-owned link
    // in a root-owned non-writable dir (`/bin` -> `usr/bin` on most distros,
    // `/var` on macOS) a run dir is accepted, because the operator could not
    // have planted the link. Skipped where the machine offers no such
    // ancestor; the fabricated shapes above pin the rule itself.
    let ancestor = ["/bin", "/sbin", "/lib", "/lib64", "/usr/bin", "/var"]
        .into_iter()
        .map(std::path::Path::new)
        .find(|link| {
            let Ok(meta) = std::fs::symlink_metadata(link) else {
                return false;
            };
            if !meta.is_symlink() {
                return false;
            }
            let Ok(parent_meta) = std::fs::metadata(link.parent().unwrap_or(std::path::Path::new("/"))) else {
                return false;
            };
            system_symlink(meta.uid(), parent_meta.uid(), parent_meta.mode())
        });
    let Some(ancestor) = ancestor else {
        return;
    };
    let probe = ancestor.join(format!("ente-agent-probe-{}", std::process::id()));
    assert!(reject_symlink_components(&probe).is_ok());
}

#[cfg(unix)]
#[test]
fn open_transcript_refuses_a_planted_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let run = make_run_dir(Some(dir.path().join("run"))).unwrap();
    let target = run.join("target.txt");
    std::fs::write(&target, b"keep").unwrap();
    let link = run.join("transcript.jsonl");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(open_transcript(&run).is_err());
}

#[test]
fn open_transcript_file_does_not_follow_symlinks() {
    // Bypass the pre-check in `open_transcript`: the `O_NOFOLLOW` open itself
    // must refuse a link, closing the swap-in-after-check race.
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.txt");
    std::fs::write(&target, b"keep").unwrap();
    let link = dir.path().join("transcript.jsonl");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    #[cfg(unix)]
    assert!(super::protocol::open_transcript_file(&link).is_err());
}

#[test]
fn password_revealed_needs_a_presented_shown_non_empty_field() {
    use crate::auth_screen_tests::headless_scene_rt;
    // Revealed with text on the password screen: pixels would show it.
    assert!(password_revealed(&headless_scene_rt("auth-password-shown")));
    // Same screen hidden, empty or filled: bullets or nothing, safe to snap.
    assert!(!password_revealed(&headless_scene_rt("auth-password")));
    assert!(!password_revealed(&headless_scene_rt("auth-password-filled")));
    // Shown with text but no password field on screen (a stale toggle while
    // the gallery shows): nothing visible to leak.
    let mut elsewhere = headless_scene_rt("gallery");
    elsewhere.state.auth.set_password("hunter2-hunter2");
    elsewhere.state.auth.toggle_password();
    elsewhere.frame(2.0 / 60.0);
    assert!(elsewhere.find("auth-password").is_none());
    assert!(!password_revealed(&elsewhere));
    // Revealed but emptied (a submit clears the buffer): nothing to show.
    let mut emptied = headless_scene_rt("auth-password-shown");
    emptied.state.auth.password_edit_mut().replace_text(String::new());
    emptied.frame(2.0 / 60.0);
    assert!(!password_revealed(&emptied));
}

#[test]
fn windows_std_helpers_replace_links_instead_of_following_them() {
    // Pins the `std`-only evidence path Windows uses (no `O_NOFOLLOW` there):
    // staging renames over a planted destination link instead of truncating
    // its target, and the transcript open refuses a planted link up front.
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.txt");
    std::fs::write(&target, b"keep").unwrap();
    #[cfg(unix)]
    {
        let dest = dir.path().join("final.json");
        std::os::unix::fs::symlink(&target, &dest).unwrap();
        super::protocol::write_private_std(&dest, b"{}").unwrap();
        // The rename replaced the link itself: the target is untouched and the
        // destination is now a regular file.
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        assert!(std::fs::symlink_metadata(&dest).unwrap().is_file());
        let link = dir.path().join("transcript.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(super::protocol::open_transcript_file_std(&link).is_err());
    }
    // A plain destination still works on every platform, owner-only on unix.
    let plain = dir.path().join("plain.json");
    super::protocol::write_private_std(&plain, b"{}").unwrap();
    assert_eq!(std::fs::read(&plain).unwrap(), b"{}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&plain).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "staged evidence is not owner-only");
    }
    // The transcript open creates and truncates regular files.
    let transcript = dir.path().join("fresh.jsonl");
    super::protocol::open_transcript_file_std(&transcript).unwrap();
    std::fs::write(&transcript, b"stale").unwrap();
    super::protocol::open_transcript_file_std(&transcript).unwrap();
    assert_eq!(std::fs::read(&transcript).unwrap(), b"");
}
