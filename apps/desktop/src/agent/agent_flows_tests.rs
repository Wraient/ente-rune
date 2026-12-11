//! Full-session driver journeys over the loopback mock: sign-in flows, evidence
//! redaction through real screens, teardown reporting and gesture aims. Unit and
//! protocol-shape tests live in `agent_tests`; the shared session helpers
//! (`session`, `run`, `wait_screen`, `assert_redacted`) live there too.

use super::agent_tests::{PIN, assert_redacted, run, session, wait_screen};
use super::driver::Driver;
use super::protocol::drag_step_pos;
/// The full mock sign-in on a `--mock-items` session: email, the auto-submitting
/// 6-digit code (no primary tap: the paste submits), password, then the seeded
/// grid. Taps land after `idle` so async arrivals cannot shift coordinates.
pub(crate) fn sign_in(driver: &mut Driver) {
    wait_screen(driver, "auth-email-screen");
    run(driver, &serde_json::json!({"cmd": "tap", "key": "auth-email"}));
    run(
        driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_EMAIL"}),
    );
    run(
        driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    run(driver, &serde_json::json!({"cmd": "tap", "key": "auth-primary"}));
    wait_screen(driver, "auth-code-screen");
    // The complete code auto-submits on paste; tapping primary would submit an
    // empty password on the next screen.
    run(driver, &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_CODE"}));
    wait_screen(driver, "auth-password-screen");
    run(
        driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    run(driver, &serde_json::json!({"cmd": "tap", "key": "auth-password"}));
    run(
        driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_PASSWORD"}),
    );
    run(
        driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    run(driver, &serde_json::json!({"cmd": "tap", "key": "auth-primary"}));
    run(
        driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "root"}, "timeout_ms": 60_000, "expect": {"state": {"auth": "SignedIn"}}}),
    );
}

/// The seeded fixture library survives sign-in as the grid, and a scrubber drag
/// settles back to idle: the resume `SignedOut` clears the initial fixture, so the
/// driver reseeds it on the first `SignedIn` frame.
#[test]
fn mock_items_keep_the_grid_after_sign_in() {
    let (mut driver, _dir) = session(Some(600));
    sign_in(&mut driver);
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

/// Drive to the code screen with a 4-digit PIN waiting: an incomplete code never
/// auto-submits, so the digits stay visible and every evidence path must redact
/// them (a 6-digit code would submit and hide the evidence).
fn reach_pin_screen(driver: &mut Driver) {
    wait_screen(driver, "auth-email-screen");
    run(driver, &serde_json::json!({"cmd": "tap", "key": "auth-email"}));
    run(
        driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_EMAIL"}),
    );
    run(
        driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    run(driver, &serde_json::json!({"cmd": "tap", "key": "auth-primary"}));
    wait_screen(driver, "auth-code-screen");
    run(driver, &serde_json::json!({"cmd": "tap", "key": "auth-code-0"}));
    let reply = run(driver, &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_PIN"}));
    assert_redacted(&reply);
    // Still showing: the incomplete PIN did not submit.
    let reply = run(driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(reply["state"]["auth"], "EmailCode");
}

/// Every PIN digit must be absent as a standalone value: code-box digits render
/// as one-character rows, never as the contiguous PIN, so a whole-PIN check
/// would pass while every digit leaks.
fn assert_no_pin_digits(evidence: &str, what: &str) {
    for digit in PIN.chars() {
        let quoted = format!("\"{digit}\"");
        assert!(
            !evidence.contains(&quoted),
            "PIN digit {digit} leaked into {what}: {evidence}"
        );
    }
}
/// A 4-digit PIN typed into a code box appears in no reply: the tree, a11y and
/// the timeout diagnostic all redact code-box contents.
#[test]
fn pin_digits_are_redacted_on_every_evidence_path() {
    let (mut driver, _dir) = session(None);
    reach_pin_screen(&mut driver);
    for command in [serde_json::json!({"cmd": "tree"}), serde_json::json!({"cmd": "a11y"})] {
        let reply = run(&mut driver, &command);
        assert_no_pin_digits(&serde_json::to_string(&reply).unwrap(), &command["cmd"].to_string());
    }
    let reply = driver.execute(&serde_json::json!({"cmd": "wait", "for": {"key": "no-such-key"}, "timeout_ms": 500}));
    assert_eq!(reply["ok"], false);
    assert_no_pin_digits(reply["error"].as_str().unwrap_or_default(), "wait diagnostic");
}

/// The transcript holds the same redacted values the replies carry: the typed
/// command names only its variable, and the recorded tree has no digits.
#[test]
fn transcript_holds_no_pin_digits() {
    use super::protocol::{open_transcript, record_line};
    let (mut driver, dir) = session(None);
    reach_pin_screen(&mut driver);
    let run_dir = dir.path().join("evidence");
    std::fs::create_dir_all(&run_dir).unwrap();
    let transcript = open_transcript(&run_dir).unwrap();
    record_line(
        &transcript,
        "in",
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_PIN"}),
    )
    .unwrap();
    let reply = driver.execute(&serde_json::json!({"cmd": "tree"}));
    record_line(&transcript, "out", &reply).unwrap();
    drop(transcript);
    let text = std::fs::read_to_string(run_dir.join("transcript.jsonl")).unwrap();
    assert_no_pin_digits(&text, "transcript");
}

/// `finish` writes the final tree alongside state and focus, and reports a
/// failed teardown instead of exiting 0 behind a good dump.
#[test]
fn finish_writes_the_final_tree() {
    let (mut driver, dir) = session(None);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
    );
    driver.finish().unwrap();
    let final_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("run/final.json")).unwrap()).unwrap();
    assert!(
        !final_json["tree"].as_array().unwrap().is_empty(),
        "final.json has no tree: {final_json}"
    );
}

/// Overflowing the mock's request history fails `finish`, even though the dump
/// itself succeeds: both teardown steps run and the first error is returned.
#[test]
fn finish_reports_a_failed_mock_teardown() {
    use std::io::{Read as _, Write as _};
    let (mut driver, _dir) = session(None);
    let address = driver.mock_endpoint().unwrap();
    // Many medium headers trip the mock's byte-budget overflow marker. The server
    // answers 413 and drops a connection that still has unread bytes, which reads
    // as a reset; instead a second, normal request barriers on the server's
    // sequential accept loop, so its response proves the poison was recorded.
    let mut poison = std::net::TcpStream::connect(address).unwrap();
    let header = "X-Pad: ".to_owned() + &"x".repeat(32) + "\r\n";
    poison
        .write_all(format!("GET /probe HTTP/1.1\r\n{}\r\n", header.repeat(2000)).as_bytes())
        .unwrap();
    drop(poison);
    let mut barrier = std::net::TcpStream::connect(address).unwrap();
    barrier
        .write_all(b"GET /probe HTTP/1.1\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = Vec::new();
    barrier.read_to_end(&mut response).unwrap();
    assert!(response.starts_with(b"HTTP/1.1"), "barrier got no mock response");
    let error = driver.finish().unwrap_err();
    assert!(error.contains("mock teardown"), "teardown failure swallowed: {error}");
}

/// Cancelling sign-out keeps the gallery: the dialog states count as signed in,
/// so no reseed replaces it on the way back. While the dialog shows, a tap far
/// outside the window hits nothing and must fail instead of tapping through.
///
/// Scroll note: cancelling still remounts the gallery (Root::Auth replaces Main
/// while the dialog shows), and a remount resets the scroll offset by gallery
/// design (#67) — restoring it needs gallery scroll-restore on mount, tracked in
/// #128 as a separate capability. This test pins what the seed fix guarantees:
/// the same gallery object comes back (Grid, 600 items), not a fresh fixture.
#[test]
fn sign_out_cancel_keeps_the_gallery_and_void_taps_fail() {
    let (mut driver, _dir) = session(Some(600));
    sign_in(&mut driver);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "scrubber-thumb"}, "timeout_ms": 60_000}),
    );
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "find", "key": "scrubber-thumb"}),
    );
    let (home_x, home_y) = (reply["x"].as_f64().unwrap(), reply["y"].as_f64().unwrap());
    run(
        &mut driver,
        &serde_json::json!({"cmd": "drag", "from": {"key": "scrubber-thumb"}, "dy": 100.0, "steps": 12}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "find", "key": "scrubber-thumb"}),
    );
    let (moved_x, moved_y) = (reply["x"].as_f64().unwrap(), reply["y"].as_f64().unwrap());
    assert!(
        (moved_x - home_x, moved_y - home_y) != (0.0, 0.0),
        "drag did not move the thumb"
    );
    // The dialog replaces the gallery: with it showing, a tap far outside the
    // window hits nothing and must fail instead of reporting success.
    run(
        &mut driver,
        &serde_json::json!({"cmd": "tap", "key": "account-sign-out"}),
    );
    wait_screen(&mut driver, "auth-signout-dialog");
    let reply = driver.execute(&serde_json::json!({"cmd": "tap", "x": 99999.0, "y": 99999.0}));
    assert_eq!(reply["ok"], false, "tap into the void passed: {reply}");
    assert!(reply["error"].as_str().unwrap_or_default().contains("not hittable"));
    run(
        &mut driver,
        &serde_json::json!({"cmd": "tap", "key": "auth-signout-cancel"}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    let reply = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(reply["state"]["auth"], "SignedIn");
    assert_eq!(reply["state"]["gallery"]["screen"], "Grid");
    assert_eq!(reply["state"]["gallery"]["items"], 600);
}

/// `drag` and `wheel` reach the app: a scrubber drag moves the scroll position
/// and a wheel moves it back. The positions come from `find` (presented app
/// state), never from the driver's recorded inputs: ignoring the pointer or
/// the wheel delivery leaves the thumb where it was and fails this test.
/// (The scrubber maps only the drag's y to a seek, matching Electron, so the
/// horizontal component rides the same pointer path without disturbing x; its
/// threading through the endpoint is pinned by the `drag_step_pos` math below.)
#[test]
fn drag_and_wheel_move_the_scroll_position() {
    let (mut driver, _dir) = session(Some(600));
    sign_in(&mut driver);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "scrubber-thumb"}, "timeout_ms": 60_000}),
    );
    let thumb = |driver: &mut Driver| {
        let reply = run(driver, &serde_json::json!({"cmd": "find", "key": "scrubber-thumb"}));
        (reply["x"].as_f64().unwrap(), reply["y"].as_f64().unwrap())
    };
    let (home_x, home_y) = thumb(&mut driver);
    // A diagonal drag: the vertical component seeks down the rail while the
    // horizontal component rides along without disturbing x.
    run(
        &mut driver,
        &serde_json::json!({"cmd": "drag", "from": {"key": "scrubber-thumb"}, "dy": 240.0, "dx": 50.0, "steps": 5}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    let (moved_x, moved_y) = thumb(&mut driver);
    assert!(moved_y > home_y + 10.0, "drag ignored: thumb stayed at y={home_y}");
    assert!(
        (moved_x - home_x).abs() < 1.0,
        "drag disturbed x: {home_x} -> {moved_x}"
    );
    // A wheel back toward the start returns the thumb toward where it was
    // (positive `dy` moves content down; calibrated: +3000 moves ~30pt).
    run(&mut driver, &serde_json::json!({"cmd": "wheel", "dy": 3000.0}));
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    let (_, back_y) = thumb(&mut driver);
    assert!(back_y < moved_y - 10.0, "wheel ignored: thumb stayed at y={moved_y}");
    // Fraction-first interpolation stays finite for huge deltas whose endpoint
    // is finite: `dx * i` would overflow on step 4.
    let (ox, _) = drag_step_pos(0.0, 0.0, 1e38, 0.0, 4, 10);
    assert!(ox.is_finite(), "drag overflowed to {ox}");
    assert_eq!(drag_step_pos(10.0, 20.0, 50.0, 0.0, 5, 5), (60.0, 20.0));
}

/// A drag from nowhere hits nothing: `verify_hit` fails it instead of pressing
/// into the void and reporting success.
#[test]
fn drag_from_void_fails() {
    let (mut driver, _dir) = session(Some(600));
    sign_in(&mut driver);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "scrubber-thumb"}, "timeout_ms": 60_000}),
    );
    let reply = driver.execute(&serde_json::json!({"cmd": "drag", "from": {"x": 99999.0, "y": 99999.0}, "dy": 10.0}));
    assert_eq!(reply["ok"], false, "drag from the void passed: {reply}");
    assert!(reply["error"].as_str().unwrap_or_default().contains("not hittable"));
    // Non-finite gestures fail before the pointer goes down.
    for bad in [
        serde_json::json!({"cmd": "drag", "from": {"key": "scrubber-thumb"}, "dy": 10.0, "dx": 1e39}),
        serde_json::json!({"cmd": "wheel", "dy": 1e39}),
    ] {
        let reply = driver.execute(&bad);
        assert_eq!(reply["ok"], false, "non-finite gesture passed: {reply}");
    }
}

/// Text lookup never reveals code-box digits: `find`/`tap` by digit fail while
/// lookup by box key and by the ordinary heading still work.
#[test]
fn pin_text_lookup_does_not_reveal_digits() {
    let (mut driver, _dir) = session(None);
    reach_pin_screen(&mut driver);
    for digit in PIN.chars().map(|c| c.to_string()) {
        let reply = driver.execute(&serde_json::json!({"cmd": "find", "text": digit}));
        assert_eq!(reply["ok"], false, "digit {digit} found by text: {reply}");
        let reply = driver.execute(&serde_json::json!({"cmd": "tap", "text": digit}));
        assert_eq!(reply["ok"], false, "digit {digit} tapped by text: {reply}");
    }
    // By box key: the boxes are still focusable.
    let reply = run(&mut driver, &serde_json::json!({"cmd": "find", "key": "auth-code-0"}));
    assert_eq!(reply["matched"], "key:auth-code-0");
    // Ordinary heading text survives redaction and stays findable.
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "find", "text": "Check your inbox"}),
    );
    assert_eq!(reply["matched"], "text:Check your inbox");
}

/// A failing `expect` reports `expected`/`actual` and never leaks digits: on the
/// PIN screen the auto snap is skipped (pixels would show the digits), while the
/// diagnostic dumps stay redacted.
#[test]
fn failed_expect_reports_without_leaking_digits() {
    let (mut driver, _dir) = session(None);
    reach_pin_screen(&mut driver);
    let reply = driver.execute(&serde_json::json!({"cmd": "tree", "expect": {"state": {"auth": "SignedIn"}}}));
    assert_eq!(reply["ok"], false, "mismatched expect passed: {reply}");
    assert!(reply.get("expected").is_some(), "no expected dump: {reply}");
    assert!(reply.get("actual").is_some(), "no actual dump: {reply}");
    assert!(reply.get("snap").is_some(), "no snap field: {reply}");
    assert_eq!(reply["snap"], serde_json::Value::Null, "code-box snap leaked pixels");
    assert_no_pin_digits(&serde_json::to_string(&reply).unwrap(), "failed expect reply");
    // The skipped snap writes no file.
    let run_dir = &driver.run_dir;
    assert!(
        !run_dir.join("expect-fail-0.png").exists(),
        "code-box failure snap was written"
    );
}

/// A failing `expect` while a password is revealed skips its auto snap: the
/// tree and a11y stay redacted either way, but the pixels would show the
/// password, so no path is returned and no file is written. Hiding the field
/// again re-arms the snap (where a GPU exists to render one).
#[test]
fn failed_expect_skips_its_snap_while_a_password_is_revealed() {
    let (mut driver, _dir) = session(None);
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
    // The complete code auto-submits on paste: no primary tap, which would
    // submit an empty password on the next screen.
    run(
        &mut driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_CODE"}),
    );
    wait_screen(&mut driver, "auth-password-screen");
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-password"}));
    run(
        &mut driver,
        &serde_json::json!({"cmd": "type_env", "var": "ENTE_TEST_PASSWORD"}),
    );
    // Reveal through the production toggle, then fail an expect.
    run(
        &mut driver,
        &serde_json::json!({"cmd": "tap", "key": "auth-password-toggle"}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    let failing = serde_json::json!({"cmd": "tree", "expect": {"state": {"auth": "SignedIn"}}});
    let reply = driver.execute(&failing);
    assert_eq!(reply["ok"], false, "mismatched expect passed: {reply}");
    assert_eq!(
        reply["snap"],
        serde_json::Value::Null,
        "revealed password snap leaked pixels"
    );
    assert_redacted(&reply);
    let stored = driver.run_dir.clone();
    assert!(
        !stored.join("expect-fail-0.png").exists(),
        "revealed-password failure snap was written"
    );
    // Repeated failures stay quiet: no snap is armed, so no file accumulates
    // and the session keeps answering.
    for _ in 0..25 {
        let reply = driver.execute(&failing);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["snap"], serde_json::Value::Null);
    }
    assert!(
        std::fs::read_dir(&stored)
            .unwrap()
            .all(|entry| { !entry.unwrap().file_name().to_string_lossy().starts_with("expect-fail-") }),
        "repeated revealed failures wrote snaps"
    );
    let reply = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(reply["state"]["auth"], "Password");
    // Hiding again re-arms the snap where a GPU exists to render one.
    run(
        &mut driver,
        &serde_json::json!({"cmd": "tap", "key": "auth-password-toggle"}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    if rune::render::Gpu::test_headless().is_none() {
        eprintln!("SKIP revealed-password snap re-arm: no GPU adapter");
        return;
    }
    let reply = driver.execute(&failing);
    assert_eq!(reply["ok"], false, "mismatched expect passed: {reply}");
    assert!(
        reply["snap"].is_string(),
        "hidden password failure wrote no snap: {reply}"
    );
    assert!(
        stored.join("expect-fail-0.png").exists(),
        "hidden-password failure snap was not written"
    );
}

/// A `drop_files` verb injection lands in the collection selector through
/// the real window-drop route, and the upload summary reports it.
#[test]
fn drop_files_enters_the_collection_selector() {
    let (mut driver, _dir) = session(Some(600));
    sign_in(&mut driver);
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "drop_files", "paths": ["/fixture/a.jpg", "/fixture/b.jpg"]}),
    );
    assert_eq!(reply["dropped"], 2);
    let reply = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(reply["state"]["upload"]["state"], "ChoosingCollection");
    assert_eq!(reply["state"]["upload"]["sources"], 2);
    assert_eq!(reply["state"]["upload"]["session"], serde_json::Value::Null);
}

/// The hit rule: the target itself and either direction along its tree path
/// land (a tap bubbles through containers); anything else is covered.
#[test]
fn hit_lands_on_the_target_and_its_containers() {
    use super::protocol::hit_lands;
    assert!(hit_lands("card", "card"));
    assert!(hit_lands("card", "card/button"));
    assert!(hit_lands("card/button/label", "card/button"));
    assert!(!hit_lands("card", "dialog"));
    assert!(!hit_lands("card/button", "card/other"));
    assert!(!hit_lands("t600", "auth-signout-dialog/col/#0"));
}

/// A driver session against the upload-album mock (one owned album, upload routes,
/// created files echoed on the next files diff), with no fixture reseed.
fn session_upload_album() -> (Driver, tempfile::TempDir) {
    use std::collections::HashMap;

    crate::mock_accounts_tests::once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mock = crate::mock_accounts_tests::MockAccounts::start_with_upload_album("hunter2-agent-sentinel").unwrap();
    let endpoint = mock.endpoint();
    let mut secrets: HashMap<String, ente_feature_auth::Secret> = HashMap::new();
    secrets.insert(
        "ENTE_TEST_EMAIL".into(),
        ente_feature_auth::Secret::new("fixture@example.com".into()),
    );
    secrets.insert("ENTE_TEST_CODE".into(), ente_feature_auth::Secret::new("123456".into()));
    secrets.insert(
        "ENTE_TEST_PASSWORD".into(),
        ente_feature_auth::Secret::new("hunter2-agent-sentinel".into()),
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

/// The 2026-12-11 bug, end to end over the loopback mock: drop a photo, upload it
/// to the album, and it shows in All in the same session — no restart. The upload's
/// reconcile sync commits the created file to the replica and the Live gallery
/// reloads on `SyncDone`. (Mock only; never the real account.)
#[test]
fn uploaded_photo_appears_in_all_without_a_restart() {
    let (mut driver, _dir) = session_upload_album();
    sign_in(&mut driver);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 120_000}),
    );
    let reply = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(
        reply["state"]["gallery"]["items"], 0,
        "empty library at sign-in: {reply}"
    );

    let photo = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../features/ente-feature-viewer/tests/fixtures/fit.jpg"
    );
    let reply = run(&mut driver, &serde_json::json!({"cmd": "drop_files", "paths": [photo]}));
    assert_eq!(reply["dropped"], 1);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "upload-albums"}, "timeout_ms": 60_000}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "tap", "key": "upload-album-42"}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "upload-dismiss"}, "timeout_ms": 60_000, "expect": {"state": {"upload": {"state": "Done", "collection": 42}}}}),
    );
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "upload-dismiss"}));

    // Poll state until the post-upload sync + reload lands the photo in All.
    let mut landed = false;
    for _ in 0..400 {
        driver.pump();
        let reply = run(&mut driver, &serde_json::json!({"cmd": "state"}));
        if reply["state"]["gallery"]["items"] == 1 {
            landed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        landed,
        "uploaded photo never appeared in All: {:?}",
        run(&mut driver, &serde_json::json!({"cmd": "state"}))
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    let reply = run(&mut driver, &serde_json::json!({"cmd": "state"}));
    assert_eq!(reply["state"]["gallery"]["items"], 1, "one photo in All: {reply}");
    assert_eq!(reply["state"]["upload"]["state"], "Idle", "panel dismissed: {reply}");
}
