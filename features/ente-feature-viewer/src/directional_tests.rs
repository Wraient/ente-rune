//! Directional prefetch window tests (slice 3c-2b, issue #58): travel mirroring,
//! admission order, short-list wrap/dedupe, video skipping, and behind-side eviction.
//!
//! Split from `machine_tests` and `budget_tests` by capability (file-size cap).

use super::support::*;
use super::*;
use crate::FileKind;
use crate::VIEWER_CACHE_BYTES;
use crate::slots::{FetchFailure, SlotState};

#[test]
fn travel_direction_mirrors_the_prefetch_window() {
    // PhotoSwipe `preload: [1, 2]`: current, two in travel direction, one behind.
    let (mut state, _) = opened(5, 0);
    assert_eq!(open_state(&state).window_ids(), vec![4, 0, 1, 2]);
    let _ = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).window_ids(), vec![0, 1, 2, 3]);
    let _ = step(&mut state, 0.0, ViewerEvent::Prev);
    assert_eq!(open_state(&state).window_ids(), vec![1, 0, 4, 3]);
    // Wrapping the other way mirrors too: Prev from 0 lands on 4, behind is 0.
    let _ = step(&mut state, 0.0, ViewerEvent::Prev);
    assert_eq!(open_state(&state).window_ids(), vec![0, 4, 3, 2]);
    // A clamped press at a short-list end records no direction: no move, no reload.
    let (mut state, _) = opened(2, 1);
    assert_eq!(open_state(&state).window_ids(), vec![0, 1]);
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert!(fx.is_empty(), "a clamped press does no work: {fx:?}");
    assert_eq!(open_state(&state).window_ids(), vec![0, 1]);
}

#[test]
fn directional_window_skips_videos_and_dedupes_short_lists() {
    let items = vec![item(0), video_item(1), item(2), item(3)];
    let (state, _) = open_of(items, 0);
    // Behind wraps to 3; ahead looks past the video to 2, then 3 dedupes with behind.
    assert_eq!(open_state(&state).window_ids(), vec![3, 0, 2]);
    let (state, _) = opened(1, 0);
    assert_eq!(open_state(&state).window_ids(), vec![0]);
}

#[test]
fn prefetch_admits_two_ahead_before_one_behind() {
    // Forward: settling 0, then 1, then 2 admits 4 (behind) last.
    let (mut state, fx) = opened(5, 0);
    assert_eq!(open_state(&state).window_ids(), vec![4, 0, 1, 2]);
    let a0 = fetch_attempt(&fx, 0);
    let fx = drive_current_ready(&mut state, 0.0, 0, a0);
    let b1 = fetch_attempt(&fx, 1);
    let fx = drive_current_ready(&mut state, 0.0, 1, b1);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 2, .. })),
        "the second ahead admits before the behind slide: {fx:?}"
    );
    let c2 = fetch_attempt(&fx, 2);
    let fx = drive_current_ready(&mut state, 0.0, 2, c2);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 4, .. })),
        "the behind slide admits last: {fx:?}"
    );
    // Backward mirror on a fresh session: Prev wraps 0 to 4; settling 4, then
    // 3, then 2 admits 0 (now behind) last.
    let (mut state, _) = opened(5, 0);
    let fx = step(&mut state, 0.0, ViewerEvent::Prev);
    assert_eq!(open_state(&state).window_ids(), vec![0, 4, 3, 2]);
    let d4 = fetch_attempt(&fx, 4);
    let fx = drive_current_ready(&mut state, 0.0, 4, d4);
    let e3 = fetch_attempt(&fx, 3);
    let fx = drive_current_ready(&mut state, 0.0, 3, e3);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 2, .. })),
        "backward travel admits ahead before behind: {fx:?}"
    );
    let f2 = fetch_attempt(&fx, 2);
    let fx = drive_current_ready(&mut state, 0.0, 2, f2);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 0, .. })),
        "the behind slide admits last going backward too: {fx:?}"
    );
}

#[test]
fn eviction_tie_evicts_the_behind_side_first_going_backward() {
    // Mirror of the forward tie in `budget_tests`: B holds 120 MiB ahead and C
    // holds 30 MiB behind, both one slide from the current slide A.
    // Re-admitting A overflows the budget by one neighbour, and the tie must
    // evict the behind slide (C) — backward admission is behind-biased, so the
    // behind slide is the one a swipe lands on last.
    let items = || vec![big_item(0, 512, 512), big_item(1, 512, 512), big_item(2, 512, 512)];
    let (mut state, _) = open_of(items(), 2);
    // Prev moves to 1 travelling backward; the in-flight fetch for 2 is preempted.
    let fx = step(&mut state, 0.0, ViewerEvent::Prev);
    let a1 = fetch_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 1,
            attempt: a1,
            failure: FetchFailure::Permanent("gone".into()),
        },
    );
    let b0 = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: b0,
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
            result: Ok(fixture_image(6000, 5000)),
        },
    );
    let c2 = fetch_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 2,
            attempt: c2,
            source: ready_source(2),
        },
    );
    let decode = decode_attempt(&fx, 2);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 2,
            attempt: decode,
            result: Ok(fixture_image(3000, 2500)),
        },
    );
    assert_eq!(state.reserved_bytes(), 150_000_000);
    // Clearing A's failure re-admits it over budget: exactly one neighbour
    // parks, and it must be the behind one.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::TimelineUpdated {
            items: items(),
            clear_failed: true,
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. }))
    );
    assert!(
        matches!(
            slot_state(&state, 2),
            SlotState::BudgetSkipped {
                known_bytes: 30_000_000
            }
        ),
        "the behind neighbour parks first"
    );
    assert!(matches!(
        slot_state(&state, 0),
        SlotState::Ready { bytes: 120_000_000, .. }
    ));
    assert!(state.reserved_bytes() <= VIEWER_CACHE_BYTES);
}

#[test]
fn unknown_dimension_neighbours_preload_beside_a_typical_current() {
    // The engine hands the viewer items with no dimensions (gallery items
    // carry none), so every slide here is unknown-dimension: reserving the
    // 128 MiB worst case per neighbour left only 16 MiB of headroom beside
    // any current slide and prefetch never fired. A 3000x2000 current
    // (24 MB decoded, beyond that phantom headroom) must still admit its
    // ahead neighbour, and a later unknown-dimension current decode must
    // not evict the ready neighbour it decoded beside.
    fn anon(id: i64) -> ViewerItem {
        ViewerItem {
            id,
            title: format!("{id}.jpg"),
            creation_time: 0,
            kind: FileKind::Image,
            width: None,
            height: None,
            size_bytes: None,
            thumb: None,
        }
    }
    let (mut state, fx) = open_of(vec![anon(0), anon(1), anon(2), anon(3), anon(4)], 0);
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
    let d0 = decode_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: d0,
            result: Ok(fixture_image(3000, 2000)),
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. })),
        "the ahead neighbour preloads beside a 24 MB current: {fx:?}"
    );
    // Settle the neighbour ready, admit the next slide, arrive on it, and
    // decode it as current: the ready neighbour behind stays ready.
    let b1 = fetch_attempt(&fx, 1);
    let fx = drive_current_ready(&mut state, 0.0, 1, b1);
    let c2 = fetch_attempt(&fx, 2);
    let _ = step(&mut state, 0.0, ViewerEvent::Next);
    let _ = step(&mut state, 0.0, ViewerEvent::Next);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 2,
            attempt: c2,
            source: ready_source(2),
        },
    );
    assert_eq!(
        decode_cap_issued(&fx, 2),
        crate::slots::MAX_SINGLE_IMAGE_BYTES,
        "an unknown-dimension current issues the full per-image cap"
    );
    assert!(
        matches!(slot_state(&state, 1), SlotState::Ready { .. }),
        "issuing the current decode evicts no ready neighbour for a phantom reservation"
    );
    assert!(state.reserved_bytes() <= VIEWER_CACHE_BYTES);
}
