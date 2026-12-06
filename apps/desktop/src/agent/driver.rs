//! `ente-desktop --agent`: the real app on a headless runtime, driven by JSON lines.
//!
//! The engine starts on the driver thread, links into the gallery, and `Runtime::frame`
//! drains its events through `app_poll`. PR1 pumps the virtual clock (PR2: real clock).
//! Secrets enter only through `type_env`, from variables snapshotted once at startup.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ente_feature_gallery::calendar_clock::MidnightState;
use ente_sync::{Config, Engine};
use rune::{App, Env, Key, KeyEvent, Mods, Runtime};

use crate::options::Options;
use crate::{State, boot, configure_app, spec, startup};

/// Frame step for `wait` budgets: 60 Hz virtual time.
const VIRTUAL_DT: f64 = 1.0 / 60.0;
/// Default `wait` budget when the command names none.
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Frames that must pass without the runtime asking for more before `wait idle`
/// returns. Deliberately long: async arrivals (font loads, engine answers) can split
/// into batches with a few quiet frames between them, and a short window mistakes the
/// gap for settled. Sixty frames is still milliseconds of virtual time.
const IDLE_QUIET_FRAMES: u64 = 60;

/// A live agent session.
pub struct Driver {
    rt: Runtime<State>,
    engine: Option<Engine>,
    /// Loopback server while `--mock` runs; its thread joins on drop.
    _mock: Option<crate::mock_accounts_tests::MockAccounts>,
    /// `ENTE_TEST_*` snapshot; never logged, never echoed.
    secrets: HashMap<String, String>,
    size: (f32, f32),
    scale: f32,
    /// Driver frames pumped; every reply carries it.
    frame: u64,
    quiet_streak: u64,
    /// `--mock-items` to reseed on sign-in: the startup resume clears the fixture,
    /// so the driver restores it on the first `SignedIn` frame (then the feed is
    /// `Live`, on which sync events are no-ops and the grid stays put).
    seed_items: Option<usize>,
    seeded: bool,
    run_dir: PathBuf,
    snap_count: u64,
    gpu: Option<GpuCache>,
}

/// What to build around the engine config: the gallery source, the secret snapshot
/// and the headless viewport (bundled so `start_with` stays under the argument cap).
struct SessionParams {
    gallery_items: Option<usize>,
    secrets: HashMap<String, String>,
    size: (f32, f32),
    scale: f32,
    dark: bool,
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
            let server = if options.mock_items.is_some() {
                crate::mock_accounts_tests::MockAccounts::start_with_empty_library(password)
            } else {
                crate::mock_accounts_tests::MockAccounts::start(password)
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
            },
            run_dir,
        )
    }

    /// Start on an explicit engine config (tests inject the mock).
    #[cfg(test)]
    pub fn start_for_test(
        config: Config,
        mock: Option<crate::mock_accounts_tests::MockAccounts>,
        gallery_items: Option<usize>,
        secrets: HashMap<String, String>,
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
            seed_items: gallery_items,
            seeded: false,
            run_dir: run_dir.to_path_buf(),
            snap_count: 0,
            gpu: None,
        };
        // Settle the first frames before commands arrive.
        for _ in 0..3 {
            driver.pump();
        }
        Ok(driver)
    }

    /// Execute one command; the envelope always carries `ok` and `frame`.
    pub fn execute(&mut self, command: &serde_json::Value) -> serde_json::Value {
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

    /// Write the final dump and shut the engine down.
    pub fn finish(&mut self) {
        let dump = serde_json::json!({"frame": self.frame, "state": self.state_summary(), "focus": self.focus_key()});
        let _ = std::fs::write(self.run_dir.join("final.json"), format!("{dump}\n"));
        if let Some(mut mock) = self._mock.take()
            && let Err(e) = mock.finish()
        {
            eprintln!("agent: mock server: {e}");
        }
        if let Some(engine) = self.engine.take() {
            let _ = engine.shutdown();
        }
    }

    fn dispatch(&mut self, command: &serde_json::Value) -> Result<serde_json::Value, String> {
        let cmd = command.get("cmd").and_then(|c| c.as_str()).ok_or("missing \"cmd\"")?;
        match cmd {
            "tree" => Ok(serde_json::json!({"tree": self.tree(), "focus": self.focus_key()})),
            "a11y" => Ok(serde_json::json!({"a11y": self.rt.accessibility_json()})),
            "find" => {
                let (x, y, matched) = self.resolve_target(command)?;
                Ok(serde_json::json!({"x": x, "y": y, "matched": matched}))
            }
            "tap" => self.cmd_tap(command),
            "move" => {
                let (x, y, matched) = self.resolve_target(command)?;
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
            "snap" => self.cmd_snap(command),
            "state" => Ok(serde_json::json!({"state": self.state_summary()})),
            "quit" => Ok(serde_json::Value::Object(Default::default())),
            _ => Err(format!("unknown cmd \"{cmd}\"")),
        }
    }

    /// Pump one frame and account it; the single place frames advance.
    fn pump(&mut self) {
        if self.rt.frame(VIRTUAL_DT) {
            self.quiet_streak = 0;
        } else {
            self.quiet_streak += 1;
        }
        self.frame += 1;
        self.reseed_after_sign_in();
    }

    /// Restore the `--mock-items` fixture on the first `SignedIn` frame.
    fn reseed_after_sign_in(&mut self) {
        let Some(n) = self.seed_items else {
            return;
        };
        if self.seeded || !matches!(self.rt.state.auth.auth(), ente_feature_auth::AuthState::SignedIn(_)) {
            return;
        }
        self.seeded = true;
        self.rt.update(|s, _| {
            let mut gallery = ente_feature_gallery::Gallery::fixture(n);
            if let Some(waker) = s.waker.clone() {
                gallery.start(&waker);
            }
            if let Some(handle) = s.gallery.engine().cloned() {
                gallery.link_engine(handle);
            }
            s.gallery = gallery;
        });
    }

    /// One redacted row per element (secure fields carry no text, as in `--tree`).
    fn tree(&self) -> Vec<serde_json::Value> {
        self.rt
            .elements()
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

    fn focus_key(&self) -> Option<String> {
        self.rt.presented_focus_key().map(str::to_string)
    }

    /// Resolve a target: coordinates, an exact key, or a text/label substring.
    /// Centres follow `Runtime::find` (`runtime/elements.rs:556-559` @45e2375).
    fn resolve_target(&self, spec: &serde_json::Value) -> Result<(f32, f32, String), String> {
        if let (Some(x), Some(y)) = (
            spec.get("x").and_then(serde_json::Value::as_f64),
            spec.get("y").and_then(serde_json::Value::as_f64),
        ) {
            return Ok((x as f32, y as f32, format!("{x},{y}")));
        }
        if let Some(key) = spec.get("key").and_then(serde_json::Value::as_str) {
            return self
                .rt
                .find(key)
                .map(|(x, y)| (x, y, format!("key:{key}")))
                .ok_or(format!("no element with key \"{key}\""));
        }
        let live: Vec<_> = self.rt.elements().into_iter().filter(|e| !e.exiting).collect();
        // Text and label matches share the substring search; only the field differs.
        let find_in = |get: fn(&rune::ElementInfo) -> Option<&String>, field: &str, needle: &str| {
            live.iter()
                .find(|e| get(e).is_some_and(|t| t.contains(needle)))
                .map(|hit| {
                    let r = hit.rect;
                    (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5, format!("{field}:{needle}"))
                })
                .ok_or(format!("no element with {field} containing \"{needle}\""))
        };
        if let Some(needle) = spec.get("text").and_then(serde_json::Value::as_str) {
            return find_in(|e| e.text.as_ref(), "text", needle);
        }
        if let Some(needle) = spec.get("label").and_then(serde_json::Value::as_str) {
            return find_in(|e| e.label.as_ref(), "label", needle);
        }
        Err("a target needs \"x\"+\"y\", \"key\", \"text\" or \"label\"".into())
    }

    fn cmd_tap(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let (x, y, matched) = self.resolve_target(spec)?;
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.pump();
        self.pump();
        Ok(serde_json::json!({"x": x, "y": y, "matched": matched}))
    }

    fn cmd_drag(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let from = spec.get("from").ok_or("drag needs \"from\"")?;
        let (x, y, matched) = self.resolve_target(from)?;
        let dy = spec
            .get("dy")
            .and_then(serde_json::Value::as_f64)
            .ok_or("drag needs \"dy\"")? as f32;
        let steps = spec
            .get("steps")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(10)
            .max(1);
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        for i in 1..=steps {
            self.rt.pointer_move(x, y + dy * i as f32 / steps as f32);
            self.pump();
        }
        self.rt.pointer_up(x, y + dy);
        self.pump();
        Ok(serde_json::json!({"matched": matched, "steps": steps}))
    }

    fn cmd_wheel(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let dy = spec
            .get("dy")
            .and_then(serde_json::Value::as_f64)
            .ok_or("wheel needs \"dy\"")? as f32;
        self.rt.wheel(self.size.0 * 0.5, self.size.1 * 0.5, dy);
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
        self.pump();
        self.pump();
        Ok(serde_json::Value::Object(Default::default()))
    }

    /// Type a secret from the startup snapshot without echoing it. Only
    /// `^ENTE_TEST_[A-Z_]+$` names resolve, so scripts cannot exfiltrate the rest
    /// of the environment through this channel.
    fn cmd_type_env(&mut self, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
        let var = spec
            .get("var")
            .and_then(serde_json::Value::as_str)
            .ok_or("type_env needs \"var\"")?;
        if !valid_secret_name(var) {
            return Err(format!("type_env refuses \"{var}\": names match ^ENTE_TEST_[A-Z_]+$"));
        }
        let value = self.secrets.get(var).ok_or(format!("type_env: \"{var}\" is not set"))?;
        self.rt.paste(value.clone());
        self.pump();
        self.pump();
        Ok(serde_json::Value::Object(Default::default()))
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

    /// Pump back-to-back until the condition holds on a presented frame: a target
    /// appears, or the app stops requesting frames (`idle` = a long run of quiet
    /// frames, the idle-is-zero-frames check). The engine runs on its own threads
    /// concurrently; the `timeout_ms` budget is frame-counted at 60 Hz virtual time,
    /// and the loop yields to the scheduler regularly so engine threads progress even
    /// on a loaded machine. A timeout fails with a diagnostic dump. No `sleep`.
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
        let budget = ((timeout_ms as f64 / 1000.0) * 60.0).ceil() as u64;
        for pumped in 0..budget.max(1) {
            self.pump();
            if self.wait_satisfied(idle, target.as_ref()) {
                return Ok(serde_json::Value::Object(Default::default()));
            }
            // Let engine and decode threads run: a tight virtual loop must not starve
            // the very work the condition waits for.
            if pumped % 16 == 15 {
                std::thread::yield_now();
            }
        }
        Err(format!(
            "wait timed out: {}",
            self.wait_diagnostic(idle, target.as_ref())
        ))
    }

    fn wait_satisfied(&self, idle: bool, target: Option<&serde_json::Value>) -> bool {
        if idle {
            return self.quiet_streak >= IDLE_QUIET_FRAMES;
        }
        target.is_some_and(|t| self.resolve_target(t).is_ok())
    }

    /// Timeout diagnostic: wanted, state, tree, mock request count. No secrets.
    fn wait_diagnostic(&self, idle: bool, target: Option<&serde_json::Value>) -> String {
        let wanted = target.map_or_else(|| "idle".to_string(), serde_json::Value::to_string);
        let state = serde_json::to_string(&self.state_summary()).unwrap_or_default();
        let tree = serde_json::to_string(&self.tree()).unwrap_or_default();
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
            gpu.target = Some((w, h, rune::render::Offscreen::new(&gpu.gpu.device, w, h)));
        }
        let (_, _, target) = gpu.target.as_ref().ok_or("snap target missing")?;
        gpu.renderer
            .render_runtime_to_offscreen(&gpu.gpu.device, &gpu.gpu.queue, target, &mut self.rt);
        let pixels = target.read(&gpu.gpu.device);
        rune::render::write_png(path, w, h, &pixels).map_err(|e| format!("snap write {}: {e}", path.display()))?;
        Ok((w, h))
    }

    /// Redacted summary: variant names and counts only, never secrets or tokens.
    fn state_summary(&self) -> serde_json::Value {
        use ente_feature_auth::AuthState;
        let auth = match self.rt.state.auth.auth() {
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
        let gallery = &self.rt.state.gallery;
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
            "auth": auth, "root": self.root_name(), "gallery": gallery_json,
            "viewer": self.viewer_name(),
        })
    }

    fn root_name(&self) -> &'static str {
        match self.rt.state.root() {
            crate::Root::Main => "Main",
            crate::Root::Auth => "Auth",
            crate::Root::Viewer => "Viewer",
        }
    }

    fn viewer_name(&self) -> &'static str {
        match self.rt.state.viewer.state() {
            ente_feature_viewer::ViewerState::Closed { .. } => "Closed",
            ente_feature_viewer::ViewerState::Open(_) => "Open",
        }
    }

    /// Evaluate an `expect`: state shapes, tree/a11y substrings, presented focus.
    /// Mismatch returns expected vs actual plus a failure snap (null without a GPU).
    fn check_expect(
        &mut self,
        expect: &serde_json::Value,
    ) -> Result<(), (serde_json::Value, serde_json::Value, serde_json::Value)> {
        let fail = |expected: &serde_json::Value, actual: &serde_json::Value, driver: &mut Self| {
            let snap_path = driver.run_dir.join(format!("expect-fail-{}.png", driver.snap_count));
            let snap = match driver.render(&snap_path) {
                Ok(_) => {
                    driver.snap_count += 1;
                    snap_path.to_string_lossy().into_owned().into()
                }
                Err(_) => serde_json::Value::Null,
            };
            (expected.clone(), actual.clone(), snap)
        };
        if let Some(state) = expect.get("state") {
            let actual = self.state_summary();
            if !expect_state_matches(state, &actual) {
                return Err(fail(state, &actual, self));
            }
        }
        // `tree_contains` and `a11y_contains` share the substring check; only the dump differs.
        for key in ["tree_contains", "a11y_contains"] {
            if let Some(needle) = expect.get(key).and_then(serde_json::Value::as_str) {
                let dump = if key == "tree_contains" {
                    serde_json::to_string(&self.tree()).unwrap_or_default()
                } else {
                    self.rt.accessibility_json().to_string()
                };
                if !dump.contains(needle) {
                    let actual = serde_json::Value::String(dump);
                    return Err(fail(&expect[key], &actual, self));
                }
            }
        }
        if let Some(focus) = expect.get("focus") {
            let actual: serde_json::Value = self.focus_key().map_or(serde_json::Value::Null, Into::into);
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

/// Append a command/reply line to the transcript.
pub fn record_line(transcript: &Mutex<std::fs::File>, dir: &str, value: &serde_json::Value) {
    let value = if dir == "in" {
        crate::agent::scrub_command(value)
    } else {
        value.clone()
    };
    crate::agent::write_line(transcript, &serde_json::json!({dir: value}).to_string());
}

/// Snapshot every `ENTE_TEST_*` variable once at startup.
fn snapshot_secrets() -> HashMap<String, String> {
    std::env::vars()
        .filter_map(|(name, value)| valid_secret_name(&name).then_some((name, value)))
        .collect()
}

/// Only `^ENTE_TEST_[A-Z_]+$` names resolve.
fn valid_secret_name(name: &str) -> bool {
    name.starts_with("ENTE_TEST_")
        && name.len() > "ENTE_TEST_".len()
        && name
            .bytes()
            .skip("ENTE_TEST_".len())
            .all(|b| b == b'_' || b.is_ascii_uppercase())
}

/// Build the engine config (scratch dirs, else `Config::standard`).
fn engine_config(options: &Options, endpoint: &str, scratch: &Path) -> Result<Config, String> {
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
fn parse_key(name: &str) -> Result<Key, String> {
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
fn parse_mods(mods: Option<&serde_json::Value>) -> Result<Mods, String> {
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
fn expect_state_matches(expected: &serde_json::Value, actual: &serde_json::Value) -> bool {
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
