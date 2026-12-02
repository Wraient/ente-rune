//! Ente Photos desktop app: the window shell (top bar, navigation rail, content card) composed
//! with the gallery feature.
//!
//! Layout follows the Electron app's `PhotosNavigationShell.tsx` (ente
//! `web/apps/photos/src/components/gallery/navigation/`) at its `sm`+ sizes, which the 1170 pt
//! desktop window uses: a 76 pt top bar over a 72 pt rail and a rounded content card inset
//! 11 pt from the window's right and bottom edges.

#![forbid(unsafe_code)]

mod bench;
mod chrome;
pub mod options;
mod report;

use std::sync::Arc;
use std::time::Duration;

use ente_feature_gallery::Gallery;
use ente_feature_gallery::dates::Calendar;
use ente_feature_gallery::machine::GalleryEvent;
use ente_feature_gallery::scrubber::Overlays;
use ente_ui::tokens::{Palette, radius, space, type_};
use rune::{App, AppSpec, Cx, El, PowerEvent, Tx, col, row, text};

use options::Options;
use report::Report;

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

#[derive(Clone, Copy, Debug, PartialEq)]
enum MidnightState {
    /// `--fixture N`: fixed synthetic calendar, never drifts or schedules midnight wakes.
    Fixed,
    /// Needs a wake timer armed for the next local midnight.
    Unarmed,
    /// Armed on Rune's wake queue until `due_clock` (while `for_day` is current).
    Armed { for_day: jiff::civil::Date, due_clock: f64 },
}

pub struct State {
    pub section: Section,
    pub gallery: Gallery,
    report: Report,
    midnight: MidnightState,
    now: Now,
}

impl State {
    fn new(gallery: Gallery, report: Report, midnight: MidnightState, now: Now) -> Self {
        Self {
            section: Section::Photos,
            gallery,
            report,
            midnight,
            now,
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new(
            Gallery::fixture(0),
            Report::Off,
            MidnightState::Fixed,
            Arc::new(|| jiff::Timestamp::UNIX_EPOCH),
        )
    }
}

pub fn spec() -> AppSpec<State> {
    AppSpec {
        // `--snap <png> --scene <name>`; `--theme light|dark` picks the appearance, `--size WxH`
        // the window; `--fixture N` swaps the account for N synthetic items (when omitted,
        // `--scene` and headless runs use a synthetic fixture instead of the account engine).
        scenes: &[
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
                s.gallery = Gallery::library(ente_feature_gallery::fixture::calendar());
                s.midnight = MidnightState::Fixed;
            }),
            ("settings", |s| s.section = Section::Settings),
        ],
        setup: Some(|s, waker| {
            s.gallery.start(&waker);
            s.report.set_waker(&waker);
        }),
        poll: Some(|s, now, tx| {
            let mut changed = s.gallery.poll(now, tx);
            changed |= refresh_calendar(s, MidnightEvent::Poll { clock: now }, tx);
            s.report.observe(&s.gallery);
            changed
        }),
        ..AppSpec::new("Ente Photos", space::WINDOW, State::default, view)
    }
}

/// What can move the midnight timer: a frame poll. Power wakes and screen unlocks re-check
/// the day at once through the same event: waking changes nothing about the transition, so a
/// second variant would share its arm and mean nothing (the wake handler below passes `Poll`).
/// Carries Rune's monotonic `clock` so the transition stays pure.
#[derive(Clone, Copy, Debug)]
enum MidnightEvent {
    /// A frame ran, or the machine woke / the screen unlocked.
    Poll { clock: f64 },
}

/// What `midnight_step` asks its caller to run.
#[derive(Debug, PartialEq)]
enum MidnightEffect {
    /// Refresh the gallery calendar using the sampled wall clock. Fixed scenes omit this.
    RefreshDate,
    /// Arm Rune's wake queue once; its firing drives the next `Poll` check.
    WakeAfter(Duration),
}

/// Stored and fresh midnight deadlines agree within this while wall and logical clocks advance
/// together; a wider gap means the wall clock was corrected (NTP, suspend/resume) and the
/// stored deadline no longer fires at midnight.
const CLOCK_JUMP_TOLERANCE_SECS: f64 = 1.0;

/// Pure midnight transition: next timer state plus the wake effects the caller must run. The
/// fresh calendar day and time to its next midnight arrive as inputs, so deadline changes are
/// testable without a rendered gallery and both callers share one explicit effect contract.
fn midnight_step(
    state: &MidnightState,
    event: MidnightEvent,
    today: jiff::civil::Date,
    until_midnight: Option<Duration>,
) -> (MidnightState, Vec<MidnightEffect>) {
    let MidnightEvent::Poll { clock } = event;
    let needs_arm = match *state {
        MidnightState::Fixed => return (*state, Vec::new()),
        MidnightState::Unarmed => true,
        MidnightState::Armed { for_day, due_clock } => {
            if for_day != today || clock >= due_clock {
                true
            } else {
                // Clock-change detection: the stored deadline assumed wall and logical time
                // advance together. When a forward/backward correction moves the wall-based
                // midnight away from it, re-arm from the current wall clock instead of firing
                // late (stale headers on an idle window) or early (a wasted wake).
                until_midnight
                    .is_some_and(|delay| (clock + delay.as_secs_f64() - due_clock).abs() > CLOCK_JUMP_TOLERANCE_SECS)
            }
        }
    };
    match (needs_arm, until_midnight) {
        (true, Some(delay)) => {
            let delay = if delay.is_zero() { Duration::from_secs(1) } else { delay };
            (
                MidnightState::Armed {
                    for_day: today,
                    due_clock: clock + delay.as_secs_f64(),
                },
                vec![MidnightEffect::RefreshDate, MidnightEffect::WakeAfter(delay)],
            )
        }
        _ => (*state, vec![MidnightEffect::RefreshDate]),
    }
}

/// Re-evaluates the calendar day against `s.now` and arms a one-shot wake timer at the next
/// local midnight so "Today"/"Yesterday" headers refresh without polling while idle.
/// `midnight_step` alone decides whether the calendar should refresh, including fixed scenes.
fn refresh_calendar(s: &mut State, event: MidnightEvent, tx: &mut Tx) -> bool {
    let now = (s.now)();
    let mut calendar = s.gallery.model.calendar.clone();
    calendar.refresh(now);
    let (next, fx) = midnight_step(&s.midnight, event, calendar.today(), calendar.until_next_midnight(now));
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

/// The app for `options`, before Rune flags are applied.
pub fn app(options: &Options) -> App<State> {
    enum StartupSource {
        Fixture(usize),
        Engine(Calendar),
    }

    // Headless scenes without `--fixture` stay offline on an empty fixture; resolved before the
    // window exists, never inside `init` or a frame.
    let source = match options.fixture {
        Some(n) => StartupSource::Fixture(n),
        None if options.is_scene_or_headless() => StartupSource::Fixture(0),
        None => StartupSource::Engine(local_calendar()),
    };
    let report = if options.report { Report::start() } else { Report::Off };
    let settle = Duration::from_secs(match source {
        StartupSource::Fixture(_) => 30,
        StartupSource::Engine(_) => 120,
    });
    ente_ui::fonts::register();
    let now: Now = Arc::new(wall_now);
    configure_app(
        App::new(spec()).init(move || {
            let (gallery, midnight) = match source {
                StartupSource::Fixture(n) => (Gallery::fixture(n), MidnightState::Fixed),
                StartupSource::Engine(calendar) => (Gallery::library(calendar), MidnightState::Unarmed),
            };
            State::new(gallery, report, midnight, now)
        }),
        settle,
    )
}

fn configure_app(app: App<State>, settle: Duration) -> App<State> {
    app.on_power(|s, event, tx| {
        if matches!(event, PowerEvent::DidWake { .. } | PowerEvent::ScreenUnlocked) {
            refresh_calendar(s, MidnightEvent::Poll { clock: tx.clock() }, tx);
        }
    })
    .on_rest(|s, _| {
        s.gallery.rest();
        false
    })
    .settle_ready(settle, |s| {
        (s.section != Section::Photos || s.gallery.settled()) && !s.report.is_sampling()
    })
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

fn wall_now() -> jiff::Timestamp {
    #[expect(clippy::disallowed_methods)] // reason: app clock boundary for startup and midnight day refresh
    let now = std::time::SystemTime::now();
    jiff::Timestamp::try_from(now).unwrap_or(jiff::Timestamp::UNIX_EPOCH)
}

/// The user's time zone and today's date, read once at startup (the clock boundary).
fn local_calendar() -> Calendar {
    Calendar::new(local_zone(), wall_now())
}

/// The system time zone. On Unix one small file, `/etc/localtime`, is enough; jiff's general
/// lookup also walks the whole zoneinfo tree, which costs up to a second on a cold disk.
/// A `TZ` override still goes through jiff, which honours it.
fn local_zone() -> jiff::tz::TimeZone {
    #[expect(clippy::disallowed_methods)] // reason: startup boundary; only checks for an override
    let overridden = std::env::var_os("TZ").is_some();
    #[cfg(unix)]
    if !overridden
        && let Ok(bytes) = std::fs::read("/etc/localtime")
        && let Ok(tz) = jiff::tz::TimeZone::tzif("Local", &bytes)
    {
        return tz;
    }
    let _ = overridden;
    jiff::tz::TimeZone::system()
}

/// The window widths the shell changes at: MUI `sm` (600) and `md` (900).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    /// Under 600: Upload folds to an icon button.
    Narrow,
    /// 600 to 900: no list inset inside the card.
    Medium,
    /// 900 and up: the list sits 12 pt inside the card.
    Wide,
}

impl Width {
    fn of(width: f32) -> Width {
        if width >= space::CARD_INSET_MIN_WINDOW {
            Width::Wide
        } else if width >= chrome::SMALL_WIDTH {
            Width::Medium
        } else {
            Width::Narrow
        }
    }
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let p = Palette::for_dark(dark);
    cx.help_look(chrome::help_look(dark, &p));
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
                width == Width::Narrow,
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

    /// Drive the runtime until the gallery is quiescent: settled with no animation and no
    /// armed tile timer for `STABLE` consecutive frames. No wall-clock sleeps (the old
    /// fixed-iteration budget flaked under load when decode workers starved): background
    /// decode threads get their time from the frames themselves, so a loaded machine
    /// settles later but still settles.
    fn settle_gallery(rt: &mut rune::Runtime<State>) {
        const STABLE: u32 = 30;
        const BUDGET: u32 = 30_000;
        let mut stable = 0;
        for _ in 0..BUDGET {
            rt.frame(1.0 / 60.0);
            if rt.state.gallery.settled() && !rt.animating && rt.state.gallery.model.tiles.next_wake().is_none() {
                stable += 1;
                if stable >= STABLE {
                    return;
                }
            } else {
                stable = 0;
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
                let mut gallery = Gallery::fixture(0);
                gallery.model.calendar = Calendar::new(TimeZone::UTC, start);
                gallery.model.items = vec![
                    Item {
                        id: 3,
                        day: date(2026, 12, 2),
                    },
                    Item {
                        id: 2,
                        day: date(2026, 12, 1),
                    },
                    Item {
                        id: 1,
                        day: date(2026, 11, 30),
                    },
                ];
                State::new(gallery, Report::Off, MidnightState::Unarmed, now)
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

    #[test]
    fn midnight_step_arms_rearms_and_leaves_fixed_alone() {
        use jiff::civil::date;

        let today = date(2026, 12, 1);
        let poll = |clock| MidnightEvent::Poll { clock };
        // Unarmed arms once at the next midnight and reports the wake; the caller runs it.
        let (next, fx) = midnight_step(
            &MidnightState::Unarmed,
            poll(100.0),
            today,
            Some(Duration::from_secs(5)),
        );
        assert_eq!(
            (next, fx),
            (
                MidnightState::Armed {
                    for_day: today,
                    due_clock: 105.0
                },
                vec![
                    MidnightEffect::RefreshDate,
                    MidnightEffect::WakeAfter(Duration::from_secs(5))
                ],
            )
        );
        // Armed for the current day stays quiet before its deadline.
        let armed = MidnightState::Armed {
            for_day: today,
            due_clock: 105.0,
        };
        assert_eq!(
            midnight_step(&armed, poll(104.0), today, Some(Duration::from_secs(1))),
            (armed, vec![MidnightEffect::RefreshDate])
        );
        // A new day re-arms; a zero delay falls back to one second, never a busy wake.
        let (next, fx) = midnight_step(&armed, poll(200.0), date(2026, 12, 2), Some(Duration::ZERO));
        assert_eq!(
            (next, fx),
            (
                MidnightState::Armed {
                    for_day: date(2026, 12, 2),
                    due_clock: 201.0,
                },
                vec![
                    MidnightEffect::RefreshDate,
                    MidnightEffect::WakeAfter(Duration::from_secs(1))
                ],
            )
        );
        // Fixed fixture calendars never arm.
        assert_eq!(
            midnight_step(&MidnightState::Fixed, poll(0.0), today, Some(Duration::from_secs(5))),
            (MidnightState::Fixed, Vec::new())
        );
    }

    #[test]
    fn midnight_step_rearms_when_the_wall_clock_jumps_on_the_same_day() {
        use jiff::civil::date;

        let today = date(2026, 12, 1);
        // Armed at logical 100 for a midnight 24h out.
        let armed = MidnightState::Armed {
            for_day: today,
            due_clock: 86_500.0,
        };
        // Sub-second drift is not a jump: stays quiet.
        assert_eq!(
            midnight_step(
                &armed,
                MidnightEvent::Poll { clock: 200.0 },
                today,
                Some(Duration::from_secs_f64(86_299.7)),
            ),
            (armed, vec![MidnightEffect::RefreshDate])
        );
        // The wall jumps forward an hour on the same day (NTP/suspend): the fresh deadline
        // is an hour earlier than stored, so re-arm from the current wall clock instead of
        // firing an hour after midnight.
        assert_eq!(
            midnight_step(
                &armed,
                MidnightEvent::Poll { clock: 200.0 },
                today,
                Some(Duration::from_secs(82_700)),
            ),
            (
                MidnightState::Armed {
                    for_day: today,
                    due_clock: 82_900.0,
                },
                vec![
                    MidnightEffect::RefreshDate,
                    MidnightEffect::WakeAfter(Duration::from_secs(82_700))
                ],
            )
        );
        // A backward jump re-arms later by the same rule (a wake/resume re-checks at once).
        assert_eq!(
            midnight_step(
                &armed,
                MidnightEvent::Poll { clock: 200.0 },
                today,
                Some(Duration::from_secs(90_000)),
            ),
            (
                MidnightState::Armed {
                    for_day: today,
                    due_clock: 90_200.0,
                },
                vec![
                    MidnightEffect::RefreshDate,
                    MidnightEffect::WakeAfter(Duration::from_secs(90_000))
                ],
            )
        );
        // No readable midnight (DST gap): keep the stored state and arm nothing.
        assert_eq!(
            midnight_step(
                &MidnightState::Unarmed,
                MidnightEvent::Poll { clock: 200.0 },
                today,
                None,
            ),
            (MidnightState::Unarmed, vec![MidnightEffect::RefreshDate])
        );
        assert_eq!(
            midnight_step(&armed, MidnightEvent::Poll { clock: 200.0 }, today, None,),
            (armed, vec![MidnightEffect::RefreshDate])
        );
    }
}
