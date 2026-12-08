//! Decode-cap refusal tests: neighbours refused under their reduced cap fail
//! `CapLimited` (retryable, never terminal), retry at the full per-image cap on
//! selection, and leave `Ready` neighbours alone. Split from `budget_tests`
//! (file-size cap): budget admission and parking live there, cap promotion here.
//! The issued-cap accounting test below lives here too: what a decode may
//! allocate is a cap question, not a budget-evict question.

use super::support::*;
use super::*;
use crate::ViewerProgress;
use crate::slots::{DecodeFailure, FailureDisposition, MAX_SINGLE_IMAGE_BYTES, SlotState, VIEWER_CACHE_BYTES};

#[test]
fn neighbour_refused_under_reduced_cap_retries_at_full_cap_when_selected() {
    // The current slide's reservation shrinks the neighbour's decode cap, so a
    // photo that fits the full per-image budget is still refused as a neighbour.
    // The failure is `CapLimited` — shown, retryable, never terminal — and
    // selecting the slide re-admits it at the full cap, where it decodes.
    let (mut state, fx) = opened(2, 0);
    let a0 = fetch_attempt(&fx, 0);
    // The current slide holds 120 MiB, so the neighbour's cap drops to
    // 30,994,944 bytes — well below the full per-image budget. The neighbour's
    // own metadata still claims 64x64 (a stale underestimate), which is what
    // admits it; the measured 36 MiB image only arrives with the decode.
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
    let issued = decode_cap_issued(&fx, 1);
    assert_eq!(issued, 30_994_944, "neighbour cap is the remaining budget");
    let decode = decode_attempt(&fx, 1);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Err(DecodeFailure::TooLarge),
        },
    );
    let SlotState::Failed {
        message,
        disposition,
        retries,
    } = slot_state(&state, 1)
    else {
        panic!("expected a terminal-looking neighbour failure");
    };
    assert_eq!(message, "image exceeds decode limits");
    assert_eq!(disposition, FailureDisposition::CapLimited);
    assert_eq!(retries, 1, "the refusal consumed one attempt");
    // Selecting the slide drops the capped failure back into admission at the
    // full per-image cap, where the same bytes decode.
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 1);
    let b1 = fetch_attempt(&fx, 1);
    assert!(b1 != b0, "re-admission starts a fresh attempt");
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 1,
            attempt: b1,
            source: ready_source(1),
        },
    );
    assert_eq!(decode_cap_issued(&fx, 1), MAX_SINGLE_IMAGE_BYTES);
    let decode = decode_attempt(&fx, 1);
    // 36 MiB: above the 30,994,944-byte neighbour cap that refused it, within
    // the full cap — the same image the neighbour path could never hold.
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(fixture_image(6000, 1500)),
        },
    );
    assert!(
        matches!(slot_state(&state, 1), SlotState::Ready { bytes, .. } if bytes == 36_000_000),
        "promoted decode holds the full 36 MiB"
    );
}

#[test]
fn refused_neighbour_leaves_ready_neighbour_alone() {
    // Current 0 holds 120 MiB, neighbour 1 is Ready small, neighbour 2 decodes
    // under the ~31 MiB remaining cap and is refused. The refusal must park
    // only file 2 as `CapLimited`: file 1 stays Ready with its bytes, and no
    // later event fetches or decodes file 2 before it is selected — a
    // regression that evicted the Ready neighbour on refusal would fail here.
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
            result: Ok(fixture_image(64, 64)),
        },
    );
    assert!(matches!(slot_state(&state, 1), SlotState::Ready { bytes: 16_384, .. }));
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
    assert!(decode_cap_issued(&fx, 2) < MAX_SINGLE_IMAGE_BYTES);
    let decode = decode_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 2,
            attempt: decode,
            result: Err(DecodeFailure::TooLarge),
        },
    );
    assert!(matches!(
        slot_state(&state, 2),
        SlotState::Failed {
            disposition: FailureDisposition::CapLimited,
            ..
        }
    ));
    assert!(
        fx.iter().all(|e| !matches!(
            e,
            ViewerEffect::FetchFullFile { file_id: 2, .. } | ViewerEffect::DecodeFull { file_id: 2, .. }
        )),
        "refusal itself must not re-request the refused neighbour"
    );
    // Unrelated events must not touch file 2 or disturb file 1.
    for event in [ViewerEvent::PointerMoved, ViewerEvent::Resized { viewport: viewport() }] {
        let fx = step(&mut state, 1.0, event);
        assert!(
            fx.iter().all(|e| !matches!(
                e,
                ViewerEffect::FetchFullFile { file_id: 2, .. } | ViewerEffect::DecodeFull { file_id: 2, .. }
            )),
            "refused neighbour must wait for selection"
        );
    }
    assert!(matches!(slot_state(&state, 1), SlotState::Ready { bytes: 16_384, .. }));
    assert!(matches!(
        slot_state(&state, 2),
        SlotState::Failed {
            disposition: FailureDisposition::CapLimited,
            ..
        }
    ));
}

#[test]
fn refusal_at_full_cap_is_terminal_and_never_refetches() {
    // A photo larger than the whole per-image budget fails as the current slide
    // under the full cap: terminal, Retry stays off, and later events never
    // re-request it — an image that cannot fit must not refetch on every input.
    // Unknown dimensions issue the full cap up front, so the refusal is final.
    let anon = ViewerItem {
        id: 0,
        title: "0.jpg".into(),
        creation_time: 0,
        kind: crate::FileKind::Image,
        width: None,
        height: None,
        size_bytes: None,
        thumb: None,
    };
    let (mut state, fx) = open_of(vec![anon], 0);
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
    assert_eq!(decode_cap_issued(&fx, 0), MAX_SINGLE_IMAGE_BYTES);
    let decode = decode_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Err(DecodeFailure::TooLarge),
        },
    );
    assert!(
        fx.iter()
            .all(|e| !matches!(e, ViewerEffect::FetchFullFile { .. } | ViewerEffect::DecodeFull { .. }))
    );
    let SlotState::Failed {
        message,
        disposition,
        retries,
    } = slot_state(&state, 0)
    else {
        panic!("expected a terminal current failure");
    };
    assert_eq!(message, "image exceeds full-size decode limits");
    assert_eq!(disposition, FailureDisposition::Permanent);
    assert_eq!(retries, 1, "the refusal consumed one attempt");
    assert!(matches!(
        open_state(&state).current_progress(),
        Some(ViewerProgress::Failed { retryable: false, .. })
    ));
    for event in [
        ViewerEvent::PointerMoved,
        ViewerEvent::ToggleControls,
        ViewerEvent::Retry,
        ViewerEvent::Resized { viewport: viewport() },
    ] {
        let fx = step(&mut state, 1.0, event);
        assert!(
            fx.iter()
                .all(|e| !matches!(e, ViewerEffect::FetchFullFile { .. } | ViewerEffect::DecodeFull { .. })),
            "terminal refusal must never re-request"
        );
    }
}

#[test]
fn selecting_a_cap_limited_slide_preempts_the_serial_neighbour() {
    // Three slides: 0 Ready, 1 refused `CapLimited`, 2 in flight. Moving onto 1
    // cancels the neighbour fetch and re-admits 1 at the full cap at once — the
    // visible slide goes first, like a due backoff.
    let (mut state, fx) = opened(3, 0);
    let a0 = fetch_attempt(&fx, 0);
    // The current slide holds 120 MiB, so the neighbour's cap drops to
    // 30,994,944 bytes; the neighbour's 64x64 metadata (a stale underestimate)
    // is what admits it.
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
            result: Err(DecodeFailure::TooLarge),
        },
    );
    assert!(matches!(
        slot_state(&state, 1),
        SlotState::Failed {
            disposition: FailureDisposition::CapLimited,
            ..
        }
    ));
    // Admission continues to 2 while the current slide is settled.
    let c0 = fetch_attempt(&fx, 2);
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 1);
    assert!(fx.iter().any(|e| matches!(
        e,
        ViewerEffect::CancelFullFile { attempt, .. } if *attempt == c0
    )));
    let b1 = fetch_attempt(&fx, 1);
    assert!(b1 != b0, "selection starts a fresh attempt");
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 1,
            attempt: b1,
            source: ready_source(1),
        },
    );
    assert_eq!(decode_cap_issued(&fx, 1), MAX_SINGLE_IMAGE_BYTES);
    let decode = decode_attempt(&fx, 1);
    // 36 MiB: above the 30,994,944-byte neighbour cap that refused it, within
    // the full cap — the same image the neighbour path could never hold.
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(fixture_image(6000, 1500)),
        },
    );
    assert!(
        matches!(slot_state(&state, 1), SlotState::Ready { bytes, .. } if bytes == 36_000_000),
        "promoted decode holds the full 36 MiB"
    );
}

#[test]
fn stale_current_estimate_refuses_once_then_retries_at_the_full_cap() {
    // The current slide's metadata claims 64x64, so its decode issues the
    // 16 KiB estimate — but the real image is 36 MiB. The estimate-cap refusal
    // fails `CapLimited` and retries at the full 128 MiB cap in the same step,
    // where the same image decodes: one wasted fetch, never a terminal error
    // for a photo that fits, and never a refusal loop.
    let (mut state, fx) = opened(1, 0);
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
    assert_eq!(decode_cap_issued(&fx, 0), 16_384);
    let decode = decode_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Err(DecodeFailure::TooLarge),
        },
    );
    // The refusal promotes the current slide into a full-cap fetch at once.
    let a1 = fetch_attempt(&fx, 0);
    assert!(a1 != a0, "the retry starts a fresh attempt");
    assert_eq!(state.reserved_bytes(), MAX_SINGLE_IMAGE_BYTES);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt: a1,
            source: ready_source(0),
        },
    );
    assert_eq!(decode_cap_issued(&fx, 0), MAX_SINGLE_IMAGE_BYTES);
    let decode = decode_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(6000, 1500)),
        },
    );
    assert!(
        matches!(slot_state(&state, 0), SlotState::Ready { bytes, .. } if bytes == 36_000_000),
        "promoted retry holds the full 36 MiB"
    );
    assert!(
        fx.iter()
            .all(|e| !matches!(e, ViewerEffect::FetchFullFile { .. } | ViewerEffect::DecodeFull { .. })),
        "a settled current slide requests nothing more: {fx:?}"
    );
}

#[test]
fn swiping_onto_a_fetching_slide_keeps_the_cached_neighbour() {
    // Five accurate 48 MiB slides against the 144 MiB budget. Open at 1, let
    // 0/1/2 load, then Next and Next again before slide 3's fetch finishes:
    // decoding slide 3 reserves its 48 MiB estimate beside slide 2's cached 48
    // MiB, so slide 2 stays Ready instead of being evicted and re-fetched.
    let all = vec![
        big_item(0, 4000, 3000),
        big_item(1, 4000, 3000),
        big_item(2, 4000, 3000),
        big_item(3, 4000, 3000),
        big_item(4, 4000, 3000),
    ];
    let (mut state, fx) = open_of(all, 1);
    let mut peak = 0;
    track_peak(&mut peak, &state);
    // Current first, then forward bias: 1, 2, 0. Each completion's effects
    // admit the next slide.
    let a1 = fetch_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 1,
            attempt: a1,
            source: ready_source(1),
        },
    );
    track_peak(&mut peak, &state);
    let d1 = decode_attempt(&fx, 1);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: d1,
            result: Ok(fixture_image(4000, 3000)),
        },
    );
    track_peak(&mut peak, &state);
    let a2 = fetch_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 2,
            attempt: a2,
            source: ready_source(2),
        },
    );
    track_peak(&mut peak, &state);
    let d2 = decode_attempt(&fx, 2);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 2,
            attempt: d2,
            result: Ok(fixture_image(4000, 3000)),
        },
    );
    track_peak(&mut peak, &state);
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
    track_peak(&mut peak, &state);
    let d0 = decode_attempt(&fx, 0);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: d0,
            result: Ok(fixture_image(4000, 3000)),
        },
    );
    track_peak(&mut peak, &state);
    assert!(matches!(
        slot_state(&state, 1),
        SlotState::Ready { bytes: 48_000_000, .. }
    ));
    assert!(matches!(
        slot_state(&state, 2),
        SlotState::Ready { bytes: 48_000_000, .. }
    ));
    assert!(matches!(
        slot_state(&state, 0),
        SlotState::Ready { bytes: 48_000_000, .. }
    ));
    assert_eq!(state.reserved_bytes(), 144_000_000);
    // First swipe: slide 0 drops out of the window, slide 3 starts fetching.
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    track_peak(&mut peak, &state);
    assert_eq!(open_state(&state).index, 2);
    let a3 = fetch_attempt(&fx, 3);
    // Second swipe before slide 3's fetch finishes: slide 1 drops, slide 3 is
    // now the current slide while still fetching.
    let _ = step(&mut state, 0.0, ViewerEvent::Next);
    track_peak(&mut peak, &state);
    assert_eq!(open_state(&state).index, 3);
    // Slide 3 decodes at its 48 MiB estimate beside slide 2's cached 48 MiB —
    // slide 2 stays Ready instead of parking for a 128 MiB reservation.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 3,
            attempt: a3,
            source: ready_source(3),
        },
    );
    track_peak(&mut peak, &state);
    assert_eq!(decode_cap_issued(&fx, 3), 48_000_000);
    assert!(matches!(
        slot_state(&state, 2),
        SlotState::Ready { bytes: 48_000_000, .. }
    ));
    assert_eq!(state.reserved_bytes(), 96_000_000);
    let d3 = decode_attempt(&fx, 3);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 3,
            attempt: d3,
            result: Ok(fixture_image(4000, 3000)),
        },
    );
    track_peak(&mut peak, &state);
    assert!(matches!(
        slot_state(&state, 3),
        SlotState::Ready { bytes: 48_000_000, .. }
    ));
    assert!(
        fx.iter().all(|e| !matches!(
            e,
            ViewerEffect::FetchFullFile { file_id: 2, .. } | ViewerEffect::DecodeFull { file_id: 2, .. }
        )),
        "cached slide 2 must not re-fetch: {fx:?}"
    );
    assert!(peak <= VIEWER_CACHE_BYTES, "peak {peak} exceeded the budget");
}

/// Drives file 0 to silence with a decode policy, answering every fetch and
/// decode it requests and firing every armed wake: returns completed fetches,
/// the final slot state, and the peak reservation. Anything still requesting
/// work after `limit` events is looping, not progressing.
fn drive_to_silence(
    items: Vec<ViewerItem>,
    policy: &dyn Fn(usize, usize) -> Result<DecodedImage, DecodeFailure>,
    limit: usize,
) -> (usize, SlotState, usize) {
    let (mut state, mut fx) = open_of(items, 0);
    let mut now = 0.0;
    let mut fetches = 0;
    let mut decodes = 0;
    let mut peak = 0;
    for _ in 0..limit {
        track_peak(&mut peak, &state);
        let mut next = None;
        let mut wake = None;
        for e in &fx {
            match e {
                ViewerEffect::FetchFullFile { file_id: 0, attempt } => {
                    next = Some(ViewerEvent::FetchReady {
                        file_id: 0,
                        attempt: *attempt,
                        source: ready_source(0),
                    });
                }
                ViewerEffect::DecodeFull {
                    file_id: 0,
                    attempt,
                    max_bytes,
                    ..
                } => {
                    decodes += 1;
                    next = Some(ViewerEvent::Decoded {
                        file_id: 0,
                        attempt: *attempt,
                        result: policy(decodes, *max_bytes),
                    });
                }
                ViewerEffect::WakeAt { deadline, timer } => wake = Some((*deadline, *timer)),
                _ => {}
            }
        }
        if matches!(next, Some(ViewerEvent::FetchReady { .. })) {
            fetches += 1;
        }
        let ev = match (next, wake) {
            (Some(ev), _) => ev,
            (None, Some((d, t))) => {
                now = d;
                ViewerEvent::Wake { timer: t }
            }
            (None, None) => break,
        };
        fx = step(&mut state, now, ev);
    }
    (fetches, slot_state(&state, 0), peak)
}

#[test]
fn saturated_decode_terminates_after_the_retry_cap() {
    let (fetches, state, _) = drive_to_silence(
        vec![big_item(0, 4000, 3000)],
        &|_, _| Err(DecodeFailure::Rejected("busy".into())),
        1000,
    );
    assert!(
        matches!(state, SlotState::Failed { .. }),
        "saturation must terminate: {state:?}"
    );
    assert!(fetches <= 5, "at most one fetch per attempt, got {fetches}");
}

#[test]
fn saturated_decode_with_a_stale_estimate_terminates() {
    // Real image 36 MiB, metadata says 64x64: refused under the estimate cap,
    // saturated at the full cap. Every cycle must consume an attempt — a
    // promotion that resets the retry count loops here forever instead. The
    // estimate refusal is attempt 1 (`CapLimited`, promoted); the four
    // transient rejections at the full cap consume attempts 2-5, so exactly
    // five fetches end in `Failed{Retryable, retries: 5}`: saturation is a
    // counted failure, never a retry-free input.
    let (fetches, state, _) = drive_to_silence(
        vec![item(0)],
        &|_, cap| {
            if cap < 36_000_000 {
                Err(DecodeFailure::TooLarge)
            } else {
                Err(DecodeFailure::Rejected("busy".into()))
            }
        },
        1000,
    );
    assert_eq!(fetches, 5, "one fetch per attempt, got {fetches}");
    assert!(
        matches!(
            state,
            SlotState::Failed {
                disposition: FailureDisposition::Retryable,
                retries: 5,
                ..
            }
        ),
        "stale estimate plus saturation must exhaust the retry cap: {state:?}"
    );
}

#[test]
fn oversize_estimate_never_exceeds_the_budget() {
    // 10000x10000 estimates 400 MiB, clamped to the 128 MiB per-image cap; the
    // reservation still fits the window budget while the refusal lands.
    let (fetches, state, peak) = drive_to_silence(
        vec![
            big_item(0, 10000, 10000),
            big_item(1, 4000, 3000),
            big_item(2, 4000, 3000),
        ],
        &|_, _| Err(DecodeFailure::TooLarge),
        100,
    );
    assert!(
        matches!(state, SlotState::Failed { .. }),
        "oversize must refuse terminally: {state:?}"
    );
    assert_eq!(fetches, 1);
    assert!(peak <= VIEWER_CACHE_BYTES, "peak {peak} exceeded the budget");
}

#[test]
fn fixture_decode_with_known_dims_reserves_the_estimate() {
    // Moved from `budget_tests` (file-size cap): the issued decode cap is a
    // cap question, not a budget-evict question.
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
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(64, 64)),
        },
    );
    let mid = decode_attempt(&fx, 1);
    // Moving on while the neighbour still decodes keeps it live: the selected
    // slide waits for the serial lane instead of retiring the running decode.
    let fx = step(&mut state, 0.0, ViewerEvent::Prev);
    assert!(
        fx.iter()
            .all(|e| !matches!(e, ViewerEffect::DecodeFull { .. } | ViewerEffect::DecodeGeneration(_))),
        "the running neighbour decode stays live and defers the new slide: {fx:?}"
    );
    assert!(matches!(slot_state(&state, 1), SlotState::Decoding { .. }));
    // Once the decode lands, the selected slide decodes at its own estimate;
    // the decoded current stays `Ready` with its measured bytes.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: mid,
            result: Ok(fixture_image(64, 64)),
        },
    );
    assert_eq!(decode_cap_issued(&fx, 2), 16_384);
    assert!(matches!(slot_state(&state, 0), SlotState::Ready { bytes: 16_384, .. }));
}
