//! Open/close/timeline-sync tests: restore positions follow files across reorders,
//! empty opens close exactly once (keeping the attempt counter when closed), and a
//! synced dims change finds the moved slot by id.

use super::support::*;
use super::*;
use crate::slots::{FetchFailure, SlotState};

#[test]
fn reorder_remaps_opener_index_by_file_id() {
    let (mut state, _) = opened(3, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 2);
    let _ = fx;
    // Prepend shifts every position; the opener (file 1) must follow its file.
    let reordered = vec![item(9), item(0), item(1), item(2)];
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::TimelineUpdated {
            items: reordered,
            clear_failed: false,
        },
    );
    assert_eq!(open_state(&state).index, 3);
    assert_eq!(open_state(&state).opener_index, 2);
    let _ = fx;
    let fx = step(&mut state, 0.0, ViewerEvent::Close);
    assert!(fx.iter().any(|e| matches!(
        e,
        ViewerEffect::Closed {
            index: 3,
            file_id: 2,
            opener_index: 2
        }
    )));
}
#[test]
fn empty_open_while_fullscreen_emits_one_exit() {
    let (mut state, _) = opened(2, 0);
    let _ = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    assert!(open_state(&state).controls.is_fullscreen());
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: Vec::new(),
            index: 0,
            viewport: viewport(),
            fullscreen: false,
        },
    );
    assert_eq!(
        fx.iter()
            .filter(|e| matches!(e, ViewerEffect::SetFullscreen(false)))
            .count(),
        1
    );
    let exit = fx.iter().position(|e| matches!(e, ViewerEffect::SetFullscreen(false)));
    let restore = fx.iter().position(|e| matches!(e, ViewerEffect::Closed { .. }));
    assert!(matches!((exit, restore), (Some(exit), Some(restore)) if exit < restore));
    assert!(!state.is_open());
}
#[test]
fn empty_open_while_closed_keeps_the_attempt_counter() {
    let (mut state, fx) = opened(1, 0);
    let _ = fetch_attempt(&fx, 0);
    let _ = step(&mut state, 0.0, ViewerEvent::Close);
    // Attempts spent so far: the next session must not reuse number 1.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: Vec::new(),
            index: 0,
            viewport: viewport(),
            fullscreen: false,
        },
    );
    assert!(fx.is_empty());
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: items(1),
            index: 0,
            viewport: viewport(),
            fullscreen: false,
        },
    );
    assert!(fetch_attempt(&fx, 0) > 1);
}
#[test]
fn retry_after_timeline_growth_writes_the_moved_slot() {
    // A Ready neighbour sorts before the current slide; a synced timeline grows the
    // current estimate past budget, `evict_to_fit` swap-removes the neighbour, and
    // admission must find the current slot by id — never by a saved index.
    let (mut state, fx) = open_of(vec![big_item(0, 4000, 2000), item(1)], 0);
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
            result: Ok(fixture_image(4000, 2000)),
        },
    );
    let b0 = fetch_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 1,
            attempt: b0,
            failure: FetchFailure::Transient("flaky".into()),
        },
    );
    let due = wake_due(&fx);
    let _ = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 1);
    // The synced timeline grows the current file; its retry must evict the neighbour
    // and land on the moved slot without panicking.
    let grown = vec![big_item(0, 4000, 2000), big_item(1, 6000, 5000)];
    let fx = step(
        &mut state,
        due + 0.001,
        ViewerEvent::TimelineUpdated {
            items: grown,
            clear_failed: false,
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. }))
    );
    assert!(matches!(
        slot_state(&state, 0),
        SlotState::BudgetSkipped {
            known_bytes: 32_000_000
        }
    ));
    assert_eq!(state.reserved_bytes(), 120_000_000);
}

#[test]
fn refresh_with_clear_failed_retries_a_failed_neighbour_on_next() {
    // The neighbour fails permanently (file gone); a synced reload that restores
    // it with `clear_failed` drops every restored failure, not just the current
    // file's — admission skips `Failed` slots and manual retry only answers the
    // current file, so without this the stale error would survive `Next` with no
    // path that ever clears it.
    let (mut state, fx) = opened(2, 0);
    let a0 = fetch_attempt(&fx, 0);
    let fx = drive_current_ready(&mut state, 0.0, 0, a0);
    let b0 = fetch_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 1,
            attempt: b0,
            failure: FetchFailure::Permanent("gone".into()),
        },
    );
    assert!(matches!(
        slot_state(&state, 1),
        SlotState::Failed {
            disposition: crate::slots::FailureDisposition::Permanent,
            ..
        }
    ));
    let _ = fx;
    // The reload drops the restored failure and re-admits the file at once —
    // no navigation needed to clear it.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::TimelineUpdated {
            items: items(2),
            clear_failed: true,
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. }))
    );
    // Moving onto the restored file continues the fresh fetch instead of showing
    // the old error.
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 1);
    assert!(matches!(slot_state(&state, 1), SlotState::Fetching { .. }));
    let _ = fx;
}

#[test]
fn kind_change_resets_zoom_but_reorder_keeps_it() {
    // Zoom into a photo; reordering around it keeps the zoom, but a sync that
    // turns the same file into a video resets to Fit — the old scale and pan
    // belong to pixels that are gone.
    let (mut state, fx) = open_of(vec![big_item(0, 2000, 2000), item(1)], 0);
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
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(2000, 2000)),
        },
    );
    let _ = step(&mut state, 0.0, ViewerEvent::ToggleZoom);
    assert!(matches!(open_state(&state).zoom, ZoomState::Zoomed { .. }));
    // Reorder keeps the same image current: the zoom survives.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::TimelineUpdated {
            items: vec![item(1), big_item(0, 2000, 2000)],
            clear_failed: false,
        },
    );
    let _ = fx;
    assert_eq!(open_state(&state).index, 1);
    assert!(matches!(open_state(&state).zoom, ZoomState::Zoomed { .. }));
    // Same id, new kind: the zoom resets.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::TimelineUpdated {
            items: vec![item(1), video_item(0)],
            clear_failed: false,
        },
    );
    let _ = fx;
    assert_eq!(open_state(&state).index, 1);
    assert!(matches!(open_state(&state).zoom, ZoomState::Fit));
}

#[test]
fn only_window_thumbnails_are_retained() {
    // The whole timeline arrives with a 64x64 thumb per file, but only the
    // window keeps its handles: 3 entries and 49,152 bytes no matter how long
    // the timeline is. The current slide's fallback always survives.
    let all: Vec<_> = (0..5).map(|id| item_with_thumb(id, 64, 64)).collect();
    let (mut state, _) = open_of(all, 2);
    let open = open_state(&state);
    for id in 0..5 {
        let kept = open.items.iter().any(|it| it.id == id && it.thumb.is_some());
        assert_eq!(kept, [1, 2, 3].contains(&id), "thumb retention for file {id}");
    }
    assert_eq!(retained_thumb_bytes(&state), 3 * 64 * 64 * 4);
    // Moving the window drops the fallen item and keeps the entered one. File 4
    // stays dropped: its thumb died at open (outside the window then) and only
    // a re-sync re-supplies thumbs.
    let _ = step(&mut state, 0.0, ViewerEvent::Next);
    let open = open_state(&state);
    for id in 0..5 {
        let kept = open.items.iter().any(|it| it.id == id && it.thumb.is_some());
        assert_eq!(kept, [2, 3].contains(&id), "thumb retention for file {id}");
    }
    assert_eq!(retained_thumb_bytes(&state), 2 * 64 * 64 * 4);
    // A re-sync that re-supplies every thumb trims again to the window.
    let resupplied: Vec<_> = (0..5).map(|id| item_with_thumb(id, 64, 64)).collect();
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::TimelineUpdated {
            items: resupplied,
            clear_failed: false,
        },
    );
    let open = open_state(&state);
    for id in 0..5 {
        let kept = open.items.iter().any(|it| it.id == id && it.thumb.is_some());
        assert_eq!(kept, [2, 3, 4].contains(&id), "thumb retention for file {id}");
    }
    assert_eq!(retained_thumb_bytes(&state), 3 * 64 * 64 * 4);
}

#[test]
fn removing_a_zoomed_current_resets_the_survivor_to_fit() {
    let (mut state, fx) = opened(2, 0);
    let fetch = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: fetch,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(2000, 1000)),
        },
    );
    let _ = step(&mut state, 0.0, ViewerEvent::ToggleZoom);
    assert!(matches!(open_state(&state).zoom, ZoomState::Zoomed { .. }));
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::TimelineUpdated {
            items: vec![item(1)],
            clear_failed: false,
        },
    );
    assert_eq!(open_state(&state).current_item().id, 1);
    assert!(matches!(open_state(&state).zoom, ZoomState::Fit));
}
