//! App frame pump for the boot/resume slice: boot answers, engine lifecycle answers and
//! gallery work. Interactive auth effects arrive in the next slice.
//!
//! Everything here is nonblocking: the engine and its start run on their own threads and
//! wake the window. One engine event stream feeds both machines, so auth and gallery see
//! the same order.

use ente_feature_auth::{AuthError, AuthErrorKind, AuthEvent};
use ente_feature_gallery::machine::GalleryEvent;
use ente_sync::{Event as EngineEvent, Operation};
use rune::Tx;

use crate::boot::{self, BootEvent, BootState};
use crate::{Root, Section, State, refresh_calendar};
use ente_feature_auth::screen::run_effects;

/// Snapshot/bench readiness: the gallery must be laid out and settled while it
/// shows, but the auth tree builds no gallery, so an auth scene with a nonempty
/// fixture is ready once sampling ends instead of waiting out the settle limit.
pub(crate) fn ready(s: &State) -> bool {
    // A fixture skeleton has no engine work to settle; waiting for `settled()` would time
    // out the `gallery-loading` snapshot. An open viewer screen (or the auth tree)
    // builds no gallery layout, so those fixtures are ready once sampling ends.
    let fixture_loading = s.gallery.model.source() == ente_feature_gallery::machine::Source::Fixture
        && matches!(
            s.gallery.model.feed,
            ente_feature_gallery::machine::FeedState::Loading { .. }
        );
    (fixture_loading
        || s.root() == Root::Viewer
        || s.root() == Root::Auth
        || s.section != Section::Photos
        || s.gallery.settled())
        && !s.gallery.scroll.scene_settling()
        && !s.report.is_sampling()
}

/// `AppSpec::poll` entry point.
pub(crate) fn app_poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(result) = s.engine_boot.poll() {
        let event = match result {
            Ok(engine) => BootEvent::Started(engine),
            Err(message) => BootEvent::StartFailed(message),
        };
        changed |= run_boot(s, event, tx);
    }
    // Launch on a presented frame, or immediately when the window is hidden: Electron keeps
    // syncing while hidden (`desktop/src/main.ts:178-186` @82415edd), and a hidden window
    // never receives a presented frame. A poll can also be Rune's same-frame follow-up, so a
    // poll count is never enough on its own (`el/tx.rs:233-236`).
    if matches!(&s.boot, BootState::Starting) {
        if !tx.window_visible() {
            changed |= run_boot(s, BootEvent::FrameDrawn, tx);
        } else {
            tx.read_presented("auth-splash", |s: &mut State, drawn, tx| {
                if drawn.is_some() {
                    let _ = run_boot(s, BootEvent::FrameDrawn, tx);
                    tx.request_poll();
                } else {
                    // The read runs before this poll's commit, so the first pass has no
                    // presented splash yet. Ask for exactly one more frame from the read
                    // itself (a one-shot, not a per-poll re-arm); the next read sees the
                    // frame that was just presented. Hidden windows never register it.
                    tx.wake_after(std::time::Duration::ZERO);
                }
            });
        }
    }
    if let Some(engine) = s.engine() {
        for event in engine.drain_events() {
            changed |= engine_event(s, event, tx);
        }
    }
    #[cfg(test)]
    if let Some(event) = s.test_event.take() {
        changed |= engine_event(s, event, tx);
    }
    changed |= s.gallery.poll(now, tx);
    changed |= refresh_calendar(
        s,
        ente_feature_gallery::calendar_clock::MidnightEvent::Poll { clock: now },
        tx,
    );
    s.report.observe(&s.gallery);
    changed
}

/// Step the engine-lifetime machine and run its effects.
fn run_boot(s: &mut State, event: BootEvent, tx: &mut Tx) -> bool {
    let failure = match &event {
        BootEvent::StartFailed(failure) => Some(failure.clone()),
        _ => None,
    };
    let failed = failure.is_some();
    let effects = boot::step(&mut s.boot, event);
    let mut changed = !effects.is_empty() || failed;
    for effect in effects {
        match effect {
            boot::BootEffect::StartEngine { previous } => {
                let Some(waker) = s.waker.clone() else {
                    // Never leave `Launching` without a worker; settle the boot visibly.
                    log::warn!("engine launch requested before setup");
                    let _ = boot::step(
                        &mut s.boot,
                        BootEvent::StartFailed(boot::BootFailure::Start("no window waker".into())),
                    );
                    boot_error(s, AuthErrorKind::EngineFatal, tx);
                    changed = true;
                    continue;
                };
                s.engine_boot.start(s.engine_config.clone(), waker, previous);
            }
            boot::BootEffect::LinkGallery(handle) => {
                s.gallery.link_engine(handle);
                changed = true;
            }
        }
    }
    if let Some(failure) = failure {
        let kind = match failure {
            boot::BootFailure::AlreadyRunning => AuthErrorKind::AlreadyRunning,
            boot::BootFailure::Start(message) => {
                log::warn!("engine start failed: {message}");
                AuthErrorKind::EngineFatal
            }
        };
        boot_error(s, kind, tx);
    }
    changed
}

fn boot_error(s: &mut State, kind: AuthErrorKind, tx: &mut Tx) {
    let pending = s.auth.dispatch_all(vec![AuthEvent::EngineError {
        attempt: None,
        error: AuthError::new(kind),
    }]);
    run_effects(&mut s.auth, pending, tx);
}

fn engine_event(s: &mut State, event: EngineEvent, tx: &mut Tx) -> bool {
    let mut changed = false;
    let boot_event = match &event {
        EngineEvent::AuthChanged(_) => Some(BootEvent::Resumed),
        EngineEvent::Error {
            operation: Operation::Engine,
            ..
        } => Some(BootEvent::WorkerLost),
        _ => None,
    };
    if let Some(event) = boot_event {
        changed |= run_boot(s, event, tx);
    }
    let answers = ente_feature_auth::link::engine_events(&event);
    if !answers.is_empty() {
        let pending = s.auth.dispatch_all(answers);
        run_effects(&mut s.auth, pending, tx);
        changed = true;
    }
    // The gallery consumes the same stream (timeline, sync, thumbnails); it ignores auth
    // answers. One pump keeps ordering identical for both machines.
    changed |= s.gallery.handle(GalleryEvent::Engine(event), Some(tx));
    changed
}
