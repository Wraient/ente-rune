//! Viewer transition tests: lifecycle, navigation, stale replies, retries, and budgets.

use super::support::*;
use super::*;
use crate::keymap::ViewerKey;
use crate::slots::{DecodeFailure, DownloadProgress, FetchFailure, SlotState};

#[test]
fn closed_ignores_everything_but_open() {
    let mut state = ViewerState::new();
    assert!(!state.is_open());
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert!(fx.is_empty() && !state.is_open());
    let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(plain(ViewerKey::Escape)));
    assert!(fx.is_empty() && !state.is_open());
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: 1,
            result: Err(DecodeFailure::Rejected("busy".into())),
        },
    );
    assert!(fx.is_empty() && !state.is_open());
}

#[test]
fn next_and_prev_move_and_reset_zoom() {
    // A large photo so the Z preset (min(1, 3x fit)) actually zooms.
    let (mut state, fx) = open_of(vec![big_item(0, 3000, 4000), item(1), item(2)], 0);
    let first = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: first,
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
            result: Ok(fixture_image(3000, 4000)),
        },
    );
    // Zoom in, then move: the new slide starts at Fit.
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleZoom);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    assert!(matches!(open_state(&state).zoom, ZoomState::Zoomed { .. }));
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 1);
    assert!(!fx.is_empty());
    assert!(matches!(open_state(&state).zoom, ZoomState::Fit));

    let fx = step(&mut state, 0.0, ViewerEvent::Prev);
    assert_eq!(open_state(&state).index, 0);
    assert!(!fx.is_empty());
}

#[test]
fn ends_wrap_on_three_or_more_and_clamp_below() {
    // PhotoSwipe loops with 3+ slides (ente sets no `loop` override); shorter lists clamp.
    let (mut state, _) = opened(3, 2);
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 0);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 0, .. }))
    );
    let fx = step(&mut state, 0.0, ViewerEvent::Prev);
    assert_eq!(open_state(&state).index, 2);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 2, .. }))
    );

    let (mut state, _) = opened(2, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert!(fx.is_empty());
    assert_eq!(open_state(&state).index, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::Prev);
    assert_eq!(open_state(&state).index, 0);
    assert!(!fx.is_empty());
    let fx = step(&mut state, 0.0, ViewerEvent::Prev);
    assert!(fx.is_empty());
    assert_eq!(open_state(&state).index, 0);
}

#[test]
fn close_returns_gallery_position_and_frees_bytes() {
    let (mut state, _) = opened(4, 2);
    assert!(state.reserved_bytes() > 0);
    let fx = step(&mut state, 0.0, ViewerEvent::Close);
    assert_eq!(state.reserved_bytes(), 0);
    assert!(!state.is_open());
    let mut saw_closed = false;
    for e in &fx {
        if let ViewerEffect::Closed {
            index,
            file_id,
            opener_index,
        } = e
        {
            assert_eq!((*index, *file_id, *opener_index), (2, 2, 2));
            saw_closed = true;
        }
    }
    assert!(saw_closed);
    // Further completions for the closed session change nothing.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 2,
            attempt: 1,
            source: ready_source(2),
        },
    );
    assert!(fx.is_empty());
}

#[test]
fn close_from_fullscreen_leaves_fullscreen_first() {
    let (mut state, _) = opened(2, 0);
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::SetFullscreen(true))));
    let fx = step(&mut state, 0.0, ViewerEvent::Close);
    let exit = fx.iter().position(|e| matches!(e, ViewerEffect::SetFullscreen(false)));
    let restore = fx.iter().position(|e| matches!(e, ViewerEffect::Closed { .. }));
    assert!(matches!((exit, restore), (Some(exit), Some(restore)) if exit < restore));
    assert!(!state.is_open());
}

#[test]
fn replacing_fullscreen_with_fullscreen_keeps_the_window() {
    // The window is already fullscreen; replacing the session with a fullscreen
    // one must emit no exit (and no enter), or the window flashes out while the
    // new session still expects fullscreen.
    let (mut state, _) = opened(2, 0);
    let _ = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    assert!(open_state(&state).controls.is_fullscreen());
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: items(2),
            index: 1,
            viewport: viewport(),
            fullscreen: true,
        },
    );
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::SetFullscreen(_))));
    assert!(open_state(&state).controls.is_fullscreen());
    assert_eq!(open_state(&state).index, 1);
}

#[test]
fn replacing_fullscreen_with_windowed_still_exits() {
    // The replacement session decides: a windowed replacement of a fullscreen
    // session still exits fullscreen exactly once.
    let (mut state, _) = opened(2, 0);
    let _ = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: items(2),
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
    assert!(!open_state(&state).controls.is_fullscreen());
}

#[test]
fn stale_fetch_and_decode_answers_change_nothing() {
    let (mut state, fx) = opened(2, 0);
    let live = fetch_attempt(&fx, 0);
    // Wrong attempt on every completion kind: no effects, slot keeps waiting.
    let before = slot_state(&state, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchProgress {
            file_id: 0,
            attempt: live + 100,
            progress: DownloadProgress::Downloading {
                loaded: 10,
                total: Some(100),
            },
        },
    );
    assert!(fx.is_empty());
    assert_eq!(slot_state(&state, 0), before, "stale progress must not touch the slot");
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: live + 100,
            source: ready_source(0),
        },
    );
    assert!(fx.is_empty());
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt: live + 100,
            failure: FetchFailure::Transient("boom".into()),
        },
    );
    assert!(fx.is_empty());
    assert!(matches!(slot_state(&state, 0), SlotState::Fetching { .. }));
    // Live progress passes through as a rebuild for the current slide.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchProgress {
            file_id: 0,
            attempt: live,
            progress: DownloadProgress::Downloading {
                loaded: 10,
                total: Some(100),
            },
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    // Completing a decode for a file with no slot is ignored too.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 99,
            attempt: live,
            result: Ok(fixture_image(64, 64)),
        },
    );
    assert!(fx.is_empty());
    // A stale decode twin against the live decoding slot changes nothing either.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: live,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    assert!(matches!(slot_state(&state, 0), SlotState::Decoding { .. }));
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode + 1000,
            result: Ok(fixture_image(64, 64)),
        },
    );
    assert!(fx.is_empty());
    assert!(matches!(slot_state(&state, 0), SlotState::Decoding { .. }));
}

#[test]
fn navigate_supersedes_in_flight_and_late_answers_die() {
    let (mut state, fx) = opened(3, 0);
    let first = fetch_attempt(&fx, 0);
    // The swipe cancels the old fetch and admits the new current slide first.
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::CancelFullFile { attempt } if *attempt == first))
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. }))
    );
    // The superseded fetch's late answer finds no slot: nothing happens, no retry spent.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt: first,
            failure: FetchFailure::Transient("late".into()),
        },
    );
    assert!(fx.is_empty());
    // Coming back re-requests from scratch with the retry count untouched by the cancel.
    let fx = step(&mut state, 0.0, ViewerEvent::Prev);
    let again = fetch_attempt(&fx, 0);
    assert!(again > first);
    assert!(matches!(slot_state(&state, 0), SlotState::Fetching { retries: 0, .. }));
}

#[test]
fn transient_failures_back_off_bounded_then_retry() {
    // Five attempts total: the 5th failure (retries == 4) fails terminally.
    let (mut state, fx) = opened(1, 0);
    let mut attempt = fetch_attempt(&fx, 0);
    let mut now = 0.0;
    for expected_retries in 1..=4u8 {
        let fx = step(
            &mut state,
            now,
            ViewerEvent::FetchFailed {
                file_id: 0,
                attempt,
                failure: FetchFailure::Transient("flaky".into()),
            },
        );
        assert!(!fx.iter().any(|e| matches!(e, ViewerEffect::FetchFullFile { .. })));
        assert!(has_wake_at(&fx));
        // Entering Backoff repaints: the progress view must drop the stale percentage.
        assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
        let (due, timer) = wake_armed(&fx);
        now = due + 0.001;
        let fx = step(&mut state, now, ViewerEvent::Wake { timer });
        attempt = fetch_attempt(&fx, 0);
        match slot_state(&state, 0) {
            SlotState::Fetching { retries, .. } => assert_eq!(retries, expected_retries),
            other => panic!("expected re-fetch, got {other:?}"),
        }
    }
    // The fifth attempt's failure is terminal but retryable.
    let fx = step(
        &mut state,
        now,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt,
            failure: FetchFailure::Transient("flaky".into()),
        },
    );
    match slot_state(&state, 0) {
        SlotState::Failed { disposition, .. } => {
            assert_eq!(disposition, crate::slots::FailureDisposition::Retryable);
        }
        other => panic!("expected terminal failure, got {other:?}"),
    }
    assert!(!has_wake_at(&fx), "a terminal failure arms no timer");
    // Manual retry is a fresh intent: admission restarts the count.
    let fx = step(&mut state, now, ViewerEvent::Retry);
    assert!(matches!(slot_state(&state, 0), SlotState::Fetching { .. }));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::FetchFullFile { .. })));
}

#[test]
fn a_source_failure_shows_retry_and_retry_refetches() {
    let (mut state, _fx) = opened(2, 0);
    // A failure for another slide changes nothing: the status belongs to the current one.
    assert!(step(&mut state, 0.0, ViewerEvent::SourceFailed { file_id: 1 }).is_empty());
    let fx = step(&mut state, 0.0, ViewerEvent::SourceFailed { file_id: 0 });
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    assert_eq!(
        open_state(&state).current_progress(),
        Some(crate::ViewerProgress::Failed {
            message: "the full file could not be downloaded".into(),
            retryable: true,
        })
    );
    // The toolbar Retry resets the failed slot and re-admits the current file; the host
    // turns that FetchFullFile into the source machine's retry.
    let fx = step(&mut state, 0.0, ViewerEvent::Retry);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 0, .. }))
    );
    assert!(matches!(slot_state(&state, 0), SlotState::Fetching { .. }));
}

#[test]
fn permanent_failures_are_terminal_and_retry_is_ignored() {
    let (mut state, fx) = opened(1, 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt,
            failure: FetchFailure::Permanent("gone".into()),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    match slot_state(&state, 0) {
        SlotState::Failed { disposition, .. } => {
            assert_eq!(disposition, crate::slots::FailureDisposition::Permanent);
        }
        other => panic!("expected permanent failure, got {other:?}"),
    }
    let fx = step(&mut state, 0.0, ViewerEvent::Retry);
    assert!(fx.is_empty(), "permanent failure must ignore Retry");
    assert!(matches!(slot_state(&state, 0), SlotState::Failed { .. }));
}

#[test]
fn decoder_saturation_counts_toward_the_retry_cap() {
    // Every decode failure consumes a retry, including saturation (`Rejected`):
    // a retry-free failure would re-fetch and rebuild every backoff forever
    // without ever failing. Five straight rejections fail `Retryable`.
    let (mut state, fx) = opened(1, 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt,
            source: ready_source(0),
        },
    );
    let mut decode = decode_attempt(&fx, 0);
    let mut now = 0.0;
    for round in 0..5 {
        let fx = step(
            &mut state,
            now,
            ViewerEvent::Decoded {
                file_id: 0,
                attempt: decode,
                result: Err(DecodeFailure::Rejected("busy".into())),
            },
        );
        if round < 4 {
            assert!(has_wake_at(&fx));
            match slot_state(&state, 0) {
                SlotState::Backoff { retries, .. } => assert_eq!(retries, round + 1),
                other => panic!("expected backoff at retries {}, got {other:?}", round + 1),
            }
            let (due, timer) = wake_armed(&fx);
            now = due + 0.001;
            let fx = step(&mut state, now, ViewerEvent::Wake { timer });
            let fetch = fetch_attempt(&fx, 0);
            let fx = step(
                &mut state,
                now,
                ViewerEvent::FetchReady {
                    file_id: 0,
                    attempt: fetch,
                    source: ready_source(0),
                },
            );
            decode = decode_attempt(&fx, 0);
        } else {
            assert!(matches!(
                slot_state(&state, 0),
                SlotState::Failed {
                    disposition: crate::slots::FailureDisposition::Retryable,
                    ..
                }
            ));
        }
    }
}

#[test]
fn malformed_and_oversize_bytes_fail_permanent() {
    // Decrypted bytes that are not a supported image fail terminal: re-fetching
    // would return the same bytes, so Retry stays off (navigation fetches afresh).
    let (mut state, fx) = opened(1, 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt,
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
            result: Err(DecodeFailure::Malformed("bad".into())),
        },
    );
    assert!(matches!(
        slot_state(&state, 0),
        SlotState::Failed {
            disposition: crate::slots::FailureDisposition::Permanent,
            ..
        }
    ));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    let fx = step(&mut state, 0.0, ViewerEvent::Retry);
    assert!(fx.is_empty(), "permanent decode failure must ignore Retry");

    let (mut state, fx) = opened(1, 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    let huge = image_bytes(6000, 6000);
    assert!(huge.pixels.len() > crate::slots::MAX_SINGLE_IMAGE_BYTES);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(DecodedImage { rgba: huge, exif: None }),
        },
    );
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::PaintFull { .. })));
    assert!(matches!(
        slot_state(&state, 0),
        SlotState::Failed {
            disposition: crate::slots::FailureDisposition::Permanent,
            ..
        }
    ));
}

#[test]
fn ready_paints_current_and_prefetches_neighbours_serially() {
    let (mut state, fx) = opened(3, 1);
    let cur = fetch_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 1,
            attempt: cur,
            source: ready_source(1),
        },
    );
    let decode = decode_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(fixture_image(64, 64)),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
    // Exactly one neighbour fetch follows the current slide's decode: the next
    // slide first (forward bias, matching the official forward-heavy preload).
    let mut neighbours = Vec::new();
    for e in &fx {
        if let ViewerEffect::FetchFullFile { file_id, .. } = e {
            neighbours.push(*file_id);
        }
    }
    assert_eq!(neighbours, vec![2]);
    assert!(matches!(slot_state(&state, 1), SlotState::Ready { .. }));
}

#[test]
fn window_wraps_around_list_ends() {
    // Neighbours wrap like navigation does (PhotoSwipe `getLoopedIndex`).
    let (state, _) = opened(3, 0);
    assert_eq!(open_state(&state).window_ids(), vec![2, 0, 1]);
    let (state, _) = opened(3, 2);
    assert_eq!(open_state(&state).window_ids(), vec![1, 2, 0]);
    // Short lists wrap to the only other slide instead of staying empty.
    let (state, _) = opened(2, 0);
    assert_eq!(open_state(&state).window_ids(), vec![1, 0]);
    let (state, _) = opened(1, 0);
    assert_eq!(open_state(&state).window_ids(), vec![0]);
    // The wrapped neighbour prefetches serially after current and next: open at 0,
    // settle 0 and 1, and the fetch for 2 (behind the start) follows.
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
    let b1 = fetch_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 1,
            attempt: b1,
            source: ready_source(1),
        },
    );
    let decode = decode_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(fixture_image(64, 64)),
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 2, .. }))
    );
}

#[test]
fn non_image_items_never_enter_the_window() {
    let all = vec![item(0), video_item(1), item(2)];
    let (state, _) = open_of(all, 0);
    let open = open_state(&state);
    assert_eq!(open.window_ids(), vec![2, 0]);
    assert!(open.current_progress().is_some());
    // The current slide is a video: no progress, no zoom, no fetch.
    let (mut state, fx) = open_of(vec![item(0), video_item(1), item(2)], 1);
    assert!(
        fx.iter()
            .all(|e| !matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. }))
    );
    assert!(open_state(&state).current_progress().is_none());
    assert!(!open_state(&state).is_zoomable());
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleZoom);
    assert!(fx.is_empty());
}

#[test]
fn signed_out_closes_like_close() {
    let (mut state, _) = opened(2, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::SignedOut);
    assert!(!state.is_open());
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Closed { index: 1, .. })));
}

#[test]
fn fixture_source_decodes_without_fetch() {
    let mut state = ViewerState::new();
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Open {
            source: Source::Fixture,
            items: items(2),
            index: 0,
            viewport: viewport(),
            fullscreen: false,
        },
    );
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::FetchFullFile { .. })));
    let (id, decode) = sole_decode(&fx);
    assert_eq!(id, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(64, 64)),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
}

#[test]
fn stale_answers_change_nothing() {
    use super::support::*;
    let (mut state, fx) = opened(1, 0);
    let old_fetch = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: old_fetch,
            source: ready_source(0),
        },
    );
    let old_decode = decode_attempt(&fx, 0);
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
    let new_fetch = fetch_attempt(&fx, 0);
    assert!(old_fetch < new_fetch);
    let before = slot_state(&state, 0);
    for event in [
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: old_fetch,
            source: ready_source(0),
        },
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt: old_fetch,
            failure: FetchFailure::Transient("old".into()),
        },
        ViewerEvent::FetchProgress {
            file_id: 0,
            attempt: old_fetch,
            progress: crate::DownloadProgress::Decrypting,
        },
    ] {
        assert!(step(&mut state, 0.0, event).is_empty());
        assert_eq!(slot_state(&state, 0), before);
    }
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: new_fetch,
            source: ready_source(0),
        },
    );
    let new_decode = decode_attempt(&fx, 0);
    assert!(old_decode < new_decode);
    let before = slot_state(&state, 0);
    assert!(
        step(
            &mut state,
            0.0,
            ViewerEvent::Decoded {
                file_id: 0,
                attempt: old_decode,
                result: Ok(fixture_image(64, 64)),
            }
        )
        .is_empty()
    );
    assert_eq!(slot_state(&state, 0), before);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: new_decode,
            result: Ok(fixture_image(64, 64)),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
    assert!(matches!(slot_state(&state, 0), SlotState::Ready { bytes: 16_384, .. }));
}
