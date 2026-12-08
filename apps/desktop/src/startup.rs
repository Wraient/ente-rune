//! App construction: the startup source, the clock/time-zone boundary and Rune setup.
//! Everything filesystem- or engine-related is decided here and runs later, off the UI
//! thread (`boot.rs`).

use std::sync::Arc;
use std::time::Duration;

use ente_feature_gallery::Gallery;
use ente_feature_gallery::calendar_clock::MidnightState;
use ente_feature_gallery::dates::Calendar;
use rune::App;

use crate::boot::EngineConfig;
use crate::options::Options;
use crate::report::Report;
use crate::{State, configure_app, spec};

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
    build(options, source, engine_config, None)
}

/// A test profile plus a notification sink wrapped around Rune's waker, so a test can block
/// until the engine's first event is queued instead of polling real threads.
#[cfg(test)]
pub(crate) fn app_with_engine_wake(
    options: &Options,
    config: ente_sync::Config,
    signal: std::sync::mpsc::Sender<()>,
) -> App<State> {
    build(
        options,
        StartupSource::Engine(local_calendar()),
        EngineConfig::Fixed(config),
        Some(signal),
    )
}

fn build(
    options: &Options,
    source: StartupSource,
    engine_config: EngineConfig,
    _wake_signal: Option<std::sync::mpsc::Sender<()>>,
) -> App<State> {
    let report = if options.report { Report::start() } else { Report::Off };
    let settle = Duration::from_secs(match source {
        StartupSource::Fixture(_) => 30,
        StartupSource::Engine(_) => 120,
    });
    ente_ui::fonts::register();
    let now: crate::Now = Arc::new(wall_now);
    let fit = ente_feature_viewer::fit::FitLink::default();
    let compositor = ente_feature_viewer::fit_gpu::FitCompositor::new(fit.clone());
    let app = App::new(spec());
    let app_handle = app.handle();
    configure_app(
        app.init(move || {
            let fixture = matches!(source, StartupSource::Fixture(_));
            let (gallery, midnight) = match source {
                StartupSource::Fixture(n) => (Gallery::fixture(n), MidnightState::Fixed),
                StartupSource::Engine(calendar) => (Gallery::library(calendar), MidnightState::Unarmed),
            };
            let mut state = State::new(gallery, report, midnight, now, engine_config);
            if fixture {
                // No engine runtime to decode on: one named thread per job, off the UI thread
                // (the broker admits one decode at a time). Engine runs link its runtime instead.
                fit.borrow_mut().spawn = std::rc::Rc::new(|job: ente_feature_viewer::fit::Job| {
                    if let Err(error) = std::thread::Builder::new().name("fit-fixture".into()).spawn(job) {
                        log::warn!("viewer: no fixture decode thread ({error})");
                    }
                });
            }
            state.fit = fit;
            state.app_handle = Some(app_handle);
            // A fixture library *is* the signed-in account for scenes and headless runs; the
            // auth screens set their own state and the production path starts `Booting`.
            if fixture {
                state.auth = crate::fixture_login();
            }
            #[cfg(test)]
            {
                state.wake_signal = _wake_signal;
            }
            state
        }),
        settle,
    )
    .compositor(compositor)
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
