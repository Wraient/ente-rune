//! In-process search journey over the loopback mock (slice S3): Ctrl/Cmd+K opens the
//! dialog, a caption word chooses the text suggestion and shows its grid, an album
//! suggestion shows that album's files, Home leaves search — then sign-out/sign-in
//! and a fresh search, pinning the session reset. Mirrors
//! `tests/agent/search-mock.jsonl` step for step (plus the re-sign-in leg).
//!
//! The library is the trash mock's album 42 with three synced photos
//! (`mock_trash_tests::TrashLib`, file keys and envelopes shared): captions in
//! public magic metadata ("beach sunset" 101, "mountain hike" 102, "beach picnic"
//! 103) make caption search find them through the real engine sync. Search itself
//! is local; no mock routes beyond sync are needed.

#[cfg(test)]
mod journey {
    use std::collections::HashMap;

    use crate::agent::Driver;
    use crate::agent::agent_flows_tests::sign_in;
    use crate::agent::agent_tests::run;
    use crate::mock_accounts_tests::MockAccounts;

    fn test_secrets() -> HashMap<String, ente_feature_auth::Secret> {
        use ente_feature_auth::Secret;
        let mut secrets: HashMap<String, Secret> = HashMap::new();
        secrets.insert("ENTE_TEST_EMAIL".into(), Secret::new("fixture@example.com".into()));
        secrets.insert("ENTE_TEST_CODE".into(), Secret::new("123456".into()));
        secrets.insert(
            "ENTE_TEST_PASSWORD".into(),
            Secret::new("hunter2-agent-sentinel".into()),
        );
        secrets
    }

    fn session_search() -> (Driver, tempfile::TempDir) {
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

    fn cmd(driver: &mut Driver, command: &serde_json::Value) {
        let reply = run(driver, command);
        assert_eq!(reply["ok"], true, "command {command} failed: {reply}");
    }

    fn wait_key(driver: &mut Driver, key: &str) {
        cmd(
            driver,
            &serde_json::json!({ "cmd": "wait", "for": { "key": key }, "timeout_ms": 60_000 }),
        );
    }

    fn wait_idle(driver: &mut Driver) {
        cmd(
            driver,
            &serde_json::json!({ "cmd": "wait", "for": "idle", "timeout_ms": 60_000 }),
        );
    }

    fn state(driver: &mut Driver) -> serde_json::Value {
        run(driver, &serde_json::json!({ "cmd": "state" }))["state"].clone()
    }

    fn tree_contains(driver: &mut Driver, needle: &str) -> bool {
        let reply = run(driver, &serde_json::json!({ "cmd": "tree" }));
        reply.to_string().contains(needle)
    }

    /// Ctrl/Cmd+K: the driver sends Text `k` with the primary modifier held.
    fn open_search(driver: &mut Driver) {
        cmd(
            driver,
            &serde_json::json!({ "cmd": "key", "name": "k", "mods": { "cmd": true } }),
        );
        wait_key(driver, "search-input");
    }

    #[test]
    fn search_journey_against_mock_library() {
        let (mut driver, _dir) = session_search();
        sign_in(&mut driver);
        wait_idle(&mut driver);
        assert_eq!(state(&mut driver)["gallery"]["items"], 3, "mock library synced");

        // Open with the shortcut, type a caption word, choose the text suggestion.
        open_search(&mut driver);
        cmd(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "search-input" }));
        cmd(&mut driver, &serde_json::json!({ "cmd": "type", "text": "beach" }));
        wait_key(&mut driver, "search-suggestion-0");
        cmd(
            &mut driver,
            &serde_json::json!({ "cmd": "tap", "key": "search-suggestion-0" }),
        );
        wait_key(&mut driver, "search-tile-101");
        wait_key(&mut driver, "search-tile-103");
        wait_idle(&mut driver);
        assert!(tree_contains(&mut driver, "Search results"), "result header shows");
        assert_eq!(state(&mut driver)["section"], "Search");
        let missing = driver.execute(&serde_json::json!({ "cmd": "find", "key": "search-tile-102" }));
        assert_eq!(
            missing["ok"], false,
            "mountain caption is not a beach result: {missing}"
        );

        // A result tile opens the viewer over the filtered search list (2 beach
        // results, counter "1 / 2" — not the 3-photo gallery): Next moves within
        // the results to 101; Escape returns to the grid.
        cmd(
            &mut driver,
            &serde_json::json!({ "cmd": "tap", "key": "search-tile-103" }),
        );
        wait_key(&mut driver, "viewer");
        assert_ne!(state(&mut driver)["viewer"], "Closed", "viewer opened from search");
        wait_idle(&mut driver);
        assert!(tree_contains(&mut driver, "1 / 2"), "viewer list is the beach results");
        cmd(&mut driver, &serde_json::json!({ "cmd": "key", "name": "Right" }));
        wait_idle(&mut driver);
        assert!(
            tree_contains(&mut driver, "2 / 2"),
            "Next stays inside the search results"
        );
        cmd(&mut driver, &serde_json::json!({ "cmd": "key", "name": "Escape" }));
        wait_key(&mut driver, "search-tile-103");
        assert_eq!(state(&mut driver)["viewer"], "Closed", "viewer closed back on the grid");

        // Reopen over the grid (input holds the label), clear it, pick the album.
        open_search(&mut driver);
        cmd(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "search-input" }));
        cmd(&mut driver, &serde_json::json!({ "cmd": "key", "name": "Home" }));
        for _ in 0.."beach".len() {
            cmd(&mut driver, &serde_json::json!({ "cmd": "key", "name": "Delete" }));
        }
        cmd(&mut driver, &serde_json::json!({ "cmd": "type", "text": "Journey" }));
        wait_key(&mut driver, "search-suggestion-0");
        cmd(
            &mut driver,
            &serde_json::json!({ "cmd": "tap", "key": "search-suggestion-0" }),
        );
        wait_key(&mut driver, "search-tile-102");
        wait_idle(&mut driver);
        assert!(tree_contains(&mut driver, "Journey album"), "album label shows");

        // The rail Search button reopens the dialog over the grid; Escape leaves it showing.
        cmd(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "rail-search" }));
        wait_key(&mut driver, "search-input");
        cmd(&mut driver, &serde_json::json!({ "cmd": "key", "name": "Escape" }));
        wait_key(&mut driver, "search-tile-102");

        // Leave to Home: search drops, the gallery is back.
        cmd(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "rail-photos" }));
        wait_idle(&mut driver);
        assert_eq!(state(&mut driver)["section"], "Photos");
        assert!(!tree_contains(&mut driver, "search-tile-"), "search grid gone");

        // Rail Search from Photos opens the dialog; Escape dismisses it back to Photos.
        cmd(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "rail-search" }));
        wait_key(&mut driver, "search-input");
        cmd(&mut driver, &serde_json::json!({ "cmd": "key", "name": "Escape" }));
        wait_idle(&mut driver);
        assert_eq!(state(&mut driver)["section"], "Photos", "dismiss returns to Photos");

        // Sign out and back in: attempts reset, search works over the new session.
        cmd(
            &mut driver,
            &serde_json::json!({ "cmd": "tap", "key": "account-sign-out" }),
        );
        wait_key(&mut driver, "auth-signout-confirm");
        cmd(
            &mut driver,
            &serde_json::json!({ "cmd": "tap", "key": "auth-signout-confirm" }),
        );
        wait_key(&mut driver, "auth-email-screen");
        // Manual re-sign-in (the shared helper assumes a pristine email field; the
        // sign-out may leave the typed address in the editor, so clear it first).
        cmd(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "auth-email" }));
        cmd(&mut driver, &serde_json::json!({ "cmd": "key", "name": "Home" }));
        for _ in 0..24 {
            cmd(&mut driver, &serde_json::json!({ "cmd": "key", "name": "Delete" }));
        }
        cmd(
            &mut driver,
            &serde_json::json!({ "cmd": "type_env", "var": "ENTE_TEST_EMAIL" }),
        );
        wait_idle(&mut driver);
        cmd(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "auth-primary" }));
        wait_key(&mut driver, "auth-code-screen");
        cmd(
            &mut driver,
            &serde_json::json!({ "cmd": "type_env", "var": "ENTE_TEST_CODE" }),
        );
        wait_key(&mut driver, "auth-password-screen");
        wait_idle(&mut driver);
        cmd(
            &mut driver,
            &serde_json::json!({ "cmd": "tap", "key": "auth-password" }),
        );
        cmd(
            &mut driver,
            &serde_json::json!({ "cmd": "type_env", "var": "ENTE_TEST_PASSWORD" }),
        );
        wait_idle(&mut driver);
        cmd(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "auth-primary" }));
        wait_key(&mut driver, "root");
        wait_idle(&mut driver);
        open_search(&mut driver);
        cmd(&mut driver, &serde_json::json!({ "cmd": "tap", "key": "search-input" }));
        cmd(&mut driver, &serde_json::json!({ "cmd": "type", "text": "mountain" }));
        wait_key(&mut driver, "search-suggestion-0");
        cmd(
            &mut driver,
            &serde_json::json!({ "cmd": "tap", "key": "search-suggestion-0" }),
        );
        wait_key(&mut driver, "search-tile-102");
        wait_idle(&mut driver);
    }
}
