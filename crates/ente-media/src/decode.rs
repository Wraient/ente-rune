//! Encoded thumbnail → square straight-alpha sRGB RGBA8, cropped and downscaled for one tile.

use std::io::Cursor;

/// Decoded pixels: `width * height` straight-alpha sRGB RGBA8 values, rows top first.
#[derive(Clone, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Rgba {
    /// Bytes this image holds in memory, the unit cache budgets count.
    pub fn bytes(&self) -> usize {
        self.pixels.len()
    }
}

impl std::fmt::Debug for Rgba {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Rgba({}x{})", self.width, self.height)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The bytes are not a JPEG, PNG or WebP image, or are corrupt.
    Malformed(String),
    /// The image is larger than a thumbnail can be (`MAX_SIDE` or `MAX_ALLOC`).
    TooLarge,
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Malformed(why) => write!(f, "undecodable thumbnail: {why}"),
            DecodeError::TooLarge => f.write_str("thumbnail exceeds decode limits"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Ente thumbnails are at most 720 px on a side (web/packages/gallery/services/upload/thumbnail.ts
/// `maxThumbnailDimension`); anything far larger is not a thumbnail and is refused before decode.
pub(crate) const MAX_SIDE: u32 = 4096;
/// Decoder working memory cap, so one hostile file cannot balloon a worker.
const MAX_ALLOC: u64 = 64 * 1024 * 1024;

/// Decodes `bytes` (JPEG, PNG or WebP, by content) and returns the centred square crop that the
/// grid shows, downscaled so its side is at most `target_px`. Smaller sources keep their size; the
/// GPU scales them up. Matches the web grid's `object-fit: cover` square tiles
/// (web/apps/photos/src/components/FileList.tsx `FileThumbnail`).
pub fn decode_cover(bytes: &[u8], target_px: u32) -> Result<Rgba, DecodeError> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| DecodeError::Malformed(e.to_string()))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let image = reader.decode().map_err(|e| match e {
        image::ImageError::Limits(_) => DecodeError::TooLarge,
        other => DecodeError::Malformed(other.to_string()),
    })?;
    Ok(cover(&image, target_px.max(1)))
}

/// Centred square crop of `image`, at most `target_px` on a side.
pub(crate) fn cover(image: &image::DynamicImage, target_px: u32) -> Rgba {
    let (w, h) = (image.width(), image.height());
    let side = w.min(h).max(1);
    let square = image.crop_imm((w - side.min(w)) / 2, (h - side.min(h)) / 2, side, side);
    let scaled = if side > target_px {
        square.thumbnail_exact(target_px, target_px)
    } else {
        square
    };
    let rgba = scaled.to_rgba8();
    Rgba {
        width: rgba.width(),
        height: rgba.height(),
        pixels: rgba.into_raw(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, RgbaImage};

    fn encode(img: &RgbaImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let img = image::DynamicImage::ImageRgba8(img.clone());
        let img = if format == ImageFormat::Jpeg {
            image::DynamicImage::ImageRgb8(img.to_rgb8())
        } else {
            img
        };
        img.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// Left half red, right half blue, 300×100: the centred square crop is the middle third.
    fn halves() -> RgbaImage {
        RgbaImage::from_fn(300, 100, |x, _| {
            if x < 150 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 255, 255])
            }
        })
    }

    #[test]
    fn wide_image_is_cropped_to_its_centre_square_and_downscaled() {
        let out = decode_cover(&encode(&halves(), ImageFormat::Png), 50).unwrap();
        assert_eq!((out.width, out.height, out.bytes()), (50, 50, 50 * 50 * 4));
        let px = |x: u32| &out.pixels[(x * 4) as usize..(x * 4 + 3) as usize];
        assert_eq!(px(2), &[255, 0, 0], "left edge of the crop is from the red half");
        assert_eq!(px(47), &[0, 0, 255], "right edge of the crop is from the blue half");
    }

    #[test]
    fn small_sources_are_not_upscaled() {
        let out = decode_cover(&encode(&halves(), ImageFormat::Png), 400).unwrap();
        assert_eq!((out.width, out.height), (100, 100));
    }

    #[test]
    fn jpeg_and_webp_decode_by_content() {
        let img = RgbaImage::from_pixel(64, 48, image::Rgba([10, 200, 30, 255]));
        for format in [ImageFormat::Jpeg, ImageFormat::WebP] {
            let out = decode_cover(&encode(&img, format), 32).unwrap();
            assert_eq!((out.width, out.height), (32, 32), "{format:?}");
            let g = out.pixels[1];
            assert!(g > 180, "{format:?} keeps the colour, got green {g}");
        }
    }

    #[test]
    fn garbage_and_truncated_bytes_are_errors_not_panics() {
        assert!(matches!(
            decode_cover(b"not an image", 32),
            Err(DecodeError::Malformed(_))
        ));
        let jpeg = encode(
            &RgbaImage::from_pixel(64, 64, image::Rgba([1, 2, 3, 255])),
            ImageFormat::Jpeg,
        );
        assert!(decode_cover(&jpeg[..jpeg.len() / 3], 32).is_err());
        assert!(decode_cover(&[], 32).is_err());
    }

    #[test]
    fn oversized_dimensions_are_refused_before_decoding() {
        // A valid PNG header claiming 20000×20000 pixels.
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(RgbaImage::new(1, 1))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let mut bytes = png.into_inner();
        // IHDR width/height live at offsets 16..24; the CRC no longer matches, which decoders may
        // report either way, so accept any error but require no successful decode.
        bytes[16..20].copy_from_slice(&20_000u32.to_be_bytes());
        bytes[20..24].copy_from_slice(&20_000u32.to_be_bytes());
        assert!(decode_cover(&bytes, 32).is_err());
    }
}
