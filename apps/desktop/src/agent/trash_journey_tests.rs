//! Slice T4 agent journey against the stateful mock library (`--mock-trash`): select
//! two photos and Move to trash, open Trash and see them with days-left, Restore one
//! to album 42, Delete permanently the other, then Archive the remaining photo,
//! unarchive it, and land back in All — every step asserted through the driver's
//! `state` (the real engine runner against the loopback mock, never pixels).

use super::Driver;
use super::agent_flows_tests::sign_in;
use super::agent_tests::run;
use crate::mock_accounts_tests::MockAccounts;

/// A driver session whose engine syncs the mock trash library (album 42, photos
/// 101/102/103), with no fixture reseed: the gallery is the replica's timeline.
/// Mirrors `agent_tests::session` with the trash-library mock.
fn session_trash() -> (Driver, tempfile::TempDir) {
    use ente_feature_auth::Secret;
    use std::collections::HashMap;
    crate::mock_accounts_tests::once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mock = MockAccounts::start_with_trash_library("hunter2-agent-sentinel").unwrap();
    let endpoint = mock.endpoint();
    let mut secrets: HashMap<String, Secret> = HashMap::new();
    secrets.insert("ENTE_TEST_EMAIL".into(), Secret::new("fixture@example.com".into()));
    secrets.insert("ENTE_TEST_CODE".into(), Secret::new("123456".into()));
    secrets.insert(
        "ENTE_TEST_PASSWORD".into(),
        Secret::new("hunter2-agent-sentinel".into()),
    );
    let config = ente_sync::Config {
        endpoint,
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 1024 * 1024,
        plaintext_session_fallback: true,
    };
    let run_dir = dir.path().join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let driver = Driver::start_for_test(config, Some(mock), None, secrets, &run_dir).unwrap();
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
