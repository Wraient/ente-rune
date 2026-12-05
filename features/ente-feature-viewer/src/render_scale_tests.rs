//! Render-scale tests: a decode that fits the byte budget but exceeds the
//! atlas side limit is resampled to fit (box filter, aspect preserved) before
//! Ready, so the slide paints instead of blanking (stopgap for issue #57; the
//! decode lane will deliver fittable pixels itself).

use super::support::*;
use super::*;
use crate::reconcile::downscale_to_limit;
use crate::slots::{FailureDisposition, SlotState};

#[test]
fn downscale_to_limit_keeps_small_images_untouched() {
    let rgba = ente_media::Rgba {
        width: 64,
        height: 64,
        pixels: vec![0xAA; 64 * 64 * 4],
    };
    let out = downscale_to_limit(rgba, 8192);
    assert_eq!((out.width, out.height), (64, 64));
    assert_eq!(out.pixels.len(), 64 * 64 * 4);
    assert_eq!(out.pixels.capacity(), out.pixels.len(), "no retained slack");
}

#[test]
fn downscale_averages_covered_rects_exactly() {
    let rgba: Vec<u8> = (0..16u8).flat_map(|v| [v, v, v, 255]).collect();
    let image = ente_media::Rgba {
        width: 4,
        height: 4,
        pixels: rgba,
    };
    let out = downscale_to_limit(image, 2);
    assert_eq!((out.width, out.height), (2, 2));
    assert_eq!(out.pixels.capacity(), out.pixels.len(), "no retained slack");
    let at = |x: usize, y: usize| out.pixels[(y * 2 + x) * 4];
    assert_eq!((at(0, 0), at(1, 0), at(0, 1), at(1, 1)), (2, 4, 10, 12));
    assert!(out.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
}

/// Alternating single-pixel stripes must average out, never survive as pure
/// black/white: 18-wide stripes down to 8 cover 2-3 source pixels each, so
/// every output pixel lands on 85, 127 or 170 — never 0 or 255.
#[test]
fn downscale_blurs_away_subpixel_stripes() {
    let rgba: Vec<u8> = (0..10u32)
        .flat_map(|_| {
            (0..18u32).flat_map(|x| {
                let v = if x % 2 == 0 { 0 } else { 255 };
                [v, v, v, 255]
            })
        })
        .collect();
    let image = ente_media::Rgba {
        width: 18,
        height: 10,
        pixels: rgba,
    };
    let out = downscale_to_limit(image, 8);
    assert_eq!((out.width, out.height), (8, 4));
    let reds: Vec<u8> = out.pixels.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
    assert!(
        reds.iter().all(|&v| v == 85 || v == 127 || v == 170),
        "stripes must average, not survive: {reds:?}"
    );
    assert!(reds.contains(&85) && reds.contains(&170));
}

#[test]
fn over_limit_decode_emits_resample_instead_of_ready() {
    // A 9000x1000 image (36 MiB, inside the byte budget) is unpaintable at
    // native size, so the machine emits a Resample effect instead of Ready:
    // the slot stays Decoding, nothing paints. The host answers with
    // fittable pixels through the normal Decoded path; a stale answer dies
    // silent like any other superseded completion.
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
    let mut resampled = None;
    for e in &fx {
        if let ViewerEffect::Resample {
            file_id,
            attempt,
            decoded: image,
            max_side,
        } = e
        {
            resampled = Some((*file_id, *attempt, image.rgba.width, image.rgba.height, *max_side));
        }
    }
    let Some((file_id, attempt, w, h, limit)) = resampled else {
        panic!("expected a Resample effect, got: {fx:?}");
    };
    assert_eq!((file_id, attempt), (0, decode));
    assert_eq!((w, h), (9000, 1000), "host receives the native pixels");
    assert_eq!(limit, rune::image::pixels::max_side());
    assert!(
        fx.iter().all(|e| !matches!(e, ViewerEffect::PaintFull { .. })),
        "nothing paints before the host answers: {fx:?}"
    );
    assert!(
        matches!(slot_state(&state, 0), SlotState::Decoding { .. }),
        "slot stays Decoding under its live attempt"
    );
    // A stale answer for a retired attempt changes nothing.
    let fx = step(
        &mut state,
        1.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode + 1,
            result: Ok(fixture_image(9000, 1000)),
        },
    );
    assert!(
        fx.iter()
            .all(|e| !matches!(e, ViewerEffect::PaintFull { .. } | ViewerEffect::Resample { .. })),
        "stale answer must stay silent: {fx:?}"
    );
    // The host answers with fittable pixels through the normal path.
    let fx = step(
        &mut state,
        2.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(8192, 910)),
        },
    );
    let SlotState::Ready { width, height, .. } = slot_state(&state, 0) else {
        panic!("expected a Ready slide after the resampled answer");
    };
    assert_eq!((width, height), (8192, 910));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
}

#[test]
fn malformed_over_limit_decode_fails_instead_of_resampling() {
    // The resample guard must not bypass `step_slot`'s buffer shape check:
    // a result whose pixels do not match its dims would panic the host
    // downscale (which indexes the buffer directly). Malformed input falls
    // through to the permanent-failure path, emitting no Resample.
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
    let malformed = DecodedImage {
        rgba: ente_media::Rgba {
            width: 9000,
            height: 1000,
            pixels: vec![0xAA; 4],
        },
        exif: None,
    };
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(malformed),
        },
    );
    assert!(
        fx.iter().all(|e| !matches!(e, ViewerEffect::Resample { .. })),
        "malformed pixels must never reach the host downscale: {fx:?}"
    );
    let SlotState::Failed { disposition, .. } = slot_state(&state, 0) else {
        panic!("malformed decode must fail permanently");
    };
    assert_eq!(disposition, FailureDisposition::Permanent);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
}
