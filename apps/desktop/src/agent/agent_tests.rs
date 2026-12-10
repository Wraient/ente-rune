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
/// A 4-digit PIN: incomplete for the 6-digit boxes, so it stays visible without
/// auto-submitting and every evidence path must redact it.
pub(crate) const PIN: &str = "4729";

/// A fresh mock-backed session on a scratch profile; the real profile is never touched.
pub(crate) fn session(items: Option<usize>) -> (Driver, tempfile::TempDir) {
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
    secrets.insert("ENTE_TEST_PIN".into(), Secret::new(PIN.into()));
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
pub(crate) fn run(driver: &mut Driver, command: &serde_json::Value) -> serde_json::Value {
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
pub(crate) fn assert_redacted(reply: &serde_json::Value) {
    let text = serde_json::to_string(reply).unwrap();
    for secret in [SECRET_SENTINEL, PASSWORD, CODE] {
        assert!(!text.contains(secret), "secret leaked into reply: {text}");
    }
}

/// Wait for a screen key, then for the app to go quiet, so taps land on the settled
/// layout: async arrivals (font loads) can shift coordinates after the first present.
pub(crate) fn wait_screen(driver: &mut Driver, key: &str) {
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
    let dump = serde_json::to_string(&reply["a11y"]).unwrap();
    assert!(
        dump.contains("auth-email-screen"),
        "a11y dump names no presented keys: {dump}"
    );
    // An over-aggressive scrub would keep keys while dropping ordinary text:
    // the email label must survive alongside the screen key.
    assert!(
        dump.contains("Email address"),
        "a11y scrub dropped ordinary text: {dump}"
    );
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

/// `wait idle` must not pass while gallery tiles are still loading (#148):
/// frame quiet and a stable tree both hold while engine thumbnail fetches
/// are in flight (a decode submit changes no visible state and pixels are
/// not in the tree), so the verdict also requires snapshot readiness.
#[test]
fn idle_waits_for_in_flight_thumbnails() {
    use ente_feature_gallery::machine::{GalleryEvent, TileState};
    use ente_sync::Event as EngineEvent;

    let (mut driver, _dir) = session(None);
    // Drain the engine's startup answer first: left queued, it would clear
    // the staged gallery mid-wait (AuthChanged outside SignedIn clears tiles).
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
    );
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
    let files: Vec<ente_store::File> = (1..=8)
        .map(|id| ente_store::File {
            owner_id: 0,
            id,
            title: format!("{id}.jpg"),
            creation_time: 1_764_590_400_000_000 - id * 1_000,
            kind: "image".into(),
            width: None,
            height: None,
            visibility: "visible".into(),
        })
        .collect();
    // Stage a signed-in, measured gallery whose visible tiles are admitted
    // (Requested) with no engine answers behind them: stepping the model
    // only keeps every effect unrun, so nothing can complete or fail.
    driver.update_for_test(|s| {
        s.auth = ente_feature_auth::LoginView::new(ente_feature_auth::AuthState::SignedIn(
            ente_feature_auth::SignedInSession {
                user_id: 1,
                resumed: true,
                storage: None,
            },
        ));
        let m = &mut s.gallery.model;
        let signed_in = || {
            GalleryEvent::Engine(EngineEvent::AuthChanged(ente_sync::auth::AuthState::SignedIn {
                user_id: 1,
                resumed: true,
            }))
        };
        for event in [
            GalleryEvent::Resized {
                width: 1024.0,
                scale: 1.0,
            },
            signed_in(),
            GalleryEvent::Engine(EngineEvent::Timeline(files.clone())),
            GalleryEvent::VisibleRows(0..3),
            GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
                collections: 1,
                files: 8,
                trash: 0,
            })),
            GalleryEvent::Engine(EngineEvent::Timeline(files)),
        ] {
            let _ = ente_feature_gallery::machine::step(m, event);
        }
    });
    let mut loading = 0usize;
    driver.update_for_test(|s| loading = s.gallery.model.loading());
    assert!(loading > 0, "staged gallery must have loading tiles, got {loading}");

    // Quiet frames and a stable tree must not pass idle while tiles load.
    let reply = run_fails(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 3000}),
    );
    assert!(
        reply["error"].as_str().is_some_and(|e| e.contains("timed out")),
        "idle bypassed loading tiles: {reply}"
    );

    // Answer every admitted tile through the real machine path; completions
    // can admit ring tiles that were waiting for budget, so loop to quiescence.
    for _ in 0..16 {
        driver.update_for_test(|s| {
            let m = &mut s.gallery.model;
            let requested: Vec<(i64, u64, u64)> = m
                .tiles
                .iter()
                .filter_map(|(id, t)| match t.state {
                    TileState::Requested { generation, token, .. } => Some((*id, generation, token)),
                    _ => None,
                })
                .collect();
            for (id, generation, token) in requested {
                let _ = ente_feature_gallery::machine::step(
                    m,
                    GalleryEvent::Engine(EngineEvent::ThumbnailReady {
                        id,
                        generation,
                        token,
                        jpeg: vec![1, 2, 3],
                        // The driver test steps the machine directly, bypassing the
                        // shell's owner routing; the unallocated owner is the convention
                        // for unlinked/machine-level driving.
                        owner: ente_sync::ThumbOwner::default(),
                    }),
                );
                let _ = ente_feature_gallery::machine::step(
                    m,
                    GalleryEvent::Decoded(ente_media::Decoded {
                        id,
                        generation,
                        token,
                        result: Ok(ente_media::Rgba {
                            width: 1,
                            height: 1,
                            pixels: vec![0, 0, 0, 255],
                        }),
                    }),
                );
            }
        });
        let mut remaining = 0usize;
        driver.update_for_test(|s| remaining = s.gallery.model.loading());
        if remaining == 0 {
            break;
        }
    }
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": "idle", "timeout_ms": 60_000}),
    );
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
    // The complete code auto-submits on paste: no primary tap, which would submit
    // an empty password on the next screen.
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

#[test]
fn malformed_expect_fails_before_the_command_runs() {
    let (mut driver, _dir) = session(None);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60_000}),
    );
    // A non-object expect, an empty one, an unknown predicate and a wrongly typed
    // one all fail without running the command (no `tree` key in the reply proves
    // no dispatch). Each error names the problem.
    for bad in [
        serde_json::json!({"cmd": "tree", "expect": 42}),
        serde_json::json!({"cmd": "tree", "expect": {}}),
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
    // An unknown top-level field fails the same way, naming the field.
    let reply = driver.execute(&serde_json::json!({"cmd": "tree", "dy": 1.0}));
    assert_eq!(reply["ok"], false, "unknown field passed: {reply}");
    assert!(reply.get("tree").is_none(), "command ran despite bad field: {reply}");
    assert!(
        reply["error"].as_str().unwrap_or_default().contains("\"dy\""),
        "error names the field: {reply}"
    );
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
/// Classification fails closed: even a name no suffix list would catch (like the
/// probe) is a secret.
#[test]
fn type_env_refuses_secrets_into_plain_fields() {
    let (mut driver, _dir) = session(None);
    wait_screen(&mut driver, "auth-email-screen");
    run(&mut driver, &serde_json::json!({"cmd": "tap", "key": "auth-email"}));
    for var in ["ENTE_TEST_PASSWORD", "ENTE_TEST_PROBE"] {
        let reply = driver.execute(&serde_json::json!({"cmd": "type_env", "var": var}));
        assert_eq!(reply["ok"], false, "secret paste of {var} must be refused: {reply}");
    }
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
    let real = crate::options::parse(args("--agent --clock real")).unwrap();
    assert!(real.clock_real);
    let virtual_clock = crate::options::parse(args("--agent --clock virtual")).unwrap();
    assert!(!virtual_clock.clock_real);
    assert!(!crate::options::parse(args("--agent")).unwrap().clock_real);
    // Duplicate `--clock`: last one wins in both orders.
    let real_then_virtual = crate::options::parse(args("--agent --clock real --clock virtual")).unwrap();
    assert!(!real_then_virtual.clock_real);
    let virtual_then_real = crate::options::parse(args("--agent --clock virtual --clock real")).unwrap();
    assert!(virtual_then_real.clock_real);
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

/// `--clock real` frame steps: wall elapsed clamped, virtual always one 60 Hz
/// step. Removing the clamp (a REPL pause jumps timers by minutes) or swapping
/// the branches (real runs race virtual time again) fails this test.
#[test]
fn frame_dt_clamps_real_elapsed_and_keeps_virtual_fixed() {
    use super::driver::frame_dt;
    use std::time::Duration;
    // Virtual: the elapsed span never matters.
    assert_eq!(frame_dt(false, Duration::ZERO), 1.0 / 60.0);
    assert_eq!(frame_dt(false, Duration::from_secs(600)), 1.0 / 60.0);
    // Real: a 60 Hz slot passes through; a long pause clamps to the cap.
    assert!((frame_dt(true, Duration::from_millis(16)) - 0.016).abs() < 1e-9);
    assert_eq!(frame_dt(true, Duration::from_secs(600)), 0.25);
    assert_eq!(frame_dt(true, Duration::ZERO), 0.0);
}

/// `key_prefix` targets resolve a key family (real tiles are `tile-<id>`):
/// prefix alone and prefix+narrowing label both hit, an absent family fails.
/// Removing the `resolve_target` prefix branch fails the positive finds.
#[test]
fn key_prefix_finds_first_family_member() {
    let (mut driver, _dir) = session(None);
    run(
        &mut driver,
        &serde_json::json!({"cmd": "wait", "for": {"key": "auth-email-screen"}, "timeout_ms": 60000}),
    );
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "find", "key_prefix": "auth-e", "label": "Email"}),
    );
    assert_eq!(reply["matched"], "key_prefix:auth-e", "{reply}");
    let reply = run(
        &mut driver,
        &serde_json::json!({"cmd": "find", "key_prefix": "auth-email"}),
    );
    assert_eq!(reply["matched"], "key_prefix:auth-email", "{reply}");
    let reply = driver.execute(&serde_json::json!({"cmd": "find", "key_prefix": "tile-"}));
    assert_eq!(reply["ok"], false, "{reply}");
    let reply = driver.execute(&serde_json::json!({"cmd": "find", "key_prefix": ""}));
    assert_eq!(reply["ok"], false, "{reply}");
    // An empty prefix must not fall through to the label search.
    let reply = driver.execute(&serde_json::json!({"cmd": "find", "key_prefix": "", "label": "Email"}));
    assert_eq!(reply["ok"], false, "{reply}");
}

/// Every run-loop state × event pair: only EOF, a successful `quit` or a closed
/// stdout reaches `Done`; empty lines and ordinary commands keep reading (a
/// failure sticks), and `Done` stays done with its code.
#[test]
fn run_loop_step_covers_every_state_and_event() {
    use super::{RunLoopEvent, RunLoopState, run_loop_step};
    use RunLoopEvent::{EmptyLine, Eof, Executed};
    use RunLoopState::{Done, Reading};
    // Clean EOF quits 0; a poisoned run quits 1, whether the failure came
    // earlier or with the final command.
    assert_eq!(run_loop_step(&Reading { failed: false }, Eof), Done { code: 0 });
    assert_eq!(run_loop_step(&Reading { failed: true }, Eof), Done { code: 1 });
    // Empty lines never change anything.
    assert_eq!(
        run_loop_step(&Reading { failed: false }, EmptyLine),
        Reading { failed: false }
    );
    assert_eq!(
        run_loop_step(&Reading { failed: true }, EmptyLine),
        Reading { failed: true }
    );
    // Ordinary commands keep reading and remember failures sticky.
    assert_eq!(
        run_loop_step(
            &Reading { failed: false },
            Executed {
                done: false,
                failed: false
            }
        ),
        Reading { failed: false }
    );
    assert_eq!(
        run_loop_step(
            &Reading { failed: false },
            Executed {
                done: false,
                failed: true
            }
        ),
        Reading { failed: true }
    );
    assert_eq!(
        run_loop_step(
            &Reading { failed: true },
            Executed {
                done: false,
                failed: false
            }
        ),
        Reading { failed: true }
    );
    assert_eq!(
        run_loop_step(
            &Reading { failed: true },
            Executed {
                done: false,
                failed: true
            }
        ),
        Reading { failed: true }
    );
    // A finishing command exits with the remembered failure.
    assert_eq!(
        run_loop_step(
            &Reading { failed: false },
            Executed {
                done: true,
                failed: false
            }
        ),
        Done { code: 0 }
    );
    assert_eq!(
        run_loop_step(
            &Reading { failed: false },
            Executed {
                done: true,
                failed: true
            }
        ),
        Done { code: 1 }
    );
    assert_eq!(
        run_loop_step(
            &Reading { failed: true },
            Executed {
                done: true,
                failed: false
            }
        ),
        Done { code: 1 }
    );
    assert_eq!(
        run_loop_step(
            &Reading { failed: true },
            Executed {
                done: true,
                failed: true
            }
        ),
        Done { code: 1 }
    );
    // Done stays done with its code.
    for event in [
        Eof,
        EmptyLine,
        Executed {
            done: false,
            failed: false,
        },
        Executed {
            done: false,
            failed: true,
        },
        Executed {
            done: true,
            failed: false,
        },
        Executed {
            done: true,
            failed: true,
        },
    ] {
        assert_eq!(run_loop_step(&Done { code: 0 }, event), Done { code: 0 });
        assert_eq!(run_loop_step(&Done { code: 1 }, event), Done { code: 1 });
    }
}

/// A short final line without `\n` is EOF content, not an attack; only a full
/// buffer without a newline is a malformed pipe.
#[test]
fn read_bounded_line_accepts_a_short_unterminated_final_line() {
    use super::read_bounded_line;
    let mut normal = std::io::Cursor::new(b"{\"cmd\": \"tree\"}\n".to_vec());
    assert_eq!(
        read_bounded_line(&mut normal).unwrap(),
        Some("{\"cmd\": \"tree\"}\n".into())
    );
    let mut empty = std::io::Cursor::new(Vec::new());
    assert_eq!(read_bounded_line(&mut empty).unwrap(), None);
    let mut unterminated = std::io::Cursor::new(b"{\"cmd\": \"quit\"}".to_vec());
    assert_eq!(
        read_bounded_line(&mut unterminated).unwrap(),
        Some("{\"cmd\": \"quit\"}".into())
    );
    let mut overlong = std::io::Cursor::new(vec![b'x'; 1024 * 1024 + 1]);
    assert!(read_bounded_line(&mut overlong).is_err());
    let mut capped = std::io::Cursor::new(vec![b'x'; 1024 * 1024]);
    assert!(read_bounded_line(&mut capped).unwrap().is_some());
}

/// Two commands arriving together survive one buffered reader: a temporary
/// per-line `BufReader` over-reads and discards the second line, so the run
/// would see EOF after the first command and exit 0.
#[test]
fn read_bounded_line_keeps_the_second_command_in_one_reader() {
    use super::read_bounded_line;
    let mut both = std::io::BufReader::new(std::io::Cursor::new(
        b"{\"cmd\": \"tree\"}\n{\"cmd\": \"state\"}\n".to_vec(),
    ));
    assert_eq!(
        read_bounded_line(&mut both).unwrap(),
        Some("{\"cmd\": \"tree\"}\n".into())
    );
    assert_eq!(
        read_bounded_line(&mut both).unwrap(),
        Some("{\"cmd\": \"state\"}\n".into())
    );
    assert_eq!(read_bounded_line(&mut both).unwrap(), None);
}

/// Only a closed pipe ends quietly: any other stdout failure aborts loudly so
/// finalization still runs and the process exits nonzero.
#[test]
fn write_event_propagates_non_broken_pipe_failures() {
    use super::{RunLoopEvent, write_event};
    let ok = || Ok(());
    let broken = || Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "closed"));
    let full = || Err(std::io::Error::new(std::io::ErrorKind::StorageFull, "no space"));
    assert_eq!(
        write_event(true, true, &ok()).unwrap(),
        RunLoopEvent::Executed {
            done: true,
            failed: false
        }
    );
    assert_eq!(
        write_event(false, false, &ok()).unwrap(),
        RunLoopEvent::Executed {
            done: false,
            failed: true
        }
    );
    assert_eq!(
        write_event(false, true, &broken()).unwrap(),
        RunLoopEvent::Executed {
            done: true,
            failed: false
        }
    );
    assert!(write_event(false, true, &full()).is_err());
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

/// Secrets live in redacting, zeroizing buffers: `Debug` never prints them,
/// `expose` borrows them, and `take`/`clear` empty them without leaving a copy.
#[test]
fn secrets_are_redacting_and_zeroizing() {
    use ente_feature_auth::Secret;
    let mut secret = Secret::new("s3ntinel-driver-redaction-probe".into());
    assert_eq!(format!("{secret:?}"), "[REDACTED]");
    assert!(!format!("{secret:?}").contains("s3ntinel"));
    assert_eq!(secret.expose(), "s3ntinel-driver-redaction-probe");
    // `take` moves the buffer out and leaves an empty one behind.
    let taken = secret.take();
    assert_eq!(taken.as_str(), "s3ntinel-driver-redaction-probe");
    assert!(secret.is_empty());
    assert_eq!(format!("{secret:?}"), "[REDACTED]");
    // `clear` empties in place and never leaks through `Debug`.
    let mut secret = Secret::new("s3ntinel-driver-redaction-probe".into());
    secret.clear();
    assert!(secret.is_empty());
    assert_eq!(format!("{secret:?}"), "[REDACTED]");
}
