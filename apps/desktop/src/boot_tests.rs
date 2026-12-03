//! Engine boot-machine pins: launch only after a drawn frame, keep the dead handle for a
//! joined restart, and never open a profile in fixture mode.

use super::boot::{BootEffect, BootEvent, BootState, step};
use ente_sync::{Config, Engine};
use std::sync::Arc;

fn config(dir: &std::path::Path) -> Config {
    Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.join("data"),
        cache_dir: dir.join("cache"),
        thumbnail_cache_bytes: 1024 * 1024,
        plaintext_session_fallback: true,
    }
}

fn engine(dir: &std::path::Path) -> Engine {
    Engine::start(config(dir), Arc::new(|| {})).expect("fixture engine")
}

#[test]
fn frame_pacing_starts_the_engine_only_after_one_drawn_frame() {
    let mut state = BootState::Starting;
    assert!(step(&mut state, BootEvent::Frame).is_empty());
    assert!(matches!(state, BootState::FirstFrame));
    let effects = step(&mut state, BootEvent::Frame);
    assert!(matches!(
        effects.as_slice(),
        [BootEffect::StartEngine { previous: None }]
    ));
    assert!(matches!(state, BootState::Launching));
    // Further frames while launching change nothing (the answer is owed).
    assert!(step(&mut state, BootEvent::Frame).is_empty());
    assert!(matches!(state, BootState::Launching));
}

#[test]
fn a_started_engine_is_linked_then_resume_answers() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = BootState::Launching;
    let effects = step(&mut state, BootEvent::Started(engine(dir.path())));
    assert!(matches!(effects.as_slice(), [BootEffect::LinkGallery(_)]));
    assert!(matches!(state, BootState::Resuming(_)));
    assert!(step(&mut state, BootEvent::Resumed).is_empty());
    assert!(matches!(state, BootState::Ready(_)));
}

#[test]
fn worker_loss_keeps_the_dead_engine_for_a_joined_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = BootState::Resuming(engine(dir.path()));
    assert!(step(&mut state, BootEvent::Resumed).is_empty());
    assert!(step(&mut state, BootEvent::WorkerLost).is_empty());
    assert!(matches!(state, BootState::Failed(_)));
    let effects = step(&mut state, BootEvent::Restart);
    assert!(matches!(
        effects.as_slice(),
        [BootEffect::StartEngine { previous: Some(_) }]
    ));
    assert!(matches!(state, BootState::Launching));
}

#[test]
fn a_late_start_answer_is_not_admitted_and_is_disposed() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = BootState::Ready(engine(&dir.path().join("ready")));
    let effects = step(&mut state, BootEvent::Started(engine(&dir.path().join("stray"))));
    assert!(effects.is_empty());
    assert!(matches!(state, BootState::Ready(_)));
}

#[test]
fn an_unavailable_engine_restarts_without_a_previous_handle() {
    let mut state = BootState::Unavailable;
    let effects = step(&mut state, BootEvent::Restart);
    assert!(matches!(
        effects.as_slice(),
        [BootEffect::StartEngine { previous: None }]
    ));
    assert!(matches!(state, BootState::Launching));
}

#[test]
fn fixture_mode_never_starts_an_engine() {
    let mut state = BootState::Fixture;
    assert!(step(&mut state, BootEvent::Frame).is_empty());
    assert!(step(&mut state, BootEvent::Frame).is_empty());
    assert!(step(&mut state, BootEvent::Restart).is_empty());
    assert!(matches!(state, BootState::Fixture));
}
