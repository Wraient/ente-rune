//! Decode-cap refusal tests: neighbours refused under their reduced cap fail
//! `CapLimited` (retryable, never terminal), retry at the full per-image cap on
//! selection, and leave `Ready` neighbours alone. Split from `budget_tests`
//! (file-size cap): budget admission and parking live there, cap promotion here.

use super::support::*;
use super::*;
use crate::ViewerProgress;
use crate::slots::{DecodeFailure, FailureDisposition, MAX_SINGLE_IMAGE_BYTES, SlotState};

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
    let SlotState::Failed { message, disposition } = slot_state(&state, 1) else {
        panic!("expected a terminal-looking neighbour failure");
    };
    assert_eq!(message, "image exceeds decode limits");
    assert_eq!(disposition, FailureDisposition::CapLimited);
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
    let SlotState::Failed { message, disposition } = slot_state(&state, 0) else {
        panic!("expected a terminal current failure");
    };
    assert_eq!(message, "image exceeds full-size decode limits");
    assert_eq!(disposition, FailureDisposition::Permanent);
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
        ViewerEffect::CancelFullFile { attempt } if *attempt == c0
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
