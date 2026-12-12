//! `ente-desktop --agent`: the real app on a headless runtime, driven by JSON lines.
//! `--clock virtual` pumps the virtual clock; `--clock real` paces by wall time.
//! Secrets enter only through `type_env`, snapshotted once at startup.

use std::collections::HashMap;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ente_feature_auth::Secret;
use ente_feature_gallery::calendar_clock::MidnightState;
use ente_sync::{Config, Engine};
use rune::{App, Env, KeyEvent, Runtime};

use super::protocol::{
    self as wire, check_command_fields, engine_config, expect_state_matches, is_secret_var, parse_key, parse_mods,
    seed_signed_in, snapshot_secrets, valid_secret_name, validate_expect,
};
use super::seed::{SeedEffect, SeedEvent, SeedState, seed_step};
use crate::options::Options;
use crate::{State, boot, configure_app, spec, startup};

/// Frame step for `wait` budgets: 60 Hz virtual time.
pub(super) const VIRTUAL_DT: f64 = 1.0 / 60.0;
/// Largest real-clock frame step: a long REPL pause must not jump timers by it all.
const MAX_REAL_DT: f64 = 0.25;

/// One pump's `dt`: fixed on the virtual clock, clamped wall elapsed on the real one.
pub(crate) fn frame_dt(real_clock: bool, elapsed: Duration) -> f64 {
    if real_clock {
        elapsed.as_secs_f64().min(MAX_REAL_DT)
    } else {
        VIRTUAL_DT
    }
}
/// Default `wait` budget when the command names none.
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Drag steps rejected before pointer-down: the driver cannot reply mid-drag.
const MAX_DRAG_STEPS: u64 = 120;

/// Frames without a runtime frame request before `wait idle` can succeed. Kept
/// small: periodic UI work (a blinking caret) means a long window never fills.
/// Settlement across async arrivals comes from the tree-hash check in
/// `wait_satisfied`, not from stretching this window.
pub(super) const IDLE_QUIET_FRAMES: u64 = 5;

/// A live agent session.
pub struct Driver {
    pub(super) rt: Runtime<State>,
    engine: Option<Engine>,
    /// Loopback server while `--mock` runs; its thread joins on drop.
    _mock: Option<crate::mock_accounts_tests::MockAccounts>,
    /// `ENTE_TEST_*` snapshot in redacting, zeroizing buffers; never logged, never echoed.
    secrets: HashMap<String, Secret>,
    size: (f32, f32),
    scale: f32,
    /// Driver frames pumped; every reply carries it.
    frame: u64,
    pub(super) quiet_streak: u64,
    /// Tree hash at the idle threshold; `idle` also requires it unchanged since.
    idle_tree: Option<u64>,
    seed: SeedState,
    pub(crate) run_dir: PathBuf,
    snap_count: u64,
    gpu: Option<GpuCache>,
    /// `--clock real`: wall-time pacing instead of the virtual clock.
    pub(super) real_clock: bool,
    /// Previous pump's wall instant (the real-clock `dt` source).
    last_pump: std::time::Instant,
}

/// Engine-config neighbours (gallery source, secrets, viewport) bundled for `start_with`.
struct SessionParams {
    gallery_items: Option<usize>,
    secrets: HashMap<String, Secret>,
    size: (f32, f32),
    scale: f32,
    dark: bool,
    real_clock: bool,
}

/// Lazily created GPU state for `snap`.
struct GpuCache {
    gpu: rune::render::Gpu,
    renderer: rune::render::Renderer,
    target: Option<(u32, u32, rune::render::Offscreen)>,
}

impl Driver {
    /// Start the session: mock server, engine, headless runtime, gallery link.
    pub fn start(options: &Options, run_dir: &Path) -> Result<Self, String> {
        let size = options.agent_size.unwrap_or(ente_ui::tokens::space::WINDOW);
        let scale = options.agent_scale.unwrap_or(1.0);
        let dark = options.agent_dark.unwrap_or(true);
        let secrets = snapshot_secrets();

        let mock = if options.mock {
            let password = secrets
                .get("ENTE_TEST_PASSWORD")
                .ok_or("--mock needs ENTE_TEST_PASSWORD in the environment")?;
            crate::mock_accounts_tests::once_mock_keyring();
            // `expose` borrows only for this call; the stored `Secret` keeps owning it.
            // `--mock-search` serves the same captioned library as `--mock-trash`.
            let server = if options.mock_trash || options.mock_search {
                crate::mock_accounts_tests::MockAccounts::start_with_trash_library(password.expose())
            } else if options.mock_album {
                crate::mock_accounts_tests::MockAccounts::start_with_upload_album(password.expose())
            } else if options.mock_items.is_some() {
                crate::mock_accounts_tests::MockAccounts::start_with_empty_library(password.expose())
            } else {
                crate::mock_accounts_tests::MockAccounts::start(password.expose())
            };
            Some(server.map_err(|e| format!("mock accounts server: {e}"))?)
        } else {
            None
        };
        let endpoint = mock.as_ref().map_or_else(
            || "https://api.ente.io".to_string(),
            crate::mock_accounts_tests::MockAccounts::endpoint,
        );

        let scratch = run_dir.join("profile");
        let config = engine_config(options, &endpoint, &scratch)?;
        Self::start_with(
            config,
            mock,
            SessionParams {
                gallery_items: options.mock_items,
                secrets,
                size,
                scale,
                dark,
                real_clock: options.clock_real,
            },
            run_dir,
        )
    }

    /// The loopback mock's address (tests only; lets a test poison requests).
    #[cfg(test)]
    pub(crate) fn mock_endpoint(&self) -> Option<std::net::SocketAddr> {
        self._mock.as_ref().map(|mock| mock.address)
    }

    /// Start on an explicit engine config (tests inject the mock).
    #[cfg(test)]
    pub fn start_for_test(
        config: Config,
        mock: Option<crate::mock_accounts_tests::MockAccounts>,
        gallery_items: Option<usize>,
        secrets: HashMap<String, Secret>,
        run_dir: &Path,
    ) -> Result<Self, String> {
        Self::start_with(
            config,
            mock,
            SessionParams {
                gallery_items,
                secrets,
                size: ente_ui::tokens::space::WINDOW,
                scale: 1.0,
                dark: true,
                real_clock: false,
            },
            run_dir,
        )
    }

    fn start_with(
        config: Config,
        mock: Option<crate::mock_accounts_tests::MockAccounts>,
        params: SessionParams,
        run_dir: &Path,
    ) -> Result<Self, String> {
        let SessionParams {
            gallery_items,
            secrets,
            size,
            scale,
            dark,
            real_clock,
        } = params;
        let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        // No window: the engine starts on the driver thread before the first frame.
        let engine = Engine::start(config, waker).map_err(|e| format!("engine start: {e:#}"))?;

        ente_ui::fonts::register();
        let (gallery, midnight) = match gallery_items {
            Some(n) => (ente_feature_gallery::Gallery::fixture(n), MidnightState::Fixed),
            None => (
                ente_feature_gallery::Gallery::library(startup::local_calendar()),
                MidnightState::Unarmed,
            ),
        };
        let now: Arc<dyn Fn() -> jiff::Timestamp + Send + Sync> = Arc::new(startup::wall_now);
        let report = crate::report::Report::Off;
        let app: App<State> = configure_app(
            App::new(spec()).init(move || State::new(gallery, report, midnight, now, boot::EngineConfig::Fixture)),
            Duration::from_secs(120),
        );
        let mut rt = app.headless_runtime(
            size,
            Env {
                system_dark: dark,
                scale,
            },
        );
        rt.update(|s, _| {
            s.gallery.link_engine(engine.handle());
            s.albums.link_engine(engine.handle(), engine.handle().query_owner());
            crate::trash_link::link_engines(s, &engine.handle());
            crate::search_link::link_engine(s, &engine.handle());
        });
        let mut driver = Self {
            rt,
            engine: Some(engine),
            _mock: mock,
            secrets,
            size,
            scale,
            frame: 0,
            quiet_streak: 0,
            idle_tree: None,
            seed: match gallery_items {
                Some(items) => SeedState::AwaitingSignIn { items },
                None => SeedState::NoSeed,
            },
            run_dir: run_dir.to_path_buf(),
            snap_count: 0,
            gpu: None,
            real_clock,
            last_pump: std::time::Instant::now(),
        };
        // Settle the first frames before commands arrive.
        for _ in 0..3 {
            driver.pump();
        }
        Ok(driver)
    }

    /// Execute one command; the envelope always carries `ok` and `frame`.
    pub fn execute(&mut self, command: &serde_json::Value) -> serde_json::Value {
        // A malformed `expect` is rejected before anything runs (no unchecked success).
        if let Some(expect) = command.get("expect")
            && let Err(error) = validate_expect(expect)
        {
            return serde_json::json!({"ok": false, "frame": self.frame, "error": error});
        }
        let result = self.dispatch(command);
        let mut reply = match result {
            Ok(mut value) => {
                value["ok"] = true.into();
                value
            }
            Err(error) => serde_json::json!({"ok": false, "error": error}),
        };
        // A failing `expect` turns the reply into a failure with its diagnostic dump.
        if reply["ok"].as_bool().unwrap_or(false)
            && let Some(expect) = command.get("expect")
        {
            match self.check_expect(expect) {
                Ok(()) => {}
                Err(diagnostic) => {
                    reply["ok"] = false.into();
                    reply["expected"] = diagnostic.0;
                    reply["actual"] = diagnostic.1;
                    reply["snap"] = diagnostic.2;
                }
            }
        }
        reply["frame"] = self.frame.into();
        reply
    }

    /// Final dump plus engine shutdown; the first failure fails the run.
    pub fn finish(&mut self) -> Result<(), String> {
        let dump = serde_json::json!({"frame": self.frame, "state": wire::state_summary(&self.rt), "tree": wire::tree(&self.rt), "focus": wire::focus_key(&self.rt)});
        let dump_path = self.run_dir.join("final.json");
        let mut failure = wire::write_private(&dump_path, format!("{dump}\n").as_bytes()).err();
        if let Some(mut mock) = self._mock.take()
            && let Err(e) = mock.finish()
        {
            eprintln!("agent: mock server: {e}");
            failure = failure.or(Some(format!("mock teardown: {e}")));
        }
        if let Some(engine) = self.engine.take()
            && let Err(e) = engine.shutdown()
        {
            failure = failure.or(Some(format!("engine shutdown: {e:#}")));
        }
        failure.map_or(Ok(()), Err)
    }

    fn dispatch(&mut self, command: &serde_json::Value) -> Result<serde_json::Value, String> {
        let cmd = command.get("cmd").and_then(|c| c.as_str()).ok_or("missing \"cmd\"")?;
        // Unknown fields fail before anything runs: a typo must not silently do less.
        check_command_fields(command)?;
        match cmd {
            "tree" => Ok(serde_json::json!({"tree": wire::tree(&self.rt), "focus": wire::focus_key(&self.rt)})),
            "a11y" => Ok(serde_json::json!({"a11y": wire::a11y_json(&self.rt)})),
            "find" => {
                let (x, y, matched, _) = self.resolve_target(command)?;
                Ok(serde_json::json!({"x": x, "y": y, "matched": matched}))
            }
            "tap" => self.cmd_tap(command),
            "move" => {
                let (x, y, matched, _) = self.resolve_target(command)?;
                self.rt.pointer_move(x, y);
                self.pump();
                Ok(serde_json::json!({"x": x, "y": y, "matched": matched}))
            }
            "drag" => self.cmd_drag(command),
            "wheel" => self.cmd_wheel(command),
            "key" => self.cmd_key(command),
            "type" => {
                let text = command
                    .get("text")
                    .and_then(|t| t.as_str())
                    .ok_or("type needs \"text\"")?;
                self.rt.paste(text.to_string());
                self.pump();
                self.pump();
                Ok(serde_json::Value::Object(Default::default()))
            }
            "type_env" => self.cmd_type_env(command),
            "resize" => self.cmd_resize(command),
            "wait" => self.cmd_wait(command),
            "drop_files" => super::upload::cmd_drop_files(self, command),
            "snap" => self.cmd_snap(command),
            "state" => Ok(serde_json::json!({"state": wire::state_summary(&self.rt)})),
            "quit" => Ok(serde_json::Value::Object(Default::default())),
            _ => Err(format!("unknown cmd \"{cmd}\"")),
        }
    }

    /// Test-only state access for scenarios the protocol cannot stage (#148 test).
    #[cfg(test)]
    pub(crate) fn update_for_test(&mut self, f: impl FnOnce(&mut State)) {
        self.rt.update(|s, _| f(s));
    }

    /// Pump one frame and account it; the single place frames advance.
    pub(super) fn pump(&mut self) {
        let dt = frame_dt(self.real_clock, self.last_pump.elapsed());
        self.last_pump = std::time::Instant::now();
        if self.rt.frame(dt) {
            self.quiet_streak = 0;
            self.idle_tree = None;
        } else {
            self.quiet_streak += 1;
            if self.quiet_streak == IDLE_QUIET_FRAMES {
                self.idle_tree = Some(wire::tree_hash(&self.rt));
            }
        }
        self.frame += 1;
        self.reseed_after_sign_in();
    }

    /// Restore the `--mock-items` fixture on the first `SignedIn` frame.
    fn reseed_after_sign_in(&mut self) {
        let signed_in = seed_signed_in(self.rt.state.auth.auth());
        let (next, effects) = seed_step(&self.seed, SeedEvent::AuthChanged { signed_in });
        self.seed = next;
        for effect in effects {
            let SeedEffect::Reseed { items } = effect;
            self.rt.update(|s, _| {
                let mut gallery = ente_feature_gallery::Gallery::fixture(items);
                if let Some(waker) = s.waker.clone() {
                    gallery.start(&waker);
                }
                if let Some(handle) = s.gallery.engine().cloned() {
                    gallery.link_engine(handle);
                }
                s.gallery = gallery;
            });
        }
    }

    /// Resolve a target to its centre, a match description and its tree path.
    /// Centres follow `Runtime::find` (`runtime/elements.rs:556-559` @45e2375),
    /// ignore clipping and are valid for one frame only, so acts must re-check (`verify_hit`).
    fn resolve_target(&self, spec: &serde_json::Value) -> Result<(f32, f32, String, Option<String>), String> {
        if let (Some(x), Some(y)) = (
            spec.get("x").and_then(serde_json::Value::as_f64),
            spec.get("y").and_then(serde_json::Value::as_f64),
        ) {
            return Ok((x as f32, y as f32, format!("{x},{y}"), None));
        }
        if let Some(key) = spec.get("key").and_then(serde_json::Value::as_str) {
            let (x, y) = self.rt.find(key).ok_or(format!("no element with key \"{key}\""))?;
            let path = self
                .rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .map(|e| e.path);
            return Ok((x, y, format!("key:{key}"), path));
        }
        let live: Vec<_> = self.rt.elements().into_iter().filter(|e| !e.exiting).collect();
        // `key_prefix` names a family whose exact keys are runtime data (real
        // tiles are `tile-<file id>`); see `wire::prefix_target`.
        if let Some(prefix) = spec.get("key_prefix").and_then(serde_json::Value::as_str) {
            if prefix.is_empty() {
                return Err("key_prefix must not be empty".into());
            }
            let label = spec.get("label").and_then(serde_json::Value::as_str);
            let text = spec.get("text").and_then(serde_json::Value::as_str);
            return wire::prefix_target(&live, prefix, label, text)
                .ok_or_else(|| format!("no element with key prefix \"{prefix}\""));
        }
        // Text and label matches share the substring search; only the field differs.
        // `text` skips OTP boxes: their digits render as ordinary text rows, and a
        // `find`/`wait`/`tap {"text": "4"}` must not reveal them one at a time.
        // Lookup by box key still works, as does ordinary visible text.
        let find_in =
            |get: fn(&rune::ElementInfo) -> Option<&String>, field: &str, needle: &str, skip_code_boxes: bool| {
                live.iter()
                    .filter(|e| !skip_code_boxes || !wire::is_code_box_row(&e.key, &e.path))
                    .find(|e| get(e).is_some_and(|t| t.contains(needle)))
                    .map(|hit| {
                        let r = hit.rect;
                        (
                            r[0] + r[2] * 0.5,
                            r[1] + r[3] * 0.5,
                            format!("{field}:{needle}"),
                            Some(hit.path.clone()),
                        )
                    })
                    .ok_or(format!("no element with {field} containing \"{needle}\""))
            };
        if let Some(needle) = spec.get("text").and_then(serde_json::Value::as_str) {
            return find_in(|e| e.text.as_ref(), "text", needle, true);
        }
        if let Some(needle) = spec.get("label").and_then(serde_json::Value::as_str) {
            return find_in(|e| e.label.as_ref(), "label", needle, false);
        }
        Err("a target needs \"x\"+\"y\", \"key\", \"key_prefix\", \"text\" or \"label\"".into())
    }

    /// Fail when the resolved point would not hit its target (covering modal,
    /// clipped or stale centre, or an unrelated topmost element for named aim).
    fn verify_hit(&self, matched: &str, path: Option<&str>, x: f32, y: f32) -> Result<(), String> {
        let top = self
            .rt
            .elements_at(x, y)
            .first()
            .map(rune::Picked::path)
            .map(str::to_string);
        let landed = match (path, top.as_deref()) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(target), Some(top)) => wire::hit_lands(target, top),
        };
        if landed {
            return Ok(());
        }
        Err(format!(
            "target {matched} is not hittable at ({x}, {y}): it is covered, clipped or stale; re-find it and tap again"
        ))
    }

    fn cmd_tap(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let (x, y, matched, path) = self.resolve_target(spec)?;
        self.verify_hit(&matched, path.as_deref(), x, y)?;
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        super::pump::pump_settled(self)?;
        Ok(serde_json::json!({"x": x, "y": y, "matched": matched}))
    }

    fn cmd_drag(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let from = spec.get("from").ok_or("drag needs \"from\"")?;
        let (x, y, matched, path) = self.resolve_target(from)?;
        self.verify_hit(&matched, path.as_deref(), x, y)?;
        let dx = spec.get("dx").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
        let dy = spec
            .get("dy")
            .and_then(serde_json::Value::as_f64)
            .ok_or("drag needs \"dy\"")? as f32;
        if !x.is_finite() || !y.is_finite() || !dx.is_finite() || !dy.is_finite() {
            return Err("drag needs finite x, y, dx and dy".into());
        }
        let end_x = x + dx;
        let end_y = y + dy;
        if !end_x.is_finite() || !end_y.is_finite() {
            return Err("drag endpoint is not finite".into());
        }
        let steps = spec
            .get("steps")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(10)
            .max(1);
        if steps > MAX_DRAG_STEPS {
            return Err(format!(
                "drag steps over {MAX_DRAG_STEPS} would block replies; split the gesture"
            ));
        }
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        for i in 1..=steps {
            let (px, py) = wire::drag_step_pos(x, y, dx, dy, i, steps);
            self.rt.pointer_move(px, py);
            self.pump();
        }
        self.rt.pointer_up(end_x, end_y);
        self.pump();
        Ok(serde_json::json!({"matched": matched, "steps": steps}))
    }

    fn cmd_wheel(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let dy = spec
            .get("dy")
            .and_then(serde_json::Value::as_f64)
            .ok_or("wheel needs \"dy\"")? as f32;
        // A wheel defaults to the viewport centre; explicit coordinates aim it.
        let x = spec
            .get("x")
            .and_then(serde_json::Value::as_f64)
            .map_or(self.size.0 * 0.5, |x| x as f32);
        let y = spec
            .get("y")
            .and_then(serde_json::Value::as_f64)
            .map_or(self.size.1 * 0.5, |y| y as f32);
        let dx = spec.get("dx").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
        if !x.is_finite() || !y.is_finite() || !dx.is_finite() || !dy.is_finite() {
            return Err("wheel needs finite x, y, dx and dy".into());
        }
        self.rt.wheel_xy(x, y, dx, dy);
        self.pump();
        self.pump();
        Ok(serde_json::Value::Object(Default::default()))
    }

    /// A named key plus held modifiers (`rune-edit/src/keys.rs:116-189` @45e2375).
    fn cmd_key(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let name = spec
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or("key needs \"name\"")?;
        let mods = parse_mods(spec.get("mods"))?;
        let key = parse_key(name)?;
        self.rt.key(KeyEvent { key, mods });
        super::pump::pump_settled(self)?;
        Ok(serde_json::Value::Object(Default::default()))
    }

    /// Type a secret from the startup snapshot; only `^ENTE_TEST_[A-Z_]+$` resolves.
    fn cmd_type_env(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let var = spec
            .get("var")
            .and_then(serde_json::Value::as_str)
            .ok_or("type_env needs \"var\"")?;
        if !valid_secret_name(var) {
            return Err(format!("type_env refuses \"{var}\": names match ^ENTE_TEST_[A-Z_]+$"));
        }
        if !self.secret_destination_ok(var) {
            return Err(format!(
                "type_env refuses {var} here: focus a password field or code box first"
            ));
        }
        let value = self.secrets.get(var).ok_or(format!("type_env: \"{var}\" is not set"))?;
        // `expose` borrows only for this paste; the stored `Secret` keeps owning
        // (and zeroizing) the value. Rune gets an owned copy, never a Debug event.
        self.rt.paste(value.expose().to_owned());
        self.pump();
        self.pump();
        Ok(serde_json::Value::Object(Default::default()))
    }

    /// Whether a `type_env` value may be pasted here: secrets (`is_secret_var`)
    /// only reach secure fields and OTP boxes, never a plain field whose tree,
    /// a11y dump or snapshots would show them. Non-secret names paste anywhere.
    fn secret_destination_ok(&self, var: &str) -> bool {
        if !is_secret_var(var) {
            return true;
        }
        if self.rt.has_secure_focus() {
            return true;
        }
        wire::focus_key(&self.rt).as_deref().is_some_and(wire::is_otp_box_key)
    }

    fn cmd_resize(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let w = spec
            .get("w")
            .and_then(serde_json::Value::as_f64)
            .ok_or("resize needs \"w\"")? as f32;
        let h = spec
            .get("h")
            .and_then(serde_json::Value::as_f64)
            .ok_or("resize needs \"h\"")? as f32;
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return Err("resize needs a positive w and h".into());
        }
        // Headless resizes land on the virtual clock after a few pumped frames.
        self.rt.update(|_, tx| tx.resize_window_instant((w, h)));
        for _ in 0..3 {
            self.pump();
        }
        self.size = (w, h);
        Ok(serde_json::json!({"w": w, "h": h}))
    }

    /// Pump until the condition holds on a presented frame: a target appears, or
    /// `idle` (quiet, stable tree, settled section). The loop ends only when the
    /// frame budget *and* wall deadline both expire, so a slow engine cannot
    /// false-timeout. No `sleep` command exists; pacing is internal.
    fn cmd_wait(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let timeout_ms = spec
            .get("timeout_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(DEFAULT_TIMEOUT_MS);
        let idle = spec.get("for").and_then(serde_json::Value::as_str) == Some("idle");
        let target = (!idle).then(|| spec.get("for").cloned()).flatten();
        if !idle && target.is_none() {
            return Err("wait needs \"for\" (a target or \"idle\")".into());
        }
        // Both budgets: frames advance virtual time (timers, layouts), while the wall
        // deadline paces the engine's own threads, which no frame count can bound.
        let budget = ((timeout_ms as f64 / 1000.0) * 60.0).ceil() as u64;
        let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
        let started = std::time::Instant::now();
        let mut pumped = 0u64;
        loop {
            self.pump();
            pumped += 1;
            if self.wait_satisfied(idle, target.as_ref()) {
                return Ok(serde_json::Value::Object(Default::default()));
            }
            if pumped >= budget && std::time::Instant::now() >= deadline {
                break;
            }
            if self.real_clock {
                // Pace to the 60 Hz wall grid so timers mean wall time, as in
                // the windowed app; an overrun frame skips the sleep.
                let target = started + Duration::from_secs_f64(pumped as f64 * VIRTUAL_DT);
                let now = std::time::Instant::now();
                if target > now {
                    std::thread::sleep(target - now);
                }
            } else {
                // Yield so engine threads progress; past the budget, pace at 10 ms
                // instead of spinning (only async answers can change the condition).
                if pumped.is_multiple_of(16) {
                    std::thread::yield_now();
                }
                if pumped >= budget {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        Err(format!(
            "wait timed out: {}",
            self.wait_diagnostic(idle, target.as_ref())
        ))
    }

    fn wait_satisfied(&mut self, idle: bool, target: Option<&serde_json::Value>) -> bool {
        if idle {
            // Frame quiet AND unchanged presented tree; a mismatch re-snapshots
            // (one late arrival delays idleness, a changing tree never settles).
            // Settled section too: neither signal sees in-flight fetches (#148).
            if self.quiet_streak < IDLE_QUIET_FRAMES {
                return false;
            }
            let now = wire::tree_hash(&self.rt);
            match self.idle_tree {
                Some(h) if h == now => crate::wiring::section_settled(&self.rt.state),
                Some(_) | None => {
                    self.idle_tree = Some(now);
                    false
                }
            }
        } else {
            target.is_some_and(|t| self.resolve_target(t).is_ok())
        }
    }

    /// Timeout diagnostic: wanted, state, tree, mock request count. No secrets.
    fn wait_diagnostic(&self, idle: bool, target: Option<&serde_json::Value>) -> String {
        let wanted = target.map_or_else(|| "idle".to_string(), serde_json::Value::to_string);
        let state = serde_json::to_string(&wire::state_summary(&self.rt)).unwrap_or_default();
        let tree = serde_json::to_string(&wire::tree(&self.rt)).unwrap_or_default();
        let mock = self
            ._mock
            .as_ref()
            .and_then(|mock| mock.requests.lock().ok().map(|seen| seen.len()))
            .map_or(String::new(), |n| format!(" mock_requests={n}"));
        format!("wanted {wanted} (idle={idle});{mock} state {state}; tree {tree}")
    }

    /// Render the current frame offscreen, the same path `--snap` takes
    /// (`render/offscreen.rs:142-170` @45e2375).
    fn cmd_snap(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let path = spec.get("path").and_then(|p| p.as_str()).map_or_else(
            || self.run_dir.join(format!("snap-{}.png", self.snap_count)),
            PathBuf::from,
        );
        let (w, h) = self.render(&path)?;
        self.snap_count += 1;
        Ok(serde_json::json!({"path": path.to_string_lossy(), "width": w, "height": h}))
    }

    fn render(&mut self, path: &Path) -> Result<(u32, u32), String> {
        let w = (self.size.0 * self.scale).round() as u32;
        let h = (self.size.1 * self.scale).round() as u32;
        if w == 0 || h == 0 {
            return Err("nothing to snap at a zero viewport".into());
        }
        // Gpu::headless panics without an adapter; report instead of crashing.
        let gpu = match &mut self.gpu {
            Some(cache) => cache,
            slot => {
                let built =
                    std::panic::catch_unwind(rune::render::Gpu::headless).map_err(|_| "no GPU for snap".to_string())?;
                let renderer = rune::render::Renderer::try_new(&built.device, rune::render::OFFSCREEN_FORMAT)
                    .map_err(|e| format!("snap renderer: {e}"))?;
                slot.insert(GpuCache {
                    gpu: built,
                    renderer,
                    target: None,
                })
            }
        };
        let rebuild = gpu.target.as_ref().is_none_or(|(tw, th, _)| *tw != w || *th != h);
        if rebuild {
            // `Offscreen::new` can panic/abort past GPU limits: reject as an error.
            let max = gpu.gpu.device.limits().max_texture_dimension_2d;
            if w > max || h > max {
                return Err(format!("snap viewport {w}x{h} exceeds the GPU limit {max}"));
            }
            gpu.target = Some((w, h, rune::render::Offscreen::new(&gpu.gpu.device, w, h)));
        }
        let (_, _, target) = gpu.target.as_ref().ok_or("snap target missing")?;
        gpu.renderer
            .render_runtime_to_offscreen(&gpu.gpu.device, &gpu.gpu.queue, target, &mut self.rt);
        let pixels = target.read(&gpu.gpu.device);
        // Snaps render pixels as-is and can show secrets: hold the file private.
        rune::render::write_png(path, w, h, &pixels).map_err(|e| format!("snap write {}: {e}", path.display()))?;
        wire::restrict_file(path)?;
        Ok((w, h))
    }

    /// Evaluate an `expect`; a mismatch adds expected vs actual plus a failure
    /// snap (null without a GPU or while secrets are on screen as pixels).
    fn check_expect(
        &mut self,
        expect: &serde_json::Value,
    ) -> Result<(), (serde_json::Value, serde_json::Value, serde_json::Value)> {
        let fail = |expected: &serde_json::Value, actual: &serde_json::Value, driver: &mut Self| {
            let snap = if wire::code_box_presented(&driver.rt) || wire::password_revealed(&driver.rt) {
                serde_json::Value::Null
            } else {
                let snap_path = driver.run_dir.join(format!("expect-fail-{}.png", driver.snap_count));
                match driver.render(&snap_path) {
                    Ok(_) => {
                        driver.snap_count += 1;
                        snap_path.to_string_lossy().into_owned().into()
                    }
                    Err(_) => serde_json::Value::Null,
                }
            };
            (expected.clone(), actual.clone(), snap)
        };
        if let Some(state) = expect.get("state") {
            let actual = wire::state_summary(&self.rt);
            if !expect_state_matches(state, &actual) {
                return Err(fail(state, &actual, self));
            }
        }
        // `tree_contains` and `a11y_contains` share the substring check; only the dump differs.
        for key in ["tree_contains", "a11y_contains"] {
            if let Some(needle) = expect.get(key).and_then(serde_json::Value::as_str) {
                let dump = if key == "tree_contains" {
                    serde_json::to_string(&wire::tree(&self.rt)).unwrap_or_default()
                } else {
                    wire::a11y_json(&self.rt).to_string()
                };
                if !dump.contains(needle) {
                    let actual = serde_json::Value::String(dump);
                    return Err(fail(&expect[key], &actual, self));
                }
            }
        }
        if let Some(focus) = expect.get("focus") {
            let actual: serde_json::Value = wire::focus_key(&self.rt).map_or(serde_json::Value::Null, Into::into);
            let matches = if focus.is_null() {
                actual.is_null()
            } else {
                focus.as_str().is_some_and(|wanted| actual.as_str() == Some(wanted))
            };
            if !matches {
                return Err(fail(&expect["focus"], &actual, self));
            }
        }
        Ok(())
    }
}
