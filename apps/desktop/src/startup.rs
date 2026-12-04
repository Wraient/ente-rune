//! App construction: the startup source, the clock/time-zone boundary and Rune setup.
//! Everything filesystem- or engine-related is decided here and runs later, off the UI
//! thread (`boot.rs`).

use std::sync::Arc;
use std::time::Duration;

use ente_feature_auth::{AuthState, LoginView, SignedInSession};
use ente_feature_gallery::Gallery;
use ente_feature_gallery::calendar_clock::MidnightState;
use ente_feature_gallery::dates::Calendar;
use rune::{App, KeyEvent, Tx};

use crate::boot::EngineConfig;
use crate::options::Options;
use crate::report::Report;
use crate::{Root, State, configure_app, spec};

enum StartupSource {
    Fixture(usize),
    Engine(Calendar),
}

/// The app for `options`, before Rune flags are applied.
pub fn app(options: &Options) -> App<State> {
    // Headless scenes without `--fixture` stay offline on an empty fixture; resolved before the
    // window exists, never inside `init` or a frame.
    let (source, engine_config) = match options.fixture {
        Some(n) => (StartupSource::Fixture(n), EngineConfig::Fixture),
        None if options.is_scene_or_headless() => (StartupSource::Fixture(0), EngineConfig::Fixture),
        None => (StartupSource::Engine(local_calendar()), EngineConfig::Standard),
    };
    build(options, source, engine_config)
}

/// A headless app over a fixed test profile (loopback mock endpoint, temporary dirs). The
/// boot machine still starts the engine off the UI thread, exactly as production does.
#[cfg(test)]
pub(crate) fn app_with_engine(options: &Options, config: ente_sync::Config) -> App<State> {
    build(
        options,
        StartupSource::Engine(local_calendar()),
        EngineConfig::Fixed(config),
    )
}

fn build(options: &Options, source: StartupSource, engine_config: EngineConfig) -> App<State> {
    let report = if options.report { Report::start() } else { Report::Off };
    let settle = Duration::from_secs(match source {
        StartupSource::Fixture(_) => 30,
        StartupSource::Engine(_) => 120,
    });
    ente_ui::fonts::register();
    let now: crate::Now = Arc::new(wall_now);
    let painted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let state_painted = painted.clone();
    configure_app(
        App::new(spec()).init(move || {
            let fixture = matches!(source, StartupSource::Fixture(_));
            let (gallery, midnight) = match source {
                StartupSource::Fixture(n) => (Gallery::fixture(n), MidnightState::Fixed),
                StartupSource::Engine(calendar) => (Gallery::library(calendar), MidnightState::Unarmed),
            };
            let mut state = State::new(gallery, report, midnight, now, engine_config, state_painted);
            // A fixture library *is* the signed-in account for scenes and headless runs; the
            // auth screens set their own state and the production path starts `Booting`.
            if fixture {
                state.auth = crate::fixture_login();
            }
            state
        }),
        settle,
    )
}

pub(crate) fn wall_now() -> jiff::Timestamp {
    #[expect(clippy::disallowed_methods)] // reason: app clock boundary for startup and midnight day refresh
    let now = std::time::SystemTime::now();
    jiff::Timestamp::try_from(now).unwrap_or(jiff::Timestamp::UNIX_EPOCH)
}

/// The user's time zone and today's date, read once at startup (the clock boundary).
pub(crate) fn local_calendar() -> Calendar {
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

/// `Esc` while the auth tree shows and nothing inside it has focus. The card's
/// `on_key_preview` (`features/ente-feature-auth/src/screen.rs`) only runs for
/// a focused subtree, so unfocused screens would swallow it; Rune routes keys
/// no focused handler consumed here, and every key while nothing has focus
/// (rune rev `45e2375`, `crates/rune/src/runtime/input/keys.rs` `route_key`),
/// so this never double-fires with the preview.
pub(crate) fn auth_esc(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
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
