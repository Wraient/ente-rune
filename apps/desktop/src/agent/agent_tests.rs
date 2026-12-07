//! In-process driver tests over the loopback mock (labeled mocks, never the service).
//!
//! Every test builds a real engine on a scratch profile with the mock accounts server,
//! then drives it through the JSON protocol exactly as `scripts/agent-drive` would.

use super::driver::Driver;
use ente_feature_auth::Secret;
use std::collections::HashMap;

const EMAIL: &str = "fixture@example.com";
const CODE: &str = "123456";
const PASSWORD: &str = "hunter2-agent-sentinel";
/// A stand-in secret that must never surface in replies, the tree, a11y, state or logs.
const SECRET_SENTINEL: &str = "s3ntinel-driver-redaction-probe";

/// A fresh mock-backed session on a scratch profile; the real profile is never touched.
fn session(items: Option<usize>) -> (Driver, tempfile::TempDir) {
    crate::mock_accounts_tests::once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mock = if items.is_some() {
        crate::mock_accounts_tests::MockAccounts::start_with_empty_library(PASSWORD).unwrap()
    } else {
        crate::mock_accounts_tests::MockAccounts::start(PASSWORD).unwrap()
    };
    let endpoint = mock.endpoint();
    let mut secrets: HashMap<String, Secret> = HashMap::new();
    secrets.insert("ENTE_TEST_EMAIL".into(), Secret::new(EMAIL.into()));
    secrets.insert("ENTE_TEST_CODE".into(), Secret::new(CODE.into()));
    secrets.insert("ENTE_TEST_PASSWORD".into(), Secret::new(PASSWORD.into()));
    secrets.insert("ENTE_TEST_PROBE".into(), Secret::new(SECRET_SENTINEL.into()));
    let config = ente_sync::Config {
        endpoint,
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 1024 * 1024,
        plaintext_session_fallback: true,
    };
    let run_dir = dir.path().join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let driver = Driver::start_for_test(config, Some(mock), items, secrets, &run_dir).unwrap();
    (driver, dir)
}

/// Run one command and require success, returning the reply.
fn run(driver: &mut Driver, command: &serde_json::Value) -> serde_json::Value {
    let reply = driver.execute(command);
    assert_eq!(reply["ok"], true, "command {command} failed: {reply}");
    reply
}

/// Run one command and require failure, returning the reply.
fn run_fails(driver: &mut Driver, command: &serde_json::Value) -> serde_json::Value {
    let reply = driver.execute(command);
    assert_eq!(reply["ok"], false, "command {command} unexpectedly passed: {reply}");
    reply
}

/// Assert no secret value surfaces in a reply: the planted probe plus the real mock
/// account secrets. (The typed email legitimately shows in the tree afterwards, as with
/// a real user typing it; it must still never appear in a command, reply or transcript.)
fn assert_redacted(reply: &serde_json::Value) {
    let text = serde_json::to_string(reply).unwrap();
    for secret in [SECRET_SENTINEL, PASSWORD, CODE] {
        assert!(!text.contains(secret), "secret leaked into reply: {text}");
    }
}

/// Wait for a screen key, then for the app to go quiet, so taps land on the settled
/// layout: async arrivals (font loads) can shift coordinates after the first present.
fn wait_screen(driver: &mut Driver, key: &str) {
    run(
        driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": key}, "timeout_ms": 60_000}),
    );
    run(
        driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
}

#[test]
fn protocol_round_trip_over_mock() {
    let (mut driver, _dir) = session(None);
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
    );
    assert!(reply["frame"].as_u64().unwrap_or(0) > 0);
    let reply = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(reply["state"]["auth"], "Email");
    let reply = run(&mut driver, &serde_json::json!({"cmd": "tree"}));
    assert!(reply["tree"].is_array());
    let reply = run(&mut driver, &serde_json::json!({"cmd": "a11y"}));
    assert!(reply["a11y"].is_object() || reply["a11y"].is_array() || reply["a11y"].is_null());
    // Unknown commands fail loudly instead of hanging the client.
    let reply = driver.execute(&serde_json::json!({"cmd": "frobnicate"}));
    assert_eq!(reply["ok"], false);
    let reply = run(&mut driver, &serde_json::json!({"cmd": "find", "key": "auth-primary"}));
    assert!(reply["x"].as_f64().is_some());
}

#[test]
fn tap_by_key_text_and_label() {
    let (mut driver, _dir) = session(None);
    wait_screen(&mut driver, "auth-email-screen");
    // By key: focusing the email field presents its focus key.
    let reply = run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-email"}));
    assert_eq!(reply["matched"], "key:auth-email");
    assert_eq!(
        run(&mut driver, &serde_json::json!({"cmd": "tree"}))["focus"],
        "auth-email"
    );
    // By visible button text.
    let reply = run(&mut driver, &serde_json::json!({"cmd": "tap", "text": "Login"}));
    assert_eq!(reply["matched"], "text:Login");
    // By accessible label.
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "find", "label": "Email address"}),
    );
    assert_eq!(reply["matched"], "label:Email address");
}

#[test]
fn wait_timeout_reports_a_diagnostic() {
    let (mut driver, _dir) = session(None);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
    );
    let reply = run_fails(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "no-such-key"}, "timeout_ms": 500}),
    );
    let error = reply["error"].as_str().unwrap_or_default();
    assert!(error.contains("timed out"), "no timeout note: {reply}");
    assert!(error.contains("state"), "no state dump: {reply}");
}

#[test]
fn idle_after_quiescence() {
    let (mut driver, _dir) = session(None);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
}

#[test]
fn snap_writes_a_non_empty_png() {
    let (mut driver, dir) = session(None);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
    );
    // Rune's own GPU-test convention: without an adapter this run reports a skip line.
    if rune::render::Gpu::test_headless().is_none() {
        eprintln!("SKIP snap_writes_a_non_empty_png: no GPU adapter");
        return;
    }
    let path = dir.path().join("snap.png");
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "snap", "path": path.to_str().unwrap()}),
    );
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.len() > 100, "snap too small: {} bytes", bytes.len());
    assert_eq!(&bytes[1..4], b"PNG", "not a PNG");
    let width = reply["width"].as_u64().unwrap();
    assert!(width > 0);
    // A resize lands in the next snap's dimensions.
    run(&mut driver, &serde_json::json!({"cmd": "resize", "w": 800, "h": 600}));
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "snap", "path": path.to_str().unwrap()}),
    );
    assert_eq!(
        (reply["width"].as_u64().unwrap(), reply["height"].as_u64().unwrap()),
        (800, 600)
    );
}

/// The full mock journey through the protocol: type_env email, code and password, sign
/// in, sign out, and prove the probe secret appears in no reply, tree, a11y or state.
#[test]
fn login_logout_journey_with_redaction() {
    let (mut driver, _dir) = session(None);
    wait_screen(&mut driver, "auth-email-screen");
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-email"}));
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_EMAIL"}),
    );
    assert_redacted(&reply);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-primary"}));

    wait_screen(&mut driver, "auth-code-screen");
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_CODE"}),
    );
    assert_redacted(&reply);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-primary"}));
    wait_screen(&mut driver, "auth-password-screen");

    let reply = run(&mut driver, &serde_json::json!({"cmd": "tree"}));
    assert_redacted(&reply);
    let reply = run(&mut driver, &serde_json::json!({"cmd": "a11y"}));
    assert_redacted(&reply);
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-password"}));
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_PASSWORD"}),
    );
    assert_redacted(&reply);
    let reply = run(&mut driver, &serde_json::json!({"cmd": "tree"}));
    assert_redacted(&reply);
    assert!(!serde_json::to_string(&reply).unwrap().contains(PASSWORD));
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-primary"}));
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "root"}, "timeout_ms": 60_000, "expect": {"state": {"auth": "SignedIn"}}}),
    );

    // Signed out again through the rail's Logout row and the confirmation dialog.
    run(
        &mut driver,
        &serde_json::json!({"cmd": "tap", "key": "account-sign-out"}),
    );
    wait_screen(&mut driver, "auth-signout-dialog");
    run(
        &mut driver,
        &serde_json::json!({"cmd": "tap", "key": "auth-signout-confirm"}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
    );
    let reply = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(reply["state"]["auth"], "Email");
    assert_redacted(&reply);
}

/// The seeded fixture library survives sign-in as the grid, and a scrubber drag
/// settles back to idle: the resume `SignedOut` clears the initial fixture, so the
/// driver reseeds it on the first `SignedIn` frame.
#[test]
fn mock_items_keep_the_grid_after_sign_in() {
    let (mut driver, _dir) = session(Some(600));
    wait_screen(&mut driver, "auth-email-screen");
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-email"}));
    run(
        &mut driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_EMAIL"}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-primary"}));
    wait_screen(&mut driver, "auth-code-screen");
    run(
        &mut driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_CODE"}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-primary"}));
    wait_screen(&mut driver, "auth-password-screen");
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-password"}));
    run(
        &mut driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_PASSWORD"}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-primary"}));
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "scrubber-thumb"}, "timeout_ms": 60_000}),
    );
    assert!(reply["frame"].as_u64().unwrap_or(0) > 0);
    let reply = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(reply["state"]["gallery"]["screen"], "Grid");
    assert_eq!(reply["state"]["gallery"]["items"], 600);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "drag", "from": {"key": "scrubber-thumb"}, "dy": -200.0, "steps": 12}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    let reply = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(reply["state"]["gallery"]["screen"], "Grid");
}

/// The same script twice against fresh mocks yields the same transcript: every command
/// and reply equal after removing the schedule-dependent `frame` counter. (Frame counts
/// depend on engine-thread scheduling; all presented states are identical.)
#[test]
fn same_script_twice_gives_the_same_transcript() {
    let script = vec![
        serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
        // Settle async arrivals (font loads) before tapping: coordinates must be stable.
        serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
        serde_json::json!({"cmd": "state"}),
        serde_json::json!({"cmd": "tap", "key": "auth-email"}),
        serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_EMAIL"}),
        serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
        serde_json::json!({"cmd": "tree"}),
        serde_json::json!({"cmd": "tap", "key": "auth-primary"}),
        serde_json::json!({"cmd": "wait", "for": {"key": "auth-code-screen"}, "timeout_ms": 60_000}),
        serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
        serde_json::json!({"cmd": "state"}),
        serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_CODE"}),
        serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
        serde_json::json!({"cmd": "tap", "key": "auth-primary"}),
        serde_json::json!({"cmd": "wait", "for": {"key": "auth-password-screen"}, "timeout_ms": 60_000}),
        serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
        serde_json::json!({"cmd": "state"}),
    ];
    let once = run_script(&script);
    let twice = run_script(&script);
    assert_eq!(once, twice);
}

/// Run the script lines on a fresh session and collect the transcript (sans `frame`).
/// Every command must succeed: a failing reply fails the test before comparison, so
/// equal transcripts always mean equal successful runs.
fn run_script(script: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let (mut driver, _dir) = session(None);
    script
        .iter()
        .map(|command| {
            let mut reply = run(&mut driver, command);
            reply.as_object_mut().unwrap().remove("frame");
            serde_json::json!({"in": crate::agent::scrub_command(command), "out": reply})
        })
        .collect()
}

#[test]
fn malformed_expect_fails_before_the_command_runs() {
    let (mut driver, _dir) = session(None);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
    );
    // A non-object expect, an unknown predicate and a wrongly typed one all fail
    // without running the command (no `tree` key in the reply proves no dispatch).
    for bad in [
        serde_json::json!({"cmd": "tree", "expect": 42}),
        serde_json::json!({"cmd": "tree", "expect": {"bogus": 1}}),
        serde_json::json!({"cmd": "tree", "expect": {"tree_contains": 42}}),
    ] {
        let reply = driver.execute(&bad);
        assert_eq!(reply["ok"], false, "malformed expect passed: {reply}");
        assert!(reply.get("tree").is_none(), "command ran despite bad expect: {reply}");
        assert!(
            reply["error"].as_str().unwrap_or_default().contains("expect"),
            "error names the problem: {reply}"
        );
    }
}

#[test]
fn type_text_and_key_names_never_reach_the_transcript_line() {
    let typed = serde_json::json!({"cmd": "type", "text": "hunter2"});
    assert_eq!(crate::agent::scrub_command(&typed)["text"], "***");
    let key = serde_json::json!({"cmd": "key", "name": "q"});
    assert_eq!(crate::agent::scrub_command(&key)["name"], "***");
    let env = serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_PASSWORD"});
    assert_eq!(env, crate::agent::scrub_command(&env));
}

/// A secret pasted while a plain field is focused is refused before anything is
/// typed, so the value can never surface in the tree, the a11y dump or a snap.
#[test]
fn type_env_refuses_secrets_into_plain_fields() {
    let (mut driver, _dir) = session(None);
    wait_screen(&mut driver, "auth-email-screen");
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-email"}));
    let reply = driver.execute(&serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_PASSWORD"}));
    assert_eq!(
        reply["ok"], false,
        "secret paste into a plain field must be refused: {reply}"
    );
    // The refusal happens before typing: nothing secret reached the tree or a11y.
    let reply = run(&mut driver, &serde_json::json!({"cmd": "tree"}));
    assert_redacted(&reply);
    assert!(!serde_json::to_string(&reply).unwrap().contains(PASSWORD));
    let reply = run(&mut driver, &serde_json::json!({"cmd": "a11y"}));
    assert_redacted(&reply);
}

#[test]
fn agent_flags_are_taken_in_agent_mode_only() {
    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }
    let o = crate::options::parse(args(
        "--agent --mock --mock-items 600 --profile-dir /tmp/p --run-dir /tmp/r --size 800x600 --scale 2 --theme light",
    ))
    .unwrap();
    assert!(o.agent && o.mock);
    assert_eq!(o.mock_items, Some(600));
    assert_eq!(o.profile_dir, Some("/tmp/p".into()));
    assert_eq!(o.run_dir, Some("/tmp/r".into()));
    assert_eq!(o.agent_size, Some((800.0, 600.0)));
    assert_eq!(o.agent_scale, Some(2.0));
    assert_eq!(o.agent_dark, Some(false));
    assert!(o.rune.is_empty());
    assert!(crate::options::parse(args("--agent --clock someday")).is_err());
    assert!(crate::options::parse(args("--agent --clock real")).is_err());
    assert!(crate::options::parse(args("--agent --clock virtual")).is_ok());
    assert!(crate::options::parse(args("--agent --size 800")).is_err());
    assert!(crate::options::parse(args("--agent --theme sepia")).is_err());
    // A directory flag followed by another flag is a missing argument, not a path.
    assert!(crate::options::parse(args("--agent --profile-dir --mock")).is_err());
    assert!(crate::options::parse(args("--agent --run-dir --mock")).is_err());
    // Without --agent the same flags still belong to Rune's tooling parser.
    let o = crate::options::parse(args("--snap a.png --scene gallery --size 800x600")).unwrap();
    assert!(!o.agent);
    assert_eq!(o.rune, args("--snap a.png --scene gallery --size 800x600"));
}

/// Every seed state × event pair: `NoSeed` never reseeds, `AwaitingSignIn` reseeds
/// once on sign-in, `Seeded` stays quiet until sign-out re-arms.
#[test]
fn seed_step_covers_every_state_and_event() {
    use super::driver::{SeedEffect, SeedEvent, SeedState, seed_step};
    let signed_out = SeedEvent::AuthChanged { signed_in: false };
    let signed_in = SeedEvent::AuthChanged { signed_in: true };
    // No seed never reseeds, in or out.
    assert_eq!(seed_step(&SeedState::NoSeed, signed_out), (SeedState::NoSeed, vec![]));
    assert_eq!(seed_step(&SeedState::NoSeed, signed_in), (SeedState::NoSeed, vec![]));
    // Waiting arms through sign-out and fires once on sign-in.
    assert_eq!(
        seed_step(&SeedState::AwaitingSignIn { items: 600 }, signed_out),
        (SeedState::AwaitingSignIn { items: 600 }, vec![])
    );
    assert_eq!(
        seed_step(&SeedState::AwaitingSignIn { items: 600 }, signed_in),
        (
            SeedState::Seeded { items: 600 },
            vec![SeedEffect::Reseed { items: 600 }]
        )
    );
    // Seeded stays quiet while signed in and re-arms on sign-out.
    assert_eq!(
        seed_step(&SeedState::Seeded { items: 600 }, signed_in),
        (SeedState::Seeded { items: 600 }, vec![])
    );
    assert_eq!(
        seed_step(&SeedState::Seeded { items: 600 }, signed_out),
        (SeedState::AwaitingSignIn { items: 600 }, vec![])
    );
}

/// Every run-loop state × event pair: only EOF, a successful `quit` or a closed
/// stdout reaches `Done`; empty lines and ordinary commands keep reading, and
/// `Done` stays done.
#[test]
fn run_loop_step_covers_every_state_and_event() {
    use super::{RunLoopEvent, RunLoopState, run_loop_step};
    use RunLoopEvent::{EmptyLine, Eof, Executed};
    use RunLoopState::{Done, Reading};
    let reading = |event| run_loop_step(&Reading, event);
    let done = |event| run_loop_step(&Done, event);
    assert_eq!(reading(Eof), Done);
    assert_eq!(reading(EmptyLine), Reading);
    for quit_and_ok in [false, true] {
        for write_failed in [false, true] {
            let event = Executed {
                quit_and_ok,
                write_failed,
            };
            let expected = if !quit_and_ok && !write_failed { Reading } else { Done };
            assert_eq!(reading(event), expected, "Reading + {event:?}");
            assert_eq!(done(event), Done, "Done + {event:?}");
        }
    }
    assert_eq!(done(Eof), Done);
    assert_eq!(done(EmptyLine), Done);
}

/// Idle is zero frames: read-only commands pump nothing, so two back-to-back
/// `state` replies carry the same frame.
#[test]
fn read_only_commands_pump_no_frames() {
    let (mut driver, _dir) = session(None);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
    );
    let first = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    let second = run(&mut driver, &serde_json::json!({"cmd": "tree"}));
    let third = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(first["frame"], second["frame"]);
    assert_eq!(second["frame"], third["frame"]);
}

/// Secrets live in redacting, zeroizing buffers: `Debug` never prints them and
/// `expose` is the only read path.
#[test]
fn secrets_are_redacting_and_zeroizing() {
    use ente_feature_auth::Secret;
    let secret = Secret::new("s3ntinel-driver-redaction-probe".into());
    assert_eq!(format!("{secret:?}"), "[REDACTED]");
    assert!(!format!("{secret:?}").contains("s3ntinel"));
    assert_eq!(secret.expose(), "s3ntinel-driver-redaction-probe");
}
