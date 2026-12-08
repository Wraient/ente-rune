//! Open/close/timeline-sync tests: restore positions follow files across reorders,
//! empty opens close exactly once (keeping the attempt counter when closed), and a
//! synced dims change finds the moved slot by id.

use super::support::*;
use super::*;
use crate::slots::{DecodeFailure, FailureDisposition, FetchFailure, MAX_ATTEMPTS, SlotState};

#[test]
fn exhausted_cap_limited_current_never_preempts_the_fetching_neighbour() {
    // Probe p8: the current slide refused `CapLimited` with no attempts left
    // must not churn the in-flight neighbour. Before the shared
    // `wants_promotion` predicate, every routine `TimelineUpdated` cancelled
    // and re-requested the neighbour's fetch while admitting nothing for the
    // exhausted current slide.
    let (mut state, fx) = opened(2, 0);
    let mut attempt = fetch_attempt(&fx, 0);
    let mut now = 0.0;
    // Four saturated decodes back the current slide off to `retries == 4`;
    // the fifth decode refuses under the 16 KiB estimate cap: `CapLimited`
    // with all 5 attempts consumed, so no full-cap retry is coming.
    let mut last_fx = Vec::new();
    for round in 0..MAX_ATTEMPTS {
        let fx = step(
            &mut state,
            now,
            ViewerEvent::FetchReady {
                file_id: 0,
                attempt,
                source: ready_source(0),
            },
        );
        let decode = decode_attempt(&fx, 0);
        let result = if round + 1 < MAX_ATTEMPTS {
            Err(DecodeFailure::Rejected("busy".into()))
        } else {
            Err(DecodeFailure::TooLarge)
        };
        let fx = step(
            &mut state,
            now,
            ViewerEvent::Decoded {
                file_id: 0,
                attempt: decode,
                result,
            },
        );
        if round + 1 < MAX_ATTEMPTS {
            let (due, timer) = wake_armed(&fx);
            now = due;
            let fx = step(&mut state, now, ViewerEvent::Wake { timer });
            attempt = fetch_attempt(&fx, 0);
        } else {
            last_fx = fx;
        }
    }
    assert!(
        matches!(
            slot_state(&state, 0),
            SlotState::Failed {
                disposition: FailureDisposition::CapLimited,
                retries,
                ..
            } if retries == MAX_ATTEMPTS
        ),
        "current slide must be exhausted CapLimited: {:?}",
        slot_state(&state, 0)
    );
    // The exhausted slide admits nothing, so the neighbour starts fetching.
    let neighbour_attempt = fetch_attempt(&last_fx, 1);
    // Three routine timeline updates: no cancel, no re-request, same attempt.
    for _ in 0..3 {
        let fx = step(
            &mut state,
            now,
            ViewerEvent::TimelineUpdated {
                items: items(2),
                clear_failed: false,
            },
        );
        assert!(
            fx.iter().all(|e| !matches!(e, ViewerEffect::CancelFullFile { .. })),
            "exhausted current slide must not cancel the neighbour: {fx:?}"
        );
        assert!(
            fx.iter().all(|e| !matches!(e, ViewerEffect::FetchFullFile { .. })),
            "exhausted current slide must not re-request anything: {fx:?}"
        );
    }
    let SlotState::Fetching { attempt: kept, .. } = slot_state(&state, 1) else {
        panic!("neighbour must still be fetching");
    };
    assert_eq!(
        kept, neighbour_attempt,
        "neighbour attempt must be unchanged across routine updates"
    );
}

#[test]
fn selecting_an_unloaded_slide_keeps_the_in_window_decoding_neighbour() {
    // 0 Ready with 1 decoding: two swipes land on unloaded 2 while 1 is still
    // decoding in-window. The running decode keeps its attempt (no
    // `DecodeGeneration`) and the serial admission guard defers 2's fetch
    // until it answers. Fetch preemption is unchanged: a `Fetching`
    // neighbour still yields to the selected slide (see
    // `selecting_a_cap_limited_slide_preempts_the_serial_neighbour`).
    let (mut state, fx) = opened(5, 0);
    let a0 = fetch_attempt(&fx, 0);
    let fx = drive_current_ready(&mut state, 0.0, 0, a0);
    let b0 = fetch_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 1,
            attempt: b0,
            source: ready_source(1),
        },
    );
    let decode_b = decode_attempt(&fx, 1);
    // First swipe lands on the decoding slide itself: no preemption either.
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 1);
    assert!(
        fx.iter().all(|e| !matches!(
            e,
            ViewerEffect::DecodeGeneration(_)
                | ViewerEffect::FetchFullFile { .. }
                | ViewerEffect::CancelFullFile { .. }
        )),
        "landing on the decoding slide retires nothing: {fx:?}"
    );
    // Second swipe lands on unloaded 2 while 1 still decodes in-window.
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 2);
    assert!(
        fx.iter().all(|e| !matches!(
            e,
            ViewerEffect::DecodeGeneration(_)
                | ViewerEffect::FetchFullFile { .. }
                | ViewerEffect::CancelFullFile { .. }
        )),
        "an in-window decode must stay live and defer the new fetch: {fx:?}"
    );
    assert!(
        matches!(slot_state(&state, 1), SlotState::Decoding { attempt, .. } if attempt == decode_b),
        "neighbour decode keeps its attempt"
    );
    // The deferred fetch starts once the decode answers.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode_b,
            result: Ok(fixture_image(64, 64)),
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 2, .. })),
        "the selected slide fetches after the decode lands: {fx:?}"
    );
}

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
    // directional window keeps its handles: 4 entries and 65,536 bytes no
    // matter how long the timeline is. The current slide's fallback always
    // survives.
    let all: Vec<_> = (0..5).map(|id| item_with_thumb(id, 64, 64)).collect();
    let (mut state, _) = open_of(all, 2);
    let open = open_state(&state);
    for id in 0..5 {
        let kept = open.items.iter().any(|it| it.id == id && it.thumb.is_some());
        assert_eq!(kept, [1, 2, 3, 4].contains(&id), "thumb retention for file {id}");
    }
    assert_eq!(retained_thumb_bytes(&state), 4 * 64 * 64 * 4);
    // Moving the window drops the fallen item and keeps the entered one. File 0
    // stays dropped: its thumb died at open (outside the window then) and only
    // a re-sync re-supplies thumbs.
    let _ = step(&mut state, 0.0, ViewerEvent::Next);
    let open = open_state(&state);
    for id in 0..5 {
        let kept = open.items.iter().any(|it| it.id == id && it.thumb.is_some());
        assert_eq!(kept, [2, 3, 4].contains(&id), "thumb retention for file {id}");
    }
    assert_eq!(retained_thumb_bytes(&state), 3 * 64 * 64 * 4);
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
        assert_eq!(kept, [0, 2, 3, 4].contains(&id), "thumb retention for file {id}");
    }
    assert_eq!(retained_thumb_bytes(&state), 4 * 64 * 64 * 4);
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

#[test]
fn timeline_reload_keeps_position_clears_failed_and_closes_when_empty() {
    let (mut state, fx) = opened(3, 1);
    let attempt = fetch_attempt(&fx, 1);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 1,
            attempt,
            failure: FetchFailure::Permanent("gone".into()),
        },
    );
    assert!(matches!(slot_state(&state, 1), SlotState::Failed { .. }));
    // Reload with the same ids: nothing moves, failed current is cleared for retry.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::TimelineUpdated {
            items: items(3),
            clear_failed: true,
        },
    );
    assert_eq!(open_state(&state).index, 1);
    let fetch = fetch_attempt(&fx, 1);
    // The removal below must reset a genuinely zoomed slide: complete the live
    // fetch and decode first, then zoom, so the `Fit` check can actually fail.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 1,
            attempt: fetch,
            source: ready_source(1),
        },
    );
    let decode = decode_attempt(&fx, 1);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(fixture_image(2000, 1000)),
        },
    );
    assert!(matches!(slot_state(&state, 1), SlotState::Ready { .. }));
    let _ = step(&mut state, 0.0, ViewerEvent::ToggleZoom);
    assert!(matches!(open_state(&state).zoom, ZoomState::Zoomed { .. }));
    // Reload without the current file: clamp to the nearest surviving slide, zoom reset.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::TimelineUpdated {
            items: vec![item(0), item(2)],
            clear_failed: false,
        },
    );
    assert_eq!(open_state(&state).index, 1);
    assert!(matches!(open_state(&state).zoom, ZoomState::Fit));
    let _ = fx;
    // Reload to empty closes the viewer.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::TimelineUpdated {
            items: Vec::new(),
            clear_failed: false,
        },
    );
    assert!(!state.is_open());
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Closed { .. })));
}

#[test]
fn open_empty_while_open_closes_with_restore_effects() {
    let (mut state, fx) = opened(2, 1);
    let _ = drive_current_ready(&mut state, 0.0, 1, fetch_attempt(&fx, 1));
    assert!(matches!(slot_state(&state, 1), SlotState::Ready { .. }));
    // An emptied library closes the session like Close: position out, bytes freed.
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
    assert!(!state.is_open());
    assert_eq!(state.reserved_bytes(), 0);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Closed { index: 1, .. })));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
}

#[test]
fn open_empty_items_stays_closed() {
    let mut state = ViewerState::new();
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
    assert!(fx.is_empty() && !state.is_open());
}

#[test]
fn open_clamps_index_and_admits_current_only() {
    let (state, fx) = opened(3, 99);
    let open = open_state(&state);
    assert_eq!(open.index, 2);
    assert_eq!(open.opener_index, 2);
    // Serial admission: exactly one fetch, for the current file.
    let mut fetches = Vec::new();
    for e in &fx {
        if let ViewerEffect::FetchFullFile { file_id, .. } = e {
            fetches.push(*file_id);
        }
    }
    assert_eq!(fetches, vec![2]);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
}

#[test]
fn open_twice_replaces_session_and_supersedes_attempts() {
    let (mut state, fx) = opened(2, 0);
    let first = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        1.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: items(2),
            index: 1,
            viewport: viewport(),
            fullscreen: false,
        },
    );
    let second = fetch_attempt(&fx, 1);
    assert!(second > first);
    // The first session's late answer carries a dead attempt.
    let fx = step(
        &mut state,
        1.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: first,
            source: ready_source(0),
        },
    );
    assert!(!fx.iter().any(|e| matches!(e, ViewerEffect::DecodeFull { .. })));
}
