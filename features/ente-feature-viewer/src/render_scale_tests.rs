//! Render-scale tests: a decode that fits the byte budget but exceeds the
//! atlas side limit is resampled to fit before Ready, preserving aspect, so
//! the slide paints instead of blanking (stopgap for issue #57; the decode
//! lane will deliver fittable pixels itself).

use super::support::*;
use super::*;
use crate::reconcile::downscale_to_limit;
use crate::slots::SlotState;

fn patterned(width: u32, height: u32) -> DecodedImage {
    let rgba = (0..height)
        .flat_map(|y| (0..width).flat_map(move |x| [(x % 251) as u8, (y % 251) as u8, 125, 255]))
        .collect();
    DecodedImage {
        rgba: ente_media::Rgba {
            width,
            height,
            pixels: rgba,
        },
        exif: None,
    }
}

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
}

#[test]
fn downscale_to_limit_lays_out_exact_pixels() {
    // 18x10 at limit 8 scales by 8/18: 8x4, nearest-mapped.
    let image = patterned(18, 10);
    let out = downscale_to_limit(image.rgba, 8);
    assert_eq!((out.width, out.height), (8, 4));
    assert_eq!(out.pixels.capacity(), out.pixels.len(), "no retained slack");
    for (dx, dy) in [(0, 0), (7, 3), (4, 2)] {
        let sx = dx as usize * 18 / 8;
        let sy = dy as usize * 10 / 4;
        assert_eq!(
            &out.pixels[(dy * 8 + dx) as usize * 4..][..4],
            &[(sx % 251) as u8, (sy % 251) as u8, 125, 255],
            "pixel ({dx}, {dy})"
        );
    }
}

#[test]
fn over_limit_decode_resamples_to_fit_instead_of_blanking() {
    // A 9000x1000 image (36 MiB, inside the byte budget) is unpaintable at
    // native size, so it reaches Ready resampled to 8192x910: PaintFull
    // carries fittable pixels, aspect preserved, never terminal.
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
            result: Ok(patterned(9000, 1000)),
        },
    );
    let SlotState::Ready {
        width, height, bytes, ..
    } = slot_state(&state, 0)
    else {
        panic!("expected a resampled Ready slide");
    };
    assert_eq!((width, height), (8192, 910));
    assert_eq!(bytes, 8192 * 910 * 4, "accounted bytes match held pixels");
    assert!((width as f32 / height as f32 - 9.0).abs() < 0.01, "aspect kept");
    let mut painted = None;
    for e in &fx {
        if let ViewerEffect::PaintFull { image, .. } = e {
            painted = Some((image.width, image.height, &image.pixels));
        }
    }
    let Some((pw, ph, pixels)) = painted else {
        panic!("resampled pixels must paint: {fx:?}");
    };
    assert_eq!((pw, ph), (8192, 910));
    for (dx, dy) in [(0u32, 0u32), (8191, 909), (4096, 455)] {
        let sx = dx as usize * 9000 / 8192;
        let sy = dy as usize * 1000 / 910;
        assert_eq!(
            &pixels[(dy as usize * pw as usize + dx as usize) * 4..][..4],
            &[((sx % 251) as u8), ((sy % 251) as u8), 125, 255],
            "pixel ({dx}, {dy})"
        );
    }
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    let _ = step(&mut state, 0.0, ViewerEvent::Retry);
    assert!(
        matches!(slot_state(&state, 0), SlotState::Ready { .. }),
        "Ready ignores retry and stays Ready"
    );
}
