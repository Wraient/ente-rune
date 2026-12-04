//! App frame pump: boot answers, engine answers, the one-shot resend timer, queued auth
//! requests and gallery work (`docs/design/auth.md` §2, §3).
//!
//! Everything here is nonblocking: the engine and its start run on their own threads and
//! wake the window. One engine event stream feeds both machines, so auth and gallery see
//! the same order.

use ente_feature_auth::effects::dispatch_and_run;
use ente_feature_auth::{AuthError, AuthErrorKind, AuthEvent, EngineAuthState};
use ente_feature_gallery::machine::GalleryEvent;
use ente_sync::{Event as EngineEvent, Operation};
use rune::Tx;

use crate::boot::{self, BootEvent, BootState};
use crate::{State, refresh_calendar};
use ente_feature_auth::link::{self as auth_link, TimerEvent};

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
    // A poll can be Rune's same-frame `request_poll` follow-up, before anything is painted.
    // `read_presented` only reports the splash once the last presented frame contains it, so
    // the engine launches on a real presentation boundary, not on a poll count.
    if matches!(&s.boot, BootState::Starting) {
        tx.read_presented("auth-splash", |s: &mut State, drawn, tx| {
            if drawn.is_some() {
                s.painted.store(true, std::sync::atomic::Ordering::Release);
                // The callback runs after this poll; ask for the round that consumes it.
                tx.request_poll();
            }
        });
    }
    if s.painted.swap(false, std::sync::atomic::Ordering::AcqRel) {
        changed |= run_boot(s, BootEvent::FrameDrawn, tx);
    }
    if let Some(engine) = s.engine() {
        for event in engine.drain_events() {
            changed |= engine_event(s, event, now, tx);
        }
    }
    if let Some(event) = auth_link::timer_step(&mut s.resend, TimerEvent::Poll, now) {
        dispatch_and_run(&mut s.auth, vec![event], tx);
        changed = true;
    }
    changed |= drain_auth_requests(s, now, tx);
    flush_retires(s);
    changed |= s.gallery.poll(now, tx);
    changed |= refresh_calendar(
        s,
        ente_feature_gallery::calendar_clock::MidnightEvent::Poll { clock: now },
        tx,
    );
    s.report.observe(&s.gallery);
    // The boot splash's first poll asks for one follow-up frame so the presented-frame read
    // can fire even when reduced motion stops the spinner; after that the boot worker's
    // waker drives the next frame.
    if matches!(&s.boot, BootState::Starting) {
        tx.wake_after(std::time::Duration::from_millis(1));
    }
    if let Some(due) = auth_link::timer_due(&s.resend) {
        tx.wake_after(std::time::Duration::from_secs_f64((due - now).max(0.0)));
    }
    changed
}

/// Step the engine-lifetime machine and run its effects.
fn run_boot(s: &mut State, event: BootEvent, tx: &mut Tx) -> bool {
    let failed = matches!(&event, BootEvent::StartFailed(_));
    let effects = boot::step(&mut s.boot, event);
    let mut changed = !effects.is_empty() || failed;
    for effect in effects {
        match effect {
            boot::BootEffect::StartEngine { previous } => {
                let Some(waker) = s.waker.clone() else {
                    log::warn!("engine launch requested before setup");
                    continue;
                };
                // A replacement generation owns no work from the old one.
                s.retires.clear();
                s.engine_boot.start(s.engine_config.clone(), waker, previous);
            }
            boot::BootEffect::LinkGallery(handle) => {
                s.gallery.link_engine(handle);
                changed = true;
            }
        }
    }
    if failed {
        boot_fatal(s, tx);
    }
    changed
}

/// The engine never opened: the auth machine shows its terminal boot screen.
fn boot_fatal(s: &mut State, tx: &mut Tx) {
    dispatch_and_run(
        &mut s.auth,
        vec![AuthEvent::EngineError {
            attempt: None,
            error: AuthError::new(AuthErrorKind::EngineFatal),
        }],
        tx,
    );
}

fn engine_event(s: &mut State, event: EngineEvent, now: f64, tx: &mut Tx) -> bool {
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
    let answers = auth_link::events(&s.auth, &event);
    if !answers.is_empty() {
        dispatch_and_run(&mut s.auth, answers, tx);
        changed = true;
    }
    // The gallery consumes the same stream (timeline, sync, thumbnails); it ignores auth
    // answers. One pump keeps ordering identical for both machines.
    changed |= s.gallery.handle(GalleryEvent::Engine(event), Some(tx));
    changed |= drain_auth_requests(s, now, tx);
    flush_retires(s);
    changed
}

/// Send every request the view queued. A request the engine refuses becomes the attempt's
/// terminal error, so `Busy`/resend `Sending` never waits forever.
fn drain_auth_requests(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    loop {
        let requests = s.auth.take_requests();
        if requests.is_empty() {
            return changed;
        }
        changed = true;
        for request in requests {
            match request {
                ente_feature_auth::AuthRequest::OpenBrowser { url } => {
                    // reason: the app shell is the platform boundary for external links.
                    #[expect(clippy::disallowed_methods)]
                    let _ = tx.open_url(&url);
                }
                ente_feature_auth::AuthRequest::ArmResendCooldown { timer, secs } => {
                    let _ = auth_link::timer_step(&mut s.resend, TimerEvent::Arm { timer, secs }, now);
                }
                ente_feature_auth::AuthRequest::DisarmResendCooldown => {
                    let _ = auth_link::timer_step(&mut s.resend, TimerEvent::Disarm, now);
                }
                ente_feature_auth::AuthRequest::Retire { attempt } => {
                    match s.engine() {
                        Some(engine) if auth_link::retire(engine, attempt) => {}
                        Some(_) => retain_retire(s, attempt),
                        // No engine: the attempt cannot exist in fixture mode; drop it.
                        None => {}
                    }
                }
                ente_feature_auth::AuthRequest::RestartEngine => {
                    changed |= run_boot(s, BootEvent::Restart, tx);
                }
                request => {
                    let answers = match s.engine() {
                        Some(engine) => auth_link::send(engine, request),
                        None => no_engine_answer(&request),
                    };
                    if !answers.is_empty() {
                        dispatch_and_run(&mut s.auth, answers, tx);
                    }
                }
            }
        }
    }
}

/// Keep an unadmitted retirement, once per attempt; the passkey machine owns at most one.
fn retain_retire(s: &mut State, attempt: ente_feature_auth::Attempt) {
    if !s.retires.contains(&attempt) {
        s.retires.push(attempt);
    }
}

/// Retry retained retirements until the engine admits them. A restart drops the old
/// generation's fences: the new engine owns no work for those attempts.
fn flush_retires(s: &mut State) {
    if let Some(engine) = s.engine().cloned() {
        auth_link::retry_retires(&mut s.retires, |attempt| auth_link::retire(&engine, attempt));
    }
}

/// Scenes and headless runs have no engine: a submitted attempt still gets one terminal
/// answer instead of staying Busy.
fn no_engine_answer(request: &ente_feature_auth::AuthRequest) -> Vec<AuthEvent> {
    use ente_feature_auth::AuthRequest;
    match request {
        AuthRequest::Auth { attempt, .. } => vec![AuthEvent::EngineError {
            attempt: Some(*attempt),
            error: AuthError::new(AuthErrorKind::Transient),
        }],
        AuthRequest::Logout => vec![AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignOutFailed,
        }],
        // An absent engine has nothing to retire or restart in fixture mode.
        AuthRequest::Retire { .. }
        | AuthRequest::OpenBrowser { .. }
        | AuthRequest::ArmResendCooldown { .. }
        | AuthRequest::DisarmResendCooldown
        | AuthRequest::RestartEngine => Vec::new(),
    }
}
