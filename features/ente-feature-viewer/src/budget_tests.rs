//! Budget tests for the viewer: admission reserves estimates, decoded bytes are real,
//! and growth on decode evicts neighbours instead of exceeding the bound.

use super::support::*;
use super::*;
use crate::VIEWER_CACHE_BYTES;
use crate::slots::{FetchFailure, SlotState};
use crate::{FileKind, ViewerItem};

#[test]
fn budget_never_exceeded_and_current_preempts_neighbours() {
    // Three 96 MiB slides against the 144 MiB budget: only the current fits.
    let all = vec![
        big_item(0, 6000, 4000),
        big_item(1, 6000, 4000),
        big_item(2, 6000, 4000),
    ];
    let (mut state, fx) = open_of(all, 0);
    let a0 = fetch_attempt(&fx, 0);
    assert!(state.reserved_bytes() <= VIEWER_CACHE_BYTES);
    // The current slide decodes at its real 96 MiB; the neighbour stays out.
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
            result: Ok(fixture_image(6000, 4000)),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
    assert!(state.reserved_bytes() <= VIEWER_CACHE_BYTES);
    assert!(open_state(&state).slots.iter().all(|s| s.file_id != 1));
    for effect in fx {
        if let ViewerEffect::PaintFull { pixels, image } = effect {
            pixels.set(image.width, image.height, image.pixels);
        }
    }
    // Moving onto the unfetched slide evicts the old current to fit it.
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. }))
    );
    // The eviction itself rebuilds — on top of the navigation rebuild — so the
    // view drops its clone of the evicted pixels.
    let rebuilds = fx.iter().filter(|e| matches!(e, ViewerEffect::Rebuild)).count();
    assert!(rebuilds >= 2, "eviction must contribute a rebuild, got {rebuilds}");
    assert!(matches!(
        slot_state(&state, 0),
        SlotState::BudgetSkipped {
            known_bytes: 96_000_000
        }
    ));
    let old = open_state(&state).slots.iter().find(|s| s.file_id == 0);
    assert!(old.is_some_and(|s| s.pixels.size() == (0, 0)));
    assert!(state.reserved_bytes() <= VIEWER_CACHE_BYTES);
}

#[test]
fn underestimate_growth_evicts_neighbour_and_parks_measured() {
    // Stale metadata underestimates every file (1 MiB estimates): A decodes 100 MiB,
    // B and C decode 30 MiB each. C's decode overflows the budget, so the Ready
    // neighbour B is evicted — and parks with its measured 30 MiB instead of leaving,
    // so no later admission refetches it into another overflow.
    let (mut state, fx) = open_of(
        vec![big_item(0, 512, 512), big_item(1, 512, 512), big_item(2, 512, 512)],
        0,
    );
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
            result: Ok(fixture_image(5000, 5000)),
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. }))
    );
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
    let decode = decode_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(fixture_image(3000, 2500)),
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 2, .. }))
    );
    let c0 = fetch_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 2,
            attempt: c0,
            source: ready_source(2),
        },
    );
    let decode = decode_attempt(&fx, 2);
    // The issued cap accounts for A and B. Inject a non-conforming success
    // beyond that cap to exercise defensive settlement; a real runner returns
    // TooLarge before allocating these bytes.
    assert_eq!(decode_cap_issued(&fx, 2), 150_994_944 - 100_000_000 - 30_000_000);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 2,
            attempt: decode,
            result: Ok(fixture_image(3000, 2500)),
        },
    );
    // Current A and decoded C keep their bytes; B parks with its measured 30 MiB.
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
    assert!(matches!(
        slot_state(&state, 1),
        SlotState::BudgetSkipped {
            known_bytes: 30_000_000
        }
    ));
    assert_eq!(state.reserved_bytes(), 100_000_000 + 30_000_000);
    // No Wake or retry re-admits the parked neighbour: no refetch, no cycle.
    let fx = step(&mut state, 1.0, ViewerEvent::Wake { timer: 999 });
    assert!(fx.is_empty());
    assert!(matches!(
        slot_state(&state, 1),
        SlotState::BudgetSkipped {
            known_bytes: 30_000_000
        }
    ));
    // Forcing reconciliation with an unchanged snapshot must not refetch the
    // parked image either: admission sees it still does not fit and leaves it.
    let fx = step(
        &mut state,
        1.0,
        ViewerEvent::TimelineUpdated {
            items: vec![big_item(0, 512, 512), big_item(1, 512, 512), big_item(2, 512, 512)],
            clear_failed: false,
        },
    );
    assert!(
        fx.iter()
            .all(|e| !matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. })),
        "parked neighbour must not refetch on reconcile: {fx:?}"
    );
    assert!(matches!(
        slot_state(&state, 1),
        SlotState::BudgetSkipped {
            known_bytes: 30_000_000
        }
    ));
}

#[test]
fn infeasible_neighbour_backoff_arms_no_timer() {
    // A holds 100 MiB decoded (stale dims said 1 MiB). B backs off with a 48 MiB
    // estimate that still fits, so its timer arms — then C fills the budget and
    // B's 48 MiB no longer fits. From then on B's due must not arm a wake that
    // would fire at once for nothing; the machine stays quiet until budget frees.
    let (mut state, fx) = open_of(
        vec![big_item(0, 512, 512), big_item(1, 3000, 2000), big_item(2, 512, 512)],
        0,
    );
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
            result: Ok(fixture_image(5000, 5000)),
        },
    );
    let b0 = fetch_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 1,
            attempt: b0,
            failure: FetchFailure::Transient("full".into()),
        },
    );
    // C admits in the same step (the current slide is settled), so B's wake stays
    // disarmed while C flies; serial admission admits only one request at a time.
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::WakeAt { .. })));
    let c0 = fetch_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 2,
            attempt: c0,
            source: ready_source(2),
        },
    );
    let decode = decode_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 2,
            attempt: decode,
            result: Ok(fixture_image(3000, 2500)),
        },
    );
    assert!(
        open_state(&state).next_wake().is_none(),
        "an infeasible retry arms nothing"
    );
    assert!(fx.iter().all(|e| !matches!(e, ViewerEffect::WakeAt { .. })));
    assert!(matches!(slot_state(&state, 1), SlotState::Backoff { .. }));
    // A stray wake for the retired timer changes nothing.
    let fx = step(&mut state, 1.0, ViewerEvent::Wake { timer: 999 });
    assert!(fx.is_empty());
}
#[test]
fn oversize_decode_parks_without_evicting_neighbours() {
    // A holds 120 MiB and B holds 29 MiB (both Ready); C decodes 120 MiB actual
    // against a 1 MiB estimate. C cannot fit beside A alone, so it parks
    // immediately with its measured bytes and B keeps its cached pixels instead
    // of being evicted for nothing.
    let (mut state, fx) = open_of(
        vec![big_item(0, 6000, 5000), big_item(1, 512, 512), big_item(2, 512, 512)],
        0,
    );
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
            result: Ok(fixture_image(6000, 5000)),
        },
    );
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
    let decode = decode_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(fixture_image(5000, 1450)),
        },
    );
    let c0 = fetch_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 2,
            attempt: c0,
            source: ready_source(2),
        },
    );
    let decode = decode_attempt(&fx, 2);
    // Deliberate contract violation, asserted as such: a conforming decoder
    // refuses this 120 MiB image under the 1,994,944-byte issued cap
    // (`TooLarge`). The success is injected anyway to prove the machine parks
    // an overshooting result gracefully instead of overflowing.
    assert_eq!(decode_cap_issued(&fx, 2), 1_994_944);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 2,
            attempt: decode,
            result: Ok(fixture_image(6000, 5000)),
        },
    );
    assert!(matches!(
        slot_state(&state, 2),
        SlotState::BudgetSkipped {
            known_bytes: 120_000_000
        }
    ));
    assert!(matches!(slot_state(&state, 1), SlotState::Ready { .. }));
    assert_eq!(state.reserved_bytes(), 149_000_000);
    assert!(state.reserved_bytes() <= VIEWER_CACHE_BYTES);
    assert!(fx.is_empty(), "a parked decode emits nothing");
}
#[test]
fn unknown_dims_reserve_the_worst_case() {
    // No dimensions on file: admission reserves the 128 MiB maximum so the books
    // bound reality while the bytes fly; a 100 MiB decode fits inside it.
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
    let (mut state, fx) = open_of(vec![anon(0), anon(1)], 0);
    assert_eq!(state.reserved_bytes(), 128 * 1024 * 1024);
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
            result: Ok(fixture_image(5000, 5000)),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
    assert_eq!(state.reserved_bytes(), 100_000_000);
    // The neighbour cannot join while the grown current fills the budget.
    assert!(open_state(&state).slots.iter().all(|s| s.file_id != 1));
    // Moving on evicts the grown slide and admits the next one.
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 1, .. }))
    );
    assert!(state.reserved_bytes() <= VIEWER_CACHE_BYTES);
}

#[test]
fn evicted_neighbour_parks_measured_instead_of_refetch_looping() {
    // Stale dims: every item estimates 1 MiB, but B decodes 100 MiB and A/C decode
    // 30 MiB each. Admission is serial and forward-biased (current, next, previous),
    // so C decodes last; its decode would overflow the budget and evict a neighbour.
    // The evicted Ready neighbour must park with its measured bytes — not leave and
    // refetch, which would evict B and cycle forever without any navigation.
    let (mut state, fx) = open_of(
        vec![big_item(0, 512, 512), big_item(1, 512, 512), big_item(2, 512, 512)],
        1,
    );
    // Current B first.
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
    let decode = decode_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(fixture_image(5000, 5000)),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
    // Forward bias admits C (the next slide) before A (the wrapped previous).
    let c0 = fetch_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 2,
            attempt: c0,
            source: ready_source(2),
        },
    );
    let decode = decode_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 2,
            attempt: decode,
            result: Ok(fixture_image(3000, 2500)),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
    // Simulate PR-2 painting C, so the parked handle really holds bytes.
    let ViewerState::Open(open) = &mut state else {
        panic!("viewer is not open");
    };
    let slot = open
        .slots
        .iter()
        .find(|s| s.file_id == 2)
        .unwrap_or_else(|| panic!("no slot for file 2"));
    assert_eq!(slot.pixels.size(), (0, 0));
    slot.pixels.set(3000, 2500, vec![9; 30_000_000]);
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
            result: Ok(fixture_image(3000, 2500)),
        },
    );
    // A's decode overflows the budget, so C (farthest Ready neighbour) parks with
    // its measured 30 MiB and releases its pixels; A paints and stays Ready.
    // The park rebuilds even though the decoded slide is not current: the view
    // must drop its clone of C's pixels.
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
    assert!(
        fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)),
        "parking a decoded neighbour must rebuild: {fx:?}"
    );
    assert!(matches!(
        slot_state(&state, 2),
        SlotState::BudgetSkipped {
            known_bytes: 30_000_000
        }
    ));
    assert_eq!(
        open_state(&state)
            .slots
            .iter()
            .find(|s| s.file_id == 2)
            .map(|s| s.pixels.size()),
        Some((0, 0))
    );
    assert_eq!(state.reserved_bytes(), 100_000_000 + 30_000_000);
    // No Wake or retry re-admits the parked neighbour: no refetch, no cycle.
    let fx = step(&mut state, 1.0, ViewerEvent::Wake { timer: 999 });
    assert!(fx.is_empty());
    assert!(matches!(
        slot_state(&state, 2),
        SlotState::BudgetSkipped {
            known_bytes: 30_000_000
        }
    ));
}

#[test]
fn neighbour_decode_cap_tracks_remaining_budget() {
    // A holds 100 MiB decoded (stale 1 MiB estimate); B's decode must fit in what
    // is left after A's reservation, so its cap is the remainder of the budget —
    // the current slide always keeps the full per-image budget for itself.
    let (mut state, fx) = open_of(vec![big_item(0, 512, 512), big_item(1, 512, 512)], 0);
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
            result: Ok(fixture_image(5000, 5000)),
        },
    );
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
    let mut capped = None;
    for e in &fx {
        if let ViewerEffect::DecodeFull {
            file_id: 1, max_bytes, ..
        } = e
        {
            capped = Some(*max_bytes);
        }
    }
    assert_eq!(capped, Some(150_994_944 - 100_000_000));
}

#[test]
fn current_decode_with_known_dims_reserves_the_estimate() {
    // Accurate 48 MiB metadata on every slide: decoding the current slide
    // issues and reserves the 48 MiB estimate — never the 128 MiB worst case —
    // so the cached neighbours survive the decode instead of being evicted for
    // headroom the image will not use.
    let all = vec![
        big_item(0, 4000, 3000),
        big_item(1, 4000, 3000),
        big_item(2, 4000, 3000),
    ];
    let (mut state, fx) = open_of(all, 0);
    assert_eq!(state.reserved_bytes(), 48_000_000);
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
    assert_eq!(decode_cap_issued(&fx, 0), 48_000_000);
    assert_eq!(state.reserved_bytes(), 48_000_000);
    let decode = decode_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(4000, 3000)),
        },
    );
    assert!(matches!(
        slot_state(&state, 0),
        SlotState::Ready { bytes: 48_000_000, .. }
    ));
    let fetch = fetch_attempt(&fx, 1);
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
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(fixture_image(4000, 3000)),
        },
    );
    // Both slides hold their real bytes and the third starts fetching: nothing
    // parked, nothing re-fetched.
    assert!(matches!(
        slot_state(&state, 0),
        SlotState::Ready { bytes: 48_000_000, .. }
    ));
    assert!(matches!(
        slot_state(&state, 1),
        SlotState::Ready { bytes: 48_000_000, .. }
    ));
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 2, .. }))
    );
    assert_eq!(state.reserved_bytes(), 144_000_000);
}

#[test]
fn fixture_decode_with_known_dims_reserves_the_estimate() {
    let mut state = ViewerState::new();
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Open {
            source: Source::Fixture,
            items: items(3),
            index: 0,
            viewport: viewport(),
            fullscreen: false,
        },
    );
    assert_eq!(state.reserved_bytes(), 16_384);
    let decode = decode_attempt(&fx, 0);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(64, 64)),
        },
    );
    // Moving on admits the next slide at its own estimate; the decoded current
    // parks with its measured bytes only if it truly does not fit.
    let fx = step(&mut state, 0.0, ViewerEvent::Prev);
    assert_eq!(decode_cap_issued(&fx, 2), 16_384);
    assert!(matches!(slot_state(&state, 0), SlotState::Ready { bytes: 16_384, .. }));
}

#[test]
fn preemption_keeps_the_neighbours_failure_count() {
    let (mut state, fx) = opened(3, 0);
    let fetch = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt: fetch,
            failure: FetchFailure::Transient("offline".into()),
        },
    );
    let (due, timer) = wake_armed(&fx);
    let fx = step(&mut state, due, ViewerEvent::Wake { timer });
    let fetch = fetch_attempt(&fx, 0);
    let fx = step(&mut state, due, ViewerEvent::Next);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::CancelFullFile { attempt } if *attempt == fetch))
    );
    assert!(matches!(slot_state(&state, 0), SlotState::Backoff { retries: 1, .. }));
    let fx = step(&mut state, due, ViewerEvent::Prev);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 0, .. }))
    );
    assert!(matches!(slot_state(&state, 0), SlotState::Fetching { retries: 1, .. }));
}

#[test]
fn eviction_tie_evicts_the_previous_neighbour_first() {
    // B holds 120 MiB and C holds 30 MiB, both one slide from the current
    // slide A: equidistant eviction candidates. Re-admitting A overflows the
    // budget by one neighbour, and the tie must evict the previous neighbour
    // (C) — admission is forward-biased, so the next slide (B) is the one a
    // swipe lands on and stays cached.
    let items = || vec![big_item(0, 512, 512), big_item(1, 512, 512), big_item(2, 512, 512)];
    let (mut state, fx) = open_of(items(), 0);
    let a0 = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchFailed {
            file_id: 0,
            attempt: a0,
            failure: FetchFailure::Permanent("gone".into()),
        },
    );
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
    let decode = decode_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(fixture_image(6000, 5000)),
        },
    );
    let c0 = fetch_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 2,
            attempt: c0,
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
    // parks, and it must be the previous one.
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
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 0, .. }))
    );
    assert!(
        matches!(
            slot_state(&state, 2),
            SlotState::BudgetSkipped {
                known_bytes: 30_000_000
            }
        ),
        "the previous neighbour parks first"
    );
    assert!(matches!(
        slot_state(&state, 1),
        SlotState::Ready { bytes: 120_000_000, .. }
    ));
    assert!(state.reserved_bytes() <= VIEWER_CACHE_BYTES);
}
