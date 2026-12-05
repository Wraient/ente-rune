//! Ente Photos desktop app: the window shell (top bar, navigation rail, content card) composed
//! with the gallery feature.
//!
//! Layout follows the Electron app's `PhotosNavigationShell.tsx` (ente
//! `web/apps/photos/src/components/gallery/navigation/`) at its `sm`+ sizes, which the 1170 pt
//! desktop window uses: a 76 pt top bar over a 72 pt rail and a rounded content card inset
//! 11 pt from the window's right and bottom edges.

#![forbid(unsafe_code)]

#[cfg(test)]
mod auth_esc_tests;
mod auth_scenes;
#[cfg(test)]
mod auth_screen_tests;
mod bench;
mod boot;
#[cfg(test)]
mod boot_tests;
mod chrome;
pub mod options;
mod report;
mod startup;
mod viewer_scenes;
#[cfg(test)]
mod viewer_screen_tests;
mod wiring;
#[cfg(test)]
mod wiring_tests;

pub use startup::app;

use std::sync::Arc;
use std::time::Duration;

use boot::{BootState, EngineBoot, EngineConfig};
use ente_feature_auth::{AuthState, EmailField, LoginView, SignedInSession};
use ente_feature_gallery::Gallery;
use ente_feature_gallery::calendar_clock::{self, MidnightEffect, MidnightEvent, MidnightState};
#[cfg(test)]
use ente_feature_gallery::dates::Calendar;
use ente_feature_gallery::machine::GalleryEvent;
use ente_feature_gallery::scrubber::Overlays;
#[cfg(test)]
use ente_sync::Config;
use ente_sync::EngineHandle;
use ente_ui::tokens::{Palette, auth::AuthPalette, radius, space, type_};
#[cfg(test)]
use options::Options;
use rune::{App, AppSpec, Cx, El, KeyEvent, PowerEvent, Tx, Waker, col, row, text};

use report::Report;
use wiring::app_poll;

/// A top-level destination on the navigation rail. Only Photos (Home), Albums and Settings have
/// screens yet; the rest open the placeholder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Photos,
    Search,
    Albums,
    Feed,
    Links,
    Map,
    Settings,
}

impl Section {
    fn key(self) -> &'static str {
        match self {
            Section::Photos => "rail-photos",
            Section::Search => "rail-search",
            Section::Albums => "rail-albums",
            Section::Feed => "rail-feed",
            Section::Links => "rail-links",
            Section::Map => "rail-map",
            Section::Settings => "rail-settings",
        }
    }

    /// The button's accessible name and tooltip (registry.ts `rail.label`, en-US strings).
    fn title(self) -> &'static str {
        match self {
            Section::Photos => "Home",
            Section::Search => "Search",
            Section::Albums => "Albums",
            Section::Feed => "Feed",
            Section::Links => "Links",
            Section::Map => "Map",
            Section::Settings => "Settings",
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            // SearchBar.tsx: `Search (${shortcut})`.
            Section::Search if cfg!(target_os = "macos") => "Search (\u{2318}K)",
            Section::Search => "Search (Ctrl+K)",
            _ => self.title(),
        }
    }
}

type Now = Arc<dyn Fn() -> jiff::Timestamp + Send + Sync>;

/// Which top-level UI fills the window: the gallery shell or the auth card. Derived from the
/// auth machine (`SignedIn` -> gallery), never stored as a second mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Root {
    #[default]
    Main,
    Auth,
}

pub struct State {
    pub section: Section,
    pub gallery: Gallery,
    pub auth: LoginView,
    pub viewer: ente_feature_viewer::view::ViewerView,
    /// The viewer screen stays mounted once opened (scenes open it; the
    /// gallery→viewer wiring lands in PR-2). Closing the viewer machine shows
    /// the closed placeholder, never the gallery — mirroring the pre-merge
    /// `Root::Viewer` stickiness the scene probes pin.
    pub viewer_open: bool,
    report: Report,
    midnight: MidnightState,
    now: Now,
    boot: BootState,
    engine_boot: EngineBoot,
    engine_config: EngineConfig,
    /// Set by `AppSpec::setup`; the boot worker receives it to wake the window.
    waker: Option<Waker>,
    /// Test-only notification sink wrapped around Rune's waker so integration tests can wait
    /// for the engine's first event without polling host threads.
    wake_signal: Option<std::sync::mpsc::Sender<()>>,
    #[cfg(test)]
    test_event: Option<ente_sync::Event>,
}

/// A named headless snapshot scene: modifies the initial state for `--snap`.
pub type Scene = (&'static str, fn(&mut State));

impl State {
    fn new(gallery: Gallery, report: Report, midnight: MidnightState, now: Now, engine_config: EngineConfig) -> Self {
        let boot = match engine_config {
            EngineConfig::Fixture => BootState::Fixture,
            EngineConfig::Standard => BootState::Starting,
            #[cfg(test)]
            EngineConfig::Fixed(_) => BootState::Starting,
            #[cfg(test)]
            EngineConfig::Panic => BootState::Starting,
        };
        Self {
            section: Section::Photos,
            gallery,
            auth: LoginView::default(),
            viewer: ente_feature_viewer::view::ViewerView::default(),
            viewer_open: false,
            report,
            midnight,
            now,
            boot,
            engine_boot: EngineBoot::default(),
            engine_config,
            waker: None,
            wake_signal: None,
            #[cfg(test)]
            test_event: None,
        }
    }

    /// The auth machine is the single owner of signed-in state: the gallery shows exactly
    /// while it is `SignedIn` (sign-out dialogs render over the auth tree in this slice).
    #[must_use]
    pub fn root(&self) -> Root {
        if matches!(self.auth.auth(), AuthState::SignedIn(_)) {
            Root::Main
        } else {
            Root::Auth
        }
    }

    fn engine(&self) -> Option<&EngineHandle> {
        self.gallery.engine()
    }

    #[cfg(test)]
    fn shutdown_engine(&mut self) {
        let boot = std::mem::replace(&mut self.boot, BootState::Fixture);
        match boot {
            BootState::Resuming(engine) | BootState::Ready(engine) | BootState::Failed(engine) => {
                let _ = engine.shutdown();
            }
            BootState::Starting | BootState::Launching | BootState::Unavailable | BootState::Fixture => {}
        }
    }
}

impl Default for State {
    fn default() -> Self {
        // Scene state: a signed-in fixture so `gallery*` scenes draw the shell without an
        // engine. Production init (`app`) overrides this with `Booting` + `Starting`.
        let mut state = Self::new(
            Gallery::fixture(0),
            Report::Off,
            MidnightState::Fixed,
            Arc::new(|| jiff::Timestamp::UNIX_EPOCH),
            EngineConfig::Fixture,
        );
        state.auth = fixture_login();
        state
    }
}

/// `Esc` while the auth tree shows and nothing inside it has focus. The card's
/// `on_key_preview` (`features/ente-feature-auth/src/screen.rs`) only runs for
/// a focused subtree, so unfocused screens would swallow it; Rune routes keys
/// no focused handler consumed here, and every key while nothing has focus
/// (rune rev `45e2375`, `crates/rune/src/runtime/input/keys.rs` `route_key`),
/// so this never double-fires with the preview. An open viewer gets keys first
/// through the same unfocused fallback; the feature owns their mapping.
pub(crate) fn auth_esc(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.viewer_open {
        return s.viewer.key(ev, tx);
    }
    if s.root() == Root::Auth {
        return ente_feature_auth::screen::esc_unfocused(&mut s.auth, ev, tx);
    }
    false
}

/// The signed-in fixture session scenes and headless runs start from.
pub(crate) fn fixture_login() -> LoginView {
    LoginView::new(AuthState::SignedIn(SignedInSession {
        user_id: 7,
        resumed: true,
        storage: None,
    }))
}

pub fn spec() -> AppSpec<State> {
    // `--snap <png> --scene <name>`; `--theme light|dark` picks the appearance, `--size WxH`
    // the window; `--fixture N` swaps the account for N synthetic items (when omitted,
    // `--scene` and headless runs use a synthetic fixture instead of the account engine).
    let mut scenes: Vec<Scene> = vec![
        ("shell", |s| s.section = Section::Photos),
        ("gallery", |s| s.section = Section::Photos),
        ("gallery-mid", |s| {
            s.section = Section::Photos;
            s.gallery.jump_to(0.42);
        }),
        ("gallery-degraded", |s| {
            s.section = Section::Photos;
            if s.gallery.model.items.is_empty() {
                s.gallery = Gallery::fixture(30);
            }
            s.gallery.set_sync_degraded("network timeout");
        }),
        ("albums", |s| s.section = Section::Albums),
        ("search", |s| s.section = Section::Search),
        ("gallery-empty", |s| {
            s.section = Section::Photos;
            s.gallery = Gallery::fixture(0);
            s.midnight = MidnightState::Fixed;
        }),
        ("gallery-loading", |s| {
            s.section = Section::Photos;
            // Deterministic skeleton: a fixture library forced into `Loading`, because the
            // app shell (not the gallery) owns the engine that a real load would wait on.
            s.gallery = Gallery::fixture(0);
            s.gallery.model.feed = ente_feature_gallery::machine::FeedState::Loading {
                purpose: ente_feature_gallery::machine::Purpose::Cached,
                offset: 0,
                pages: Vec::new(),
                prefix_end: None,
            };
            s.midnight = MidnightState::Fixed;
        }),
        ("settings", |s| s.section = Section::Settings),
        ("auth-booting", |s| {
            s.auth = LoginView::default();
        }),
        ("auth-shell", |s| {
            // Non-booting card: two-column with the brand panel at 1024+,
            // padded single column below (same `view` wide switch).
            s.auth = LoginView::new(AuthState::Email(EmailField::empty()));
        }),
    ];
    scenes.extend(auth_scenes::scenes());
    scenes.extend(viewer_scenes::scenes());
    AppSpec {
        scenes: Box::leak(scenes.into_boxed_slice()),
        setup: Some(|s, waker| {
            let effective: rune::Waker = if let Some(signal) = s.wake_signal.clone() {
                let rune_waker = waker.clone();
                std::sync::Arc::new(move || {
                    rune_waker();
                    let _ = signal.send(());
                })
            } else {
                waker.clone()
            };
            s.waker = Some(effective.clone());
            s.gallery.start(&effective);
            s.report.set_waker(&effective);
        }),
        poll: Some(app_poll),
        on_key: Some(auth_esc),
        ..AppSpec::new("Ente Photos", space::WINDOW, State::default, view)
    }
}

/// Execute the gallery calendar-clock effects through Rune. The feature owns the date and
/// deadline policy; the shell samples clocks and forwards refresh/wake effects.
fn refresh_calendar(s: &mut State, event: MidnightEvent, tx: &mut Tx) -> bool {
    let now = (s.now)();
    let (next, fx) = calendar_clock::step(&s.midnight, event, &s.gallery.model.calendar, now);
    s.midnight = next;
    let mut changed = false;
    for effect in fx {
        match effect {
            MidnightEffect::RefreshDate => changed |= s.gallery.handle(GalleryEvent::RefreshDate(now), Some(tx)),
            MidnightEffect::WakeAfter(delay) => tx.wake_after(delay),
        }
    }
    changed
}

pub(crate) fn configure_app(app: App<State>, settle: Duration) -> App<State> {
    app.on_power(|s, event, tx| {
        if matches!(event, PowerEvent::DidWake { .. } | PowerEvent::ScreenUnlocked) {
            refresh_calendar(s, MidnightEvent::Poll { clock: tx.clock() }, tx);
        }
    })
    .on_rest(|s, _| {
        s.gallery.rest();
        false
    })
    .settle_ready(settle, ready)
}

/// Snapshot/bench readiness: the gallery must be laid out and settled while it
/// shows; an open viewer or the auth tree builds no gallery layout, so those
/// fixtures are ready once sampling ends instead of waiting out the settle limit.
pub(crate) fn ready(s: &State) -> bool {
    // A fixture skeleton has no engine work to settle; waiting for `settled()` would time
    // out the `gallery-loading` snapshot.
    let fixture_loading = s.gallery.model.source() == ente_feature_gallery::machine::Source::Fixture
        && matches!(
            s.gallery.model.feed,
            ente_feature_gallery::machine::FeedState::Loading { .. }
        );
    (fixture_loading || s.viewer_open || s.root() == Root::Auth || s.section != Section::Photos || s.gallery.settled())
        && !s.report.is_sampling()
}

pub fn run() {
    let options = match options::parse(std::env::args().skip(1)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("ente-desktop: {e}\nusage: {}", options::USAGE);
            std::process::exit(2);
        }
    };
    if let Some(out) = &options.bench {
        std::process::exit(bench::run(&options, out));
    }
    app(&options).args(options.rune.clone()).run();
}

pub use ente_ui::tokens::Width;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let p = Palette::for_dark(dark);
    cx.help_look(chrome::help_look(dark, &p));
    if s.viewer_open {
        return ente_feature_viewer::view::view(&s.viewer, |s: &mut State| &mut s.viewer, cx.touch_controls());
    }
    if s.root() == Root::Auth {
        // The auth tree's own root carries the width; the main shell's `root` key
        // does not exist while it shows.
        let px = cx.layout_with("auth-root", |r| r[2]).unwrap_or(space::WINDOW.0);
        let ap = AuthPalette::for_dark(dark);
        return ente_feature_auth::screen::view(
            &s.auth,
            &ap,
            |s: &mut State| &mut s.auth,
            px >= ente_ui::tokens::auth::space::TWO_COLUMN_MIN,
        );
    }
    let width = cx.layout_with("root", |r| Width::of(r[2])).unwrap_or(Width::Wide);
    col()
        .key("root")
        .w_full()
        .h_full()
        .fill(p.shell)
        .child(chrome::top_bar(&p, width))
        .child(
            row()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .pr(space::CARD_MARGIN)
                .pb(space::CARD_MARGIN)
                .child(chrome::rail(s, &p))
                .child(card(s, &p, width)),
        )
}

fn card(s: &State, p: &Palette, width: Width) -> El {
    let inset = width == Width::Wide;
    let content = match s.section {
        Section::Photos => {
            let overlays = Overlays {
                scrubber: width == Width::Wide,
                back_to_top: width != Width::Narrow,
            };
            ente_feature_gallery::view::view(
                &s.gallery,
                p,
                |s: &State| &s.gallery,
                |s: &mut State| &mut s.gallery,
                overlays,
                width,
            )
        }
        _ => col().key("placeholder").grow(1.0).min_h(0.0).w_full().center().child(
            text(format!("{}: coming in a later slice", s.section.title()))
                .font(type_::BODY)
                .color(p.text_faint),
        ),
    };
    col()
        .key("content")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .radius(radius::CARD)
        .clip_rounded(radius::CARD)
        .fill(p.card)
        .pt(if inset { space::CARD_TOP } else { space::CARD_TOP_NARROW })
        .px(if inset { space::CARD_INSET } else { 0.0 })
        .child(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Env;

    fn runtime() -> rune::Runtime<State> {
        ente_ui::fonts::register();
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = configure_app(
            App::new(spec()).init(|| {
                let mut state = State::new(
                    Gallery::fixture(300).with_manual_decoder(),
                    Report::Off,
                    MidnightState::Fixed,
                    Arc::new(|| jiff::Timestamp::UNIX_EPOCH),
                    EngineConfig::Fixture,
                );
                state.auth = LoginView::new(AuthState::SignedIn(SignedInSession {
                    user_id: 7,
                    resumed: true,
                    storage: None,
                }));
                state
            }),
            Duration::from_secs(30),
        )
        .headless_runtime(space::WINDOW, env);
        rt.frame(0.0);
        rt
    }

    #[test]
    fn pressing_a_rail_button_switches_section() {
        let mut rt = runtime();
        assert_eq!(rt.state.section, Section::Photos);
        let (x, y) = rt.find("rail-albums").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.section, Section::Albums);
    }

    /// Deterministic fixture settle: runs virtual frames and drains the manual decode executor
    /// synchronously after each frame until layout, decodes, animations and backoff wakes are idle.
    fn settle_gallery(rt: &mut rune::Runtime<State>) {
        const BUDGET: u32 = 500;
        for _ in 0..BUDGET {
            rt.frame(1.0 / 60.0);
            if rt.state.gallery.drive_decodes() > 0 {
                continue;
            }
            if rt.state.gallery.settled() && !rt.animating && rt.state.gallery.model.tiles.next_wake().is_none() {
                return;
            }
        }
        panic!("gallery did not settle within {BUDGET} frames");
    }

    #[test]
    fn the_fixture_gallery_lays_out_at_the_measured_tile_size_and_loads_its_thumbnails() {
        let mut rt = runtime();
        settle_gallery(&mut rt);
        let stats = rt.state.gallery.stats();
        assert!(rt.state.gallery.settled(), "{stats:?}");
        assert_eq!(stats.items, 300);
        assert!(
            stats.tiles_ready > 10 && stats.painted as usize >= stats.tiles_ready,
            "{stats:?}"
        );
        let ente_feature_gallery::machine::LayoutState::Measured(l) = &rt.state.gallery.model.layout else {
            panic!("viewport never measured");
        };
        // 1170×710: list 1063 wide → five 199.8 pt columns (docs/reference/web-ui README).
        assert_eq!(l.grid.columns, 5);
        assert!((l.grid.tile - 199.8).abs() < 0.01, "{}", l.grid.tile);
    }

    #[test]
    fn headless_scene_without_fixture_uses_empty_fixture_instead_of_engine() {
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = app(&Options {
            rune: vec!["--scene".into(), "gallery".into(), "--snap".into(), "out.png".into()],
            ..Options::default()
        })
        .headless_runtime(space::WINDOW, env);
        let fixture_day = rt.state.gallery.model.calendar.today();
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.gallery.model.calendar.today(), fixture_day);
        assert_eq!(
            rt.state.gallery.model.source(),
            ente_feature_gallery::machine::Source::Fixture
        );
        assert!(rt.state.gallery.model.items.is_empty());
        assert!(rt.state.gallery.settled());
    }

    #[test]
    fn app_with_fixture_wires_the_production_fixture_path() {
        // Covers the `Options { fixture: Some(n) }` -> `Gallery::fixture(n)` wiring in `app()`
        // that `runtime()` bypasses with its hand-built manual-decoder gallery. Asserts wiring
        // only: decodes run on the production background pool here, so nothing settles.
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = app(&Options {
            fixture: Some(300),
            ..Options::default()
        })
        .headless_runtime(space::WINDOW, env);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.gallery.model.source(),
            ente_feature_gallery::machine::Source::Fixture
        );
        assert_eq!(rt.state.gallery.model.items.len(), 300);
        assert_eq!(rt.state.gallery.screen(), ente_feature_gallery::Screen::Grid);
    }

    #[test]
    fn gallery_degraded_scene_without_fixture_shows_degraded_warning() {
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = app(&Options {
            rune: vec![
                "--scene".into(),
                "gallery-degraded".into(),
                "--snap".into(),
                "out.png".into(),
            ],
            ..Options::default()
        })
        .headless_runtime(space::WINDOW, env);
        let (_, apply_scene) = spec()
            .scenes
            .iter()
            .find(|(name, _)| *name == "gallery-degraded")
            .expect("gallery-degraded scene");
        apply_scene(&mut rt.state);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.gallery.model.items.len(), 30);
        assert!(matches!(
            rt.state.gallery.screen(),
            ente_feature_gallery::Screen::Degraded(_)
        ));
        assert!(rt.find("gallery-sync-error").is_some());
        assert!(rt.find("gallery-sync-retry").is_some());
        assert!(rt.find(ente_feature_gallery::view::VIEWPORT).is_some());
    }

    #[test]
    fn escape_without_focus_on_email_code_returns_to_email() {
        // `Esc` on an unfocused auth screen must still trigger `Back`: the
        // card's `on_key_preview` only runs while a descendant has focus, and
        // the `EmailCode` placeholder has no focusable control.
        use ente_feature_auth::{AuthState, FlowPurpose, ResendPhase};
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = app(&Options {
            rune: vec![
                "--scene".into(),
                "auth-booting".into(),
                "--snap".into(),
                "out.png".into(),
            ],
            ..Options::default()
        })
        .headless_runtime(space::WINDOW, env);
        rt.state.auth = LoginView::new(AuthState::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: ResendPhase::Ready,
            wrong: 0,
        });
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        match rt.state.auth.auth() {
            AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
            other => panic!("Escape on EmailCode must return to Email, got {other:?}"),
        }
    }

    #[test]
    fn auth_booting_shows_splash_without_card() {
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = app(&Options {
            rune: vec![
                "--scene".into(),
                "auth-booting".into(),
                "--snap".into(),
                "out.png".into(),
            ],
            ..Options::default()
        })
        .headless_runtime(space::WINDOW, env);
        let (_, apply_scene) = spec()
            .scenes
            .iter()
            .find(|(name, _)| *name == "auth-booting")
            .expect("auth-booting scene");
        apply_scene(&mut rt.state);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        // Anti-flash: the splash is the page, never the card (`docs/design/auth.md` §2).
        assert!(rt.find("auth-splash").is_some());
        assert!(rt.find("auth-card").is_none());
    }

    #[test]
    fn auth_root_is_ready_without_a_gallery_layout() {
        // A nonempty fixture never measures a timeline layout under the auth tree,
        // so readiness must not wait for it (local CodeRabbit pre-pr finding).
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = app(&Options {
            fixture: Some(300),
            rune: vec![
                "--scene".into(),
                "auth-booting".into(),
                "--snap".into(),
                "out.png".into(),
            ],
            ..Options::default()
        })
        .headless_runtime(space::WINDOW, env);
        let (_, apply_scene) = spec()
            .scenes
            .iter()
            .find(|(name, _)| *name == "auth-booting")
            .expect("auth-booting scene");
        apply_scene(&mut rt.state);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.gallery.settled(), "the auth tree builds no gallery layout");
        assert!(ready(&rt.state));
    }

    #[test]
    fn today_and_yesterday_labels_refresh_after_local_midnight_without_polling() {
        use ente_feature_gallery::Item;
        use jiff::civil::date;
        use jiff::tz::TimeZone;
        use std::sync::Mutex;

        let start: jiff::Timestamp = "2026-12-01T23:59:55Z".parse().unwrap();
        let clock = Arc::new(Mutex::new(start));
        let now: Now = {
            let clock = clock.clone();
            Arc::new(move || *clock.lock().unwrap())
        };
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = configure_app(
            App::new(spec()).init(move || {
                let mut gallery = Gallery::fixture(0).with_manual_decoder();
                gallery.model.calendar = Calendar::new(TimeZone::UTC, start);
                gallery.model.items = vec![
                    Item {
                        id: 3,
                        creation_time: 3,
                        day: date(2026, 12, 2),
                    },
                    Item {
                        id: 2,
                        creation_time: 2,
                        day: date(2026, 12, 1),
                    },
                    Item {
                        id: 1,
                        creation_time: 1,
                        day: date(2026, 11, 30),
                    },
                ];
                let mut state = State::new(gallery, Report::Off, MidnightState::Unarmed, now, EngineConfig::Fixture);
                state.auth = LoginView::new(AuthState::SignedIn(SignedInSession {
                    user_id: 7,
                    resumed: true,
                    storage: None,
                }));
                state
            }),
            Duration::from_secs(30),
        )
        .headless_runtime(space::WINDOW, env);

        // The fake wall advances in lockstep with virtual frames: midnight_step
        // compares wall elapsed against logical elapsed, so a frozen wall would
        // read as a backward correction on every frame and re-arm spuriously.
        // The empty fixture settles on the first frame (no thumbnails to wait
        // for), so a fixed small frame count is deterministic here.
        let mut elapsed = 0.0;
        let mut tick = |rt: &mut rune::Runtime<State>, dt: f64| {
            elapsed += dt;
            *clock.lock().unwrap() = start + Duration::from_secs_f64(elapsed);
            rt.frame(dt);
        };
        for _ in 0..5 {
            tick(&mut rt, 1.0 / 60.0);
        }
        let texts =
            |rt: &rune::Runtime<State>| -> Vec<String> { rt.elements().into_iter().filter_map(|e| e.text).collect() };
        let before = texts(&rt);
        assert!(before.iter().any(|t| t == "Today"), "{before:?}");
        assert!(before.iter().any(|t| t == "Yesterday"), "{before:?}");
        assert!(before.iter().any(|t| t == "Wed, Dec 2"), "{before:?}");

        // The wake timer is armed for ~5 seconds (at local midnight); idle draws no frames.
        let due = rt.wake_deadline().expect("midnight wake armed");
        assert!(due > 4.5 && due < 5.5, "unexpected midnight wake deadline: {due}");

        // Advance time before midnight: labels stay unchanged and deadline stays armed.
        tick(&mut rt, 2.0);
        assert_eq!(rt.state.gallery.model.calendar.today(), date(2026, 12, 1));
        assert_eq!(rt.wake_deadline(), Some(due));

        // Cross midnight: the armed wake fires, refreshes the day, rebuilds headers, and re-arms ~24h.
        // The absolute set jumps the wall +3.9 s while the frame advances the
        // logical clock +4.0 s; the 0.1 s difference stays inside the jump
        // tolerance, so only the day change re-arms the timer (~24h).
        *clock.lock().unwrap() = "2026-12-02T00:00:01Z".parse().unwrap();
        rt.frame(4.0);
        assert_eq!(rt.state.gallery.model.calendar.today(), date(2026, 12, 2));
        let after = texts(&rt);
        assert!(after.iter().any(|t| t == "Today"), "{after:?}");
        assert!(after.iter().any(|t| t == "Yesterday"), "{after:?}");
        assert!(after.iter().any(|t| t == "Mon, Nov 30"), "{after:?}");
        assert!(!after.iter().any(|t| t == "Wed, Dec 2"), "{after:?}");

        let next_due = rt.wake_deadline().expect("next midnight wake armed");
        assert!(
            next_due > 86_000.0 && next_due < 86_500.0,
            "expected ~24h wake deadline, got {next_due}"
        );
    }
}
