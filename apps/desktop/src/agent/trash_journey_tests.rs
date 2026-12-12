//! Slice T4 agent journey against the stateful mock library (`--mock-trash`): select
//! two photos and Move to trash, open Trash and see them with days-left, Restore one
//! to album 42, Delete permanently the other, then Archive the remaining photo,
//! unarchive it, and land back in All — every step asserted through the driver's
//! `state` (the real engine runner against the loopback mock, never pixels).

use std::collections::HashMap;

use super::Driver;
use super::agent_flows_tests::sign_in;
use super::agent_tests::run;
use crate::mock_accounts_tests::MockAccounts;

fn test_secrets() -> HashMap<String, ente_feature_auth::Secret> {
    use ente_feature_auth::Secret;
    use std::collections::HashMap;
    let mut secrets: HashMap<String, Secret> = HashMap::new();
    secrets.insert("ENTE_TEST_EMAIL".into(), Secret::new("fixture@example.com".into()));
    secrets.insert("ENTE_TEST_CODE".into(), Secret::new("123456".into()));
    secrets.insert(
        "ENTE_TEST_PASSWORD".into(),
        Secret::new("hunter2-agent-sentinel".into()),
    );
    secrets
}

/// A driver session in `dir` against an already-running mock library endpoint,
/// with no fixture reseed: the gallery is the replica's timeline. Mirrors
/// `agent_tests::session` with the trash-library mock.
fn session_trash_on(endpoint: String, dir: &tempfile::TempDir) -> Driver {
    crate::mock_accounts_tests::once_mock_keyring();
    let config = ente_sync::Config {
        endpoint,
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 1024 * 1024,
        plaintext_session_fallback: true,
    };
    let run_dir = dir.path().join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    Driver::start_for_test(config, None, None, test_secrets(), &run_dir).unwrap()
}

/// A driver session whose engine syncs the mock trash library (album 42, photos
/// 101/102/103); the mock server is owned by the returned driver.
fn session_trash() -> (Driver, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mock = MockAccounts::start_with_trash_library("hunter2-agent-sentinel").unwrap();
    let endpoint = mock.endpoint();
    crate::mock_accounts_tests::once_mock_keyring();
    let config = ente_sync::Config {
        endpoint,
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 1024 * 1024,
        plaintext_session_fallback: true,
    };
    let run_dir = dir.path().join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let driver = Driver::start_for_test(config, Some(mock), None, test_secrets(), &run_dir).unwrap();
    (driver, dir)
}

fn snapshot(driver: &mut Driver) -> serde_json::Value {
    run(driver, &serde_json::json!({ "cmd": "state" }))["state"].clone()
}

fn wait_idle(driver: &mut Driver) {
    run(
        driver,
        &serde_json::json!({ "cmd": "wait", "for": "idle", "timeout_ms": 60_000 }),
    );
}

/// Poll `state` until the synced counts land: mutation replies settle the section
/// before the engine's reconcile sync commits, so idle alone can fire early. Each
/// poll pumps frames while the engine threads run.
fn wait_until(driver: &mut Driver, what: &str, check: impl Fn(&serde_json::Value) -> bool) {
    for _ in 0..400 {
        // `state` alone never pumps: each iteration must present a frame so the
        // shell drains engine replies and the reconcile sync can land.
        driver.pump();
        if check(&snapshot(driver)) {
            return;
        }
        // Wall pacing: engine retries/reconcile run on real time, not frame time.
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("{what} never landed: {}", snapshot(driver));
}

#[test]
fn trash_archive_journey_against_mock_library() {
    let (mut driver, _dir) = session_trash();
    sign_in(&mut driver);
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["gallery"]["items"], 3, "mock library synced: {state}");

    // Select two photos and Move to trash (confirm dialog, then the engine posts).
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "tile-select-103" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "tile-select-102" }),
    );
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["gallery_selection"], 2);
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-selection-trash" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "gallery-ops-confirm-confirm" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-ops-confirm-confirm" }),
    );
    wait_until(&mut driver, "move-to-trash reconcile", |s| s["gallery"]["items"] == 1);
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["gallery"]["items"], 1, "two trashed leave All: {state}");
    assert_eq!(state["gallery_selection"], 0, "selection clears on success: {state}");

    // Open Trash from the sidebar; both photos show with days-left.
    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "nav-toggle" }));
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "sidebar-trash" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "sidebar-trash" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "trash-tile-103" }, "timeout_ms": 60_000 }),
    );
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["section"], "Trash", "{state}");
    assert_eq!(state["trash"]["items"], 2, "{state}");
    assert_eq!(state["trash"]["days_left"], "in 30 days", "{state}");

    // Restore 103 to album 42 through the destination selector.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "trash-tile-103" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "trash-restore" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "ops-dest-42" }, "timeout_ms": 60_000 }),
    );
    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "ops-dest-42" }));
    wait_until(&mut driver, "restore reconcile", |s| s["trash"]["items"] == 1);
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["trash"]["items"], 1, "one restored: {state}");
    assert_eq!(state["trash"]["selected"], 0, "selection clears: {state}");

    // Delete permanently the other (102) through its confirmation.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "trash-tile-102" }),
    );
    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "trash-delete" }));
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "ops-confirm-confirm" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "ops-confirm-confirm" }),
    );
    wait_until(&mut driver, "delete reconcile", |s| s["trash"]["items"] == 0);
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["trash"]["items"], 0);

    // Back to the gallery: the restored photo is home, the deleted one is gone.
    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "rail-photos" }));
    wait_until(&mut driver, "gallery restore", |s| s["gallery"]["items"] == 2);
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["gallery"]["items"], 2);

    // Archive the remaining original (101) from the gallery bar; it acts at once.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "tile-select-101" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-selection-archive" }),
    );
    wait_until(&mut driver, "archive reconcile", |s| s["gallery"]["items"] == 1);
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["gallery"]["items"], 1, "archived leaves All: {state}");
    assert_eq!(state["gallery_selection"], 0, "{state}");

    // The sidebar is still open from the Trash visit; Archive shows the photo.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "sidebar-archive" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "sidebar-archive" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "archive-tile-101" }, "timeout_ms": 60_000 }),
    );
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["section"], "Archive", "{state}");
    assert_eq!(state["archive"]["items"], 1, "{state}");

    // Unarchive it and return to All with both survivors.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "archive-tile-101" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "archive-unarchive" }),
    );
    wait_until(&mut driver, "unarchive reconcile", |s| s["archive"]["items"] == 0);
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["archive"]["items"], 0);
    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "rail-photos" }));
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["gallery"]["items"], 2, "both survivors back in All: {state}");
}

/// The cross-model review Major on PR #185: a photo trashed before this app
/// session has no gallery tombstone and no replica-ledger entry, so restoring
/// it must reload All once the reconcile sync lands (official reloads after
/// every file op, `use-selected-file-operations.ts:233` at `82415edd`). The
/// first driver trashes 103 and ends; a fresh driver (empty tombstones) syncs
/// the same mock library, restores 103 from Trash, and All must regain it
/// without a restart.
#[test]
fn restore_after_restart_returns_photo_to_all() {
    let mock = MockAccounts::start_with_trash_library("hunter2-agent-sentinel").unwrap();
    let endpoint = mock.endpoint();

    // Session one: trash 103, then end the session.
    let dir1 = tempfile::tempdir().unwrap();
    let mut driver = session_trash_on(endpoint.clone(), &dir1);
    sign_in(&mut driver);
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["gallery"]["items"], 3);
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "tile-select-103" }),
    );
    wait_idle(&mut driver);
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-selection-trash" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "gallery-ops-confirm-confirm" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-ops-confirm-confirm" }),
    );
    wait_until(&mut driver, "move-to-trash reconcile", |s| s["gallery"]["items"] == 2);
    wait_idle(&mut driver);
    drop(driver);

    // Session two: fresh replica and gallery — 103 left before this session
    // began, so nothing here has ever tombstoned it.
    let dir2 = tempfile::tempdir().unwrap();
    let mut driver = session_trash_on(endpoint, &dir2);
    sign_in(&mut driver);
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["gallery"]["items"], 2, "103 trashed before this session: {state}");

    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "nav-toggle" }));
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "sidebar-trash" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "sidebar-trash" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "trash-tile-103" }, "timeout_ms": 60_000 }),
    );
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["trash"]["items"], 1);

    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "trash-tile-103" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "trash-restore" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "ops-dest-42" }, "timeout_ms": 60_000 }),
    );
    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "ops-dest-42" }));
    // While still on Trash: the reconcile sync lands, and All (the gallery
    // model behind this screen) must regain 103 on its own.
    wait_until(&mut driver, "restore returns to All", |s| s["gallery"]["items"] == 3);
    wait_until(&mut driver, "trash empties", |s| s["trash"]["items"] == 0);
    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "rail-photos" }));
    wait_idle(&mut driver);
    assert_eq!(
        snapshot(&mut driver)["gallery"]["items"],
        3,
        "restored photo is back in All"
    );
}

/// Slice H3 agent journey against the stateful mock library (`--mock-trash`,
/// extended with move/remove-files, collection creation and
/// session-validity): hide two photos from All (they leave All without a
/// restart), enter Hidden through the password gate (a wrong password is
/// refused in place, the right one opens), see them listed, unhide them to
/// album 42, and land back in All with both photos.
#[test]
fn hidden_journey_against_mock_library() {
    let (mut driver, _dir) = session_trash();
    sign_in(&mut driver);
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["gallery"]["items"], 3, "mock library synced");

    // Hide 103 and 102 from All; both leave All once the sync reconciles.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "tile-select-103" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "tile-select-102" }),
    );
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["gallery_selection"], 2);
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-selection-hide" }),
    );
    wait_until(&mut driver, "hidden photos leave All", |s| s["gallery"]["items"] == 1);
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["gallery"]["items"], 1, "two hidden leave All: {state}");
    assert_eq!(state["hidden"]["ops"], "Idle", "hide settled: {state}");
    assert_eq!(
        state["gallery_selection"], 0,
        "gallery selection cleared by reload: {state}"
    );

    // Open Hidden from the sidebar; the gate prompts before any load.
    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "nav-toggle" }));
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "sidebar-hidden" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "sidebar-hidden" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "hidden-password-input" }, "timeout_ms": 60_000 }),
    );
    let state = snapshot(&mut driver);
    assert_eq!(state["section"], "Hidden", "{state}");
    assert_eq!(state["hidden"]["gate"], "Prompting", "{state}");

    // A wrong password keeps the gate prompting with the incorrect hint.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-password-input" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "type", "text": "wrong-password" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-password-submit" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "text": "Incorrect password" }, "timeout_ms": 60_000 }),
    );
    assert_eq!(snapshot(&mut driver)["hidden"]["gate"], "Prompting");

    // Clear the wrong text (14 chars): refocus the field first (submit took
    // focus), paste the account password, submit.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-password-input" }),
    );
    for _ in 0.."wrong-password".len() {
        run(&mut driver, &serde_json::json!({ "cmd": "key", "name": "Backspace" }));
    }
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "type_env", "var": "ENTE_TEST_PASSWORD" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-password-submit" }),
    );
    wait_until(&mut driver, "hidden items listed", |s| s["hidden"]["items"] == 2);
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["hidden"]["gate"], "Unlocked", "{state}");
    assert_eq!(state["hidden"]["items"], 2, "{state}");

    // Unhide both to album 42 through the destination selector. The first
    // tile tap enters selection mode (checkboxes render only then).
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-tile-103" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-check-102" }),
    );
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["hidden"]["selected"], 2);
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-unhide" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "hidden-dest-42" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-dest-42" }),
    );
    wait_until(&mut driver, "unhidden photos return to All", |s| {
        s["gallery"]["items"] == 3
    });
    wait_until(&mut driver, "hidden list empties", |s| s["hidden"]["items"] == 0);
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["gallery"]["items"], 3, "both back in All: {state}");
    assert_eq!(state["hidden"]["items"], 0, "{state}");

    // Back in All without a restart.
    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "rail-photos" }));
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["gallery"]["items"], 3);

    // And album 42 itself (the Unhide destination) now counts all three
    // photos on its card — a move anywhere else would leave it at one.
    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "rail-albums" }));
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "album-42" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "text": "3 items" }, "timeout_ms": 60_000 }),
    );
    wait_idle(&mut driver);
    assert_eq!(
        snapshot(&mut driver)["gallery"]["items"],
        3,
        "album 42 lists all three photos, unhidden pair included"
    );
}

/// Gate-cancel journey (review Major 1): hiding a photo, opening Hidden,
/// then firing a sync reload while the prompt is up must load nothing
/// behind the gate; cancelling the prompt returns to Photos (no skeleton),
/// and re-entering with the right password then lists the hidden photo.
#[test]
fn hidden_prompt_cancel_journey() {
    let (mut driver, _dir) = session_trash();
    sign_in(&mut driver);
    wait_idle(&mut driver);

    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "tile-select-102" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-selection-hide" }),
    );
    wait_until(&mut driver, "photo hidden", |s| s["gallery"]["items"] == 2);
    wait_idle(&mut driver);

    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "nav-toggle" }));
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "sidebar-hidden" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "sidebar-hidden" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "hidden-password-input" }, "timeout_ms": 60_000 }),
    );

    // A sync commits while the prompt is up: nothing loads behind the gate.
    driver.rt.update(|s, _| {
        crate::hidden_link::on_sync_done(s);
    });
    for _ in 0..10 {
        run(
            &mut driver,
            &serde_json::json!({ "cmd": "wait", "for": { "key": "hidden-password-input" }, "timeout_ms": 60_000 }),
        );
    }
    let state = snapshot(&mut driver);
    assert_eq!(state["hidden"]["gate"], "Prompting", "{state}");
    assert_eq!(
        state["hidden"]["items"], 0,
        "sync loaded nothing behind the gate: {state}"
    );

    // Cancel: back where we were, no loading skeleton parked in Hidden.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-password-cancel" }),
    );
    wait_until(&mut driver, "cancel returns to Photos", |s| s["section"] == "Photos");
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["section"], "Photos", "{state}");
    assert_eq!(state["hidden"]["gate"], "Locked", "{state}");

    // Re-enter and authenticate: the hidden photo lists normally.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "sidebar-hidden" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "hidden-password-input" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-password-input" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "type_env", "var": "ENTE_TEST_PASSWORD" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-password-submit" }),
    );
    wait_until(&mut driver, "hidden photo listed after re-entry", |s| {
        s["hidden"]["items"] == 1
    });
}

/// Hide-failure journey (review Major 2): the mock fails file 101's first
/// two moves. The failure surfaces in the gallery (Try again / Cancel),
/// Try again fails again visibly, Cancel clears it, and Hide still works
/// afterwards (third attempt succeeds; the photo leaves All).
#[test]
fn hidden_hide_failure_journey() {
    let (mut driver, _dir) = session_trash();
    sign_in(&mut driver);
    wait_idle(&mut driver);

    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "tile-select-101" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-selection-hide" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "hidden-failed-confirm" }, "timeout_ms": 60_000 }),
    );
    let state = snapshot(&mut driver);
    assert_eq!(state["hidden"]["ops"], "Failed", "{state}");
    assert_eq!(state["gallery"]["items"], 3, "failed hide moved nothing: {state}");

    // Try again: the second forced failure surfaces the same dialog again.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-failed-confirm" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "hidden-failed-confirm" }, "timeout_ms": 60_000 }),
    );
    assert_eq!(snapshot(&mut driver)["hidden"]["ops"], "Failed");

    // Cancel clears the failure; Hide is not disabled afterwards.
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "hidden-failed-cancel" }),
    );
    wait_until(&mut driver, "failure dismissed", |s| s["hidden"]["ops"] == "Idle");
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-selection-hide" }),
    );
    wait_until(&mut driver, "third hide succeeds", |s| s["gallery"]["items"] == 2);
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["hidden"]["ops"], "Idle");
}

/// Resume-then-Trash regression (real-account sequence): session one signs in
/// and trashes a photo; session two over the SAME profile resumes from the
/// saved session (no sign-in commands) and opens Trash. The state read right
/// after the tap — no pumped `wait` in between — must already show the loaded
/// page: a tap settles the app before its reply, so the async page answer is
/// drained by the tap's own frames, not left queued behind a `Loading` that
/// no-pump snapshot commands (`state`/`tree`) would report forever.
#[test]
fn trash_loads_on_resume_right_after_tap() {
    let mock = MockAccounts::start_with_trash_library("hunter2-agent-sentinel").unwrap();
    let endpoint = mock.endpoint();

    // Session one: sign in, trash 103, end the session with it saved.
    let dir = tempfile::tempdir().unwrap();
    let mut driver = session_trash_on(endpoint.clone(), &dir);
    sign_in(&mut driver);
    wait_idle(&mut driver);
    assert_eq!(snapshot(&mut driver)["gallery"]["items"], 3);
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "tile-select-103" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-selection-trash" }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "gallery-ops-confirm-confirm" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "gallery-ops-confirm-confirm" }),
    );
    wait_until(&mut driver, "move-to-trash reconcile", |s| s["gallery"]["items"] == 2);
    wait_idle(&mut driver);
    // Clean shutdown releases the profile lock so session two can reopen it.
    driver.finish().unwrap();
    drop(driver);

    // Session two: same profile resumes the saved session — no sign-in.
    let mut driver = session_trash_on(endpoint, &dir);
    wait_idle(&mut driver);
    let state = snapshot(&mut driver);
    assert_eq!(state["auth"], "SignedIn", "resumed without sign-in: {state}");
    assert_eq!(state["gallery"]["items"], 2, "103 trashed before this session: {state}");

    run(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "nav-toggle" }));
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "wait", "for": { "key": "sidebar-trash" }, "timeout_ms": 60_000 }),
    );
    run(
        &mut driver,
        &serde_json::json!({ "cmd": "tap", "key": "sidebar-trash" }),
    );
    // No `wait` here on purpose: the tap must settle the load itself.
    let state = snapshot(&mut driver);
    assert_eq!(state["section"], "Trash", "{state}");
    assert_eq!(state["trash"]["state"], "Ready", "tap settled the page load: {state}");
    assert_eq!(state["trash"]["items"], 1, "{state}");
    assert_eq!(state["trash"]["days_left"], "in 30 days", "{state}");
}
