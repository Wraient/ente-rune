//! App frame pump for the boot/resume slice: boot answers, engine lifecycle answers and
//! gallery work. Interactive auth effects arrive in the next slice.
//!
//! Everything here is nonblocking: the engine and its start run on their own threads and
//! wake the window. One engine event stream feeds both machines, so auth and gallery see
//! the same order.

use ente_feature_auth::{AuthError, AuthErrorKind, AuthEvent, EngineAuthState};
use ente_feature_gallery::machine::GalleryEvent;
use ente_sync::{Event as EngineEvent, Operation};
use rune::Tx;

use crate::boot::{self, BootEvent, BootState};
use crate::{State, refresh_calendar};
use ente_feature_auth::screen::run_effects;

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
            changed |= engine_event(s, event, tx);
        }
    }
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
                    // Never leave `Launching` without a worker; settle the boot visibly.
                    log::warn!("engine launch requested before setup");
                    let _ = boot::step(&mut s.boot, BootEvent::StartFailed("no window waker".into()));
                    boot_fatal(s, tx);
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
    if failed {
        boot_fatal(s, tx);
    }
    changed
}

/// The engine never opened: the auth machine shows its terminal boot screen.
fn boot_fatal(s: &mut State, tx: &mut Tx) {
    let pending = s.auth.dispatch_all(vec![AuthEvent::EngineError {
        attempt: None,
        error: AuthError::new(AuthErrorKind::EngineFatal),
    }]);
    run_effects(&mut s.auth, pending, tx);
}

/// Engine lifecycle answers for the feature machine. Interactive `AuthResult` answers are
/// next slice; a stray one is still terminal so no attempt waits forever.
fn lifecycle_answers(event: &EngineEvent) -> Vec<AuthEvent> {
    match event {
        EngineEvent::AuthChanged(state) => match state {
            ente_sync::auth::AuthState::SignedOut => vec![untagged(EngineAuthState::SignedOut)],
            ente_sync::auth::AuthState::SignedIn { user_id, resumed } => vec![untagged(EngineAuthState::SignedIn {
                user_id: *user_id,
                resumed: *resumed,
            })],
            ente_sync::auth::AuthState::SignOutFailed => vec![untagged(EngineAuthState::SignOutFailed)],
            ente_sync::auth::AuthState::Busy
            | ente_sync::auth::AuthState::EmailCode
            | ente_sync::auth::AuthState::Password
            | ente_sync::auth::AuthState::SecondFactor { .. } => Vec::new(),
        },
        EngineEvent::SessionStorage(storage) => vec![AuthEvent::SessionStorage(*storage)],
        EngineEvent::Error { operation, message } => match operation {
            Operation::Engine => vec![AuthEvent::EngineError {
                attempt: None,
                error: AuthError::new(AuthErrorKind::EngineFatal),
            }],
            Operation::Resume | Operation::ResumeReplica => {
                log::warn!("resume failed: {message}");
                vec![AuthEvent::EngineError {
                    attempt: None,
                    error: AuthError::new(AuthErrorKind::Transient),
                }]
            }
            _ => Vec::new(),
        },
        EngineEvent::AuthResult { ticket, .. } => vec![AuthEvent::EngineError {
            attempt: Some(ticket.attempt),
            error: AuthError::new(AuthErrorKind::Unsupported),
        }],
        _ => Vec::new(),
    }
}

fn untagged(state: EngineAuthState) -> AuthEvent {
    AuthEvent::EngineAuthChanged { attempt: None, state }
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
    let answers = lifecycle_answers(&event);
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
