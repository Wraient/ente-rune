//! Wake and fullscreen tests: the single armed timer, its id, auto-hide, and the
//! platform fullscreen reports that drive them.

use super::support::*;
use super::*;
use crate::Viewport;
use crate::slots::{FetchFailure, SlotState};

#[test]
fn wake_preserves_the_deadline_until_it_fires() {
    let (mut state, fx) = opened(2, 0);
    let a0 = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt: a0,
            failure: FetchFailure::Transient("a".into()),
        },
    );
    let (due, timer) = wake_armed(&fx);
    // An early live Wake is consumed and re-armed for the same deadline under a
    // fresh id (the old id goes stale); no fetch runs before the due time.
    let fx = step(&mut state, due - 1.0, ViewerEvent::Wake { timer });
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::FetchFullFile { .. })));
    let (due2, timer2) = wake_armed(&fx);
    assert_eq!(due2, due);
    assert!(timer2 != timer);
    // The consumed id is stale now: sending it again is silent, even past due.
    let fx = step(&mut state, due + 0.001, ViewerEvent::Wake { timer });
    assert!(fx.is_empty());
    // Past the deadline the live Wake re-fetches and the timer goes quiet while flying.
    let fx = step(&mut state, due + 0.001, ViewerEvent::Wake { timer: timer2 });
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::FetchFullFile { .. })));
    assert!(!has_wake_at(&fx));
}
#[test]
fn expired_neighbour_backoff_does_not_loop_or_starve_hide() {
    // Neighbour A backs off with an expired due while current B backs off further
    // out: repeated Wakes must stay silent (no re-arm loop), and a fullscreen hide
    // must still arm instead of the dead neighbour deadline.
    let (mut state, fx) = opened(2, 0);
    let a0 = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt: a0,
            failure: FetchFailure::Transient("a".into()),
        },
    );
    let (_, timer_a) = wake_armed(&fx);
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 1,
            attempt: fetch_attempt(&fx, 1),
            failure: FetchFailure::Transient("b".into()),
        },
    );
    // The in-flight fetch cleared the arming, so the fresh backoff re-arms the
    // same deadline under a new id; the old id goes stale.
    let (due_b, timer_b) = wake_armed(&fx);
    assert!((due_b - 0.05).abs() < 1e-9);
    assert!(timer_b != timer_a);
    let fx = step(&mut state, 0.06, ViewerEvent::Wake { timer: timer_b });
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::WakeAt { .. })));
    let b1 = fetch_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.06,
        ViewerEvent::FetchFailed {
            file_id: 1,
            attempt: b1,
            failure: FetchFailure::Transient("b".into()),
        },
    );
    // Only the current slide's live retry arms now; the dead neighbour due is out.
    let (due, timer) = wake_armed(&fx);
    assert!((due - 0.16).abs() < 1e-9, "live retry due, got {due}");
    // Each consumed wake re-arms the same still-future deadline under a fresh id —
    // no fetch, no new work — so repeated wakes cannot multiply timers or refire
    // at once. (Only `next_wake` dues re-arm, and only on change; see `emit_timer`.)
    let mut timer = timer;
    for at in [0.07, 0.08] {
        let fx = step(&mut state, at, ViewerEvent::Wake { timer });
        assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::FetchFullFile { .. })));
        let (due2, timer2) = wake_armed(&fx);
        assert!((due2 - 0.16).abs() < 1e-9);
        assert!(timer2 != timer);
        timer = timer2;
    }
    // The dead neighbour deadline never arms again: only the current slide's retry
    // and the fullscreen hide can.
    let fx = step(&mut state, 0.09, ViewerEvent::ToggleFullscreen);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::SetFullscreen(true))));
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::WakeAt { .. })));
    assert_eq!(open_state(&state).next_wake(), Some(0.16));
}
#[test]
fn resize_after_the_deadline_keeps_the_armed_timer() {
    // The retry deadline passes while no Wake is in flight; a resize in between
    // must keep the armed id (not disarm it), so the live Wake still admits.
    let (mut state, fx) = opened(1, 0);
    let a0 = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt: a0,
            failure: FetchFailure::Transient("a".into()),
        },
    );
    let (due, timer) = wake_armed(&fx);
    let fx = step(
        &mut state,
        due + 1.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(800.0, 600.0),
        },
    );
    assert!(
        fx.iter().all(|e| !matches!(e, ViewerEffect::WakeAt { .. })),
        "same deadline stays armed"
    );
    assert_eq!(open_state(&state).next_wake(), Some(due));
    let fx = step(&mut state, due + 1.0, ViewerEvent::Wake { timer });
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 0, .. }))
    );
}
#[test]
fn moving_to_a_backed_off_slide_preempts_the_in_flight_neighbour() {
    // C flies while B backs off (current A is settled); moving onto B before its
    // retry is due must keep B's timer armed, and at the due the Wake cancels C
    // and retries B instead of waiting for C to finish.
    let (mut state, fx) = opened(3, 0);
    let a0 = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: a0,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(64, 64)),
        },
    );
    let b0 = fetch_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 1,
            attempt: b0,
            failure: FetchFailure::Transient("b".into()),
        },
    );
    // B backed off; C admits next since the current slide is settled.
    let _c0 = fetch_attempt(&fx, 2);
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 1);
    // C survives the move (the new current needs nothing yet) and keeps flying.
    assert!(matches!(slot_state(&state, 2), SlotState::Fetching { .. }));
    // B's retry arms across the move (serial admission does not erase it).
    let (due_b, timer_b) = wake_armed(&fx);
    assert!(open_state(&state).next_wake().is_some());
    // At B's due, the Wake cancels C and retries B instead of waiting for C.
    let fx = step(&mut state, due_b + 0.001, ViewerEvent::Wake { timer: timer_b });
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::CancelFullFile { .. })));
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. }))
    );
}

#[test]
fn pointer_move_after_the_due_keeps_the_retry_armed() {
    // Fullscreen hide armed (deadline 3.0); the current photo fails at t=2.9 so its
    // retry is due at 2.95, ahead of the hide. A pointer move lands at t=3.5 — after
    // the due but before the queued wake fires. The move re-arms the hide yet must
    // keep the already-armed retry id (not disarm it as already-past), so the late
    // wake still admits the fetch instead of stalling until the next user input.
    let (mut state, fx) = opened(1, 0);
    let a0 = fetch_attempt(&fx, 0);
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::SetFullscreen(true))));
    let fx = step(
        &mut state,
        2.9,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt: a0,
            failure: FetchFailure::Transient("a".into()),
        },
    );
    let (due, timer) = wake_armed(&fx);
    assert!((due - 2.95).abs() < 1e-9, "retry due ahead of the hide, got {due}");
    let fx = step(&mut state, 3.5, ViewerEvent::PointerMoved);
    assert!(
        fx.iter().all(|e| !matches!(e, ViewerEffect::WakeAt { .. })),
        "armed retry keeps its id across the control change"
    );
    assert_eq!(open_state(&state).next_wake(), Some(due));
    let fx = step(&mut state, 3.6, ViewerEvent::Wake { timer });
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 0, .. })),
        "late wake admits the due retry: {fx:?}"
    );
}

#[test]
fn hiding_controls_cancels_the_pending_hide() {
    // Fullscreen auto-hide armed; H hides the controls before it fires. The step
    // cancels the orphaned timer by id, and nothing stays armed.
    let (mut state, _) = opened(1, 0);
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    let (_, timer) = wake_armed(&fx);
    let fx = step(&mut state, 1.0, ViewerEvent::ToggleControls);
    assert!(!open_state(&state).controls.is_visible());
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::CancelWake { timer: t } if *t == timer)),
        "orphaned hide must be cancelled: {fx:?}"
    );
    assert_eq!(open_state(&state).next_wake(), None);
}

#[test]
fn close_cancels_the_pending_retry() {
    // The current slide backs off with its retry armed; closing drops the
    // session and the timer with it instead of firing one last stale wake into
    // a closed viewer.
    let (mut state, fx) = opened(1, 0);
    let a0 = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt: a0,
            failure: FetchFailure::Transient("flaky".into()),
        },
    );
    let (_, timer) = wake_armed(&fx);
    let fx = step(&mut state, 0.0, ViewerEvent::Close);
    assert!(!state.is_open());
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::CancelWake { timer: t } if *t == timer)),
        "orphaned retry must be cancelled: {fx:?}"
    );
}

#[test]
fn platform_fullscreen_report_is_followed_without_toggle() {
    let (mut state, _) = opened(1, 0);
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::SetFullscreen(true))));
    assert!(open_state(&state).controls.is_fullscreen());
    // The OS leaves fullscreen behind our back: follow the report, never toggle back.
    let fx = step(
        &mut state,
        1.0,
        ViewerEvent::WindowFullscreenChanged { fullscreen: false },
    );
    assert!(!open_state(&state).controls.is_fullscreen());
    assert!(open_state(&state).controls.is_visible());
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::SetFullscreen(_))));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    // A matching report changes nothing.
    let fx = step(
        &mut state,
        2.0,
        ViewerEvent::WindowFullscreenChanged { fullscreen: false },
    );
    assert!(fx.is_empty());
    // Entering from the platform arms the auto-hide without a toggle.
    let fx = step(
        &mut state,
        3.0,
        ViewerEvent::WindowFullscreenChanged { fullscreen: true },
    );
    assert!(open_state(&state).controls.is_fullscreen());
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::SetFullscreen(_))));
    assert!(has_wake_at(&fx));
}

#[test]
fn opening_while_fullscreen_starts_fullscreen_without_toggling() {
    let mut state = ViewerState::new();
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: items(2),
            index: 0,
            viewport: viewport(),
            fullscreen: true,
        },
    );
    assert!(open_state(&state).controls.is_fullscreen());
    // No toggle: the window is already there, and the first frame uses fullscreen geometry.
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::SetFullscreen(_))));
    assert!(has_wake_at(&fx));
}
