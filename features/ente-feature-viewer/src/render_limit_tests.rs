//! Render-capability refusal tests: a decode the GPU atlas cannot place
//! (a side past Rune's texture limit) fails terminally with no PaintFull,
//! keeping the grid thumbnail behind the message. Split from
//! `decode_cap_tests` (file-size cap): what the renderer can place is a
//! paint-boundary question, not a decode-budget one.

use super::support::*;
use super::*;
use crate::slots::{FailureDisposition, SlotState};

#[test]
fn over_axis_decode_fails_terminal_without_painting() {
    // Rune's atlas never places a side past `max_side` (8192 before first
    // paint): a 9000x1000 image (36 MiB, inside the byte budget) decodes fine
    // but is unpaintable. It fails terminally with no PaintFull; the grid
    // thumbnail stays behind the message, and manual retry stays ignored.
    let (mut state, fx) = open_of(vec![item_with_thumb(0, 192, 120)], 0);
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
            result: Ok(fixture_image(9000, 1000)),
        },
    );
    assert!(
        fx.iter().all(|e| !matches!(e, ViewerEffect::PaintFull { .. })),
        "unpaintable pixels must never paint: {fx:?}"
    );
    let SlotState::Failed {
        message,
        disposition,
        retries,
    } = slot_state(&state, 0)
    else {
        panic!("expected a terminal render-limit failure");
    };
    assert_eq!(message, "image exceeds the render size limit");
    assert_eq!(disposition, FailureDisposition::Permanent);
    assert_eq!(retries, 1, "the refusal consumed one attempt");
    assert!(
        open_state(&state).current_item().thumb.is_some(),
        "thumb stays behind the message"
    );
    assert!(
        fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)),
        "message must paint: {fx:?}"
    );
    let _ = step(&mut state, 0.0, ViewerEvent::Retry);
    assert!(
        matches!(slot_state(&state, 0), SlotState::Failed { .. }),
        "terminal failure ignores manual retry"
    );
}
