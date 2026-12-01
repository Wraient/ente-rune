//! Deterministic synthetic thumbnails for `--fixture` libraries, CI snapshots and benches: no
//! network, no credentials, the same JPEG bytes for the same seed on every machine.

use std::io::Cursor;

/// Edge of a synthetic thumbnail in pixels; real Ente thumbnails are up to 720 (decode.rs).
pub const SIDE: u32 = 256;

/// SplitMix64: a tiny, well-mixed, portable hash for seeds.
pub fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// A colour on a muted photographic palette (no neon), from `h` in 0..360.
fn colour(h: u64, light: f32) -> [f32; 3] {
    let h = (h % 360) as f32 / 60.0;
    let c = 0.45 * light;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = light - c;
    [r + m, g + m, b + m]
}

/// RGB8 pixels: a diagonal two-colour gradient, a soft disc, and fine noise, all from `seed`.
pub fn rgb(seed: u64) -> Vec<u8> {
    let h = mix(seed);
    let a = colour(h & 0xffff, 0.35 + ((h >> 16) & 0xff) as f32 / 255.0 * 0.45);
    let b = colour((h >> 24) & 0xffff, 0.25 + ((h >> 40) & 0xff) as f32 / 255.0 * 0.5);
    let disc = colour((h >> 48) & 0xffff, 0.8);
    let (cx, cy) = (
        (((h >> 8) & 0xff) as f32 / 255.0 * 0.6 + 0.2) * SIDE as f32,
        (((h >> 32) & 0xff) as f32 / 255.0 * 0.6 + 0.2) * SIDE as f32,
    );
    let radius = SIDE as f32 * (0.12 + ((h >> 56) & 0x3f) as f32 / 63.0 * 0.18);
    let mut out = Vec::with_capacity((SIDE * SIDE * 3) as usize);
    let mut noise = h;
    for y in 0..SIDE {
        for x in 0..SIDE {
            let t = (x + y) as f32 / (2 * SIDE - 2) as f32;
            let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            let k = ((radius - d) / 6.0).clamp(0.0, 1.0) * 0.55;
            noise = noise
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let n = ((noise >> 59) as f32 - 16.0) / 255.0;
            for c in 0..3 {
                let v = a[c] * (1.0 - t) + b[c] * t;
                let v = v * (1.0 - k) + disc[c] * k + n;
                out.push((v.clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
    }
    out
}

/// [`rgb`] encoded as a JPEG, like a real Ente thumbnail.
pub fn jpeg(seed: u64) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80);
    // Encoding a well-formed in-memory buffer only fails on an I/O error, which a Vec cannot
    // raise; an empty result then simply fails to decode and shows as a failed tile.
    let _ = image::ImageEncoder::write_image(encoder, &rgb(seed), SIDE, SIDE, image::ExtendedColorType::Rgb8);
    out.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_bytes_different_seed_different_image() {
        assert_eq!(jpeg(42), jpeg(42));
        assert_ne!(rgb(1), rgb(2));
    }

    #[test]
    fn jpeg_decodes_to_the_advertised_size() {
        let out = crate::decode_cover(&jpeg(7), SIDE).unwrap();
        assert_eq!((out.width, out.height), (SIDE, SIDE));
    }
}
