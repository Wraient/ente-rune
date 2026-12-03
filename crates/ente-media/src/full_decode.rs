use super::{FullError, FullSource, MAX_FULL_BYTES};
use crate::{DecodeError, Rgba};
/// Native resolution, with dimension validation BEFORE allocating decoded pixels.
/// Official web/packages/gallery/components/viewer/data-source-core.ts:278-284
/// at 82415ed loads original image content, retaining its native dimensions.
/// PNG scratch uses image's best-effort `max_alloc`; JPEG scratch does not.
pub fn decode_full(source: &FullSource, max_bytes: usize) -> Result<Rgba, FullError> {
    let cap = max_bytes.min(MAX_FULL_BYTES);
    let path = match source {
        FullSource::Path(path) => path,
        FullSource::Synthetic { seed } => {
            if cap < 4 {
                return Err(DecodeError::TooLarge.into());
            }
            return Ok(Rgba {
                width: 1,
                height: 1,
                pixels: vec![*seed as u8, 80, 120, 255],
            });
        }
    };
    let malformed = FullError::Io;
    let input = std::fs::File::open(path).map_err(malformed)?;
    // JPEG's constructor reads its entire input before accepting image limits.
    let length = input.metadata().map_err(malformed)?.len();
    decode_opened(input, length, cap, MAX_FULL_BYTES as u64)
}

pub(super) fn decode_opened(
    input: impl std::io::Read + std::io::Seek,
    length: u64,
    cap: usize,
    encoded_limit: u64,
) -> Result<Rgba, FullError> {
    if length > encoded_limit {
        return Err(DecodeError::TooLarge.into());
    }
    decode_input(input, cap, encoded_limit)
}

#[cfg(test)]
std::thread_local! { pub(super) static CODEC_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CodecStage {
    Detecting,
    Decoder,
}
#[cfg(test)]
std::thread_local! { pub(super) static CODEC_STAGE: std::cell::Cell<CodecStage> = const { std::cell::Cell::new(CodecStage::Detecting) }; }

/// Enforces the cap on actual reads/seeks too: a file can grow after metadata.
pub(super) struct CappedInput<R> {
    pub(super) inner: R,
    pub(super) limit: u64,
}
impl<R: std::io::Read + std::io::Seek> std::io::Read for CappedInput<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        #[cfg(test)]
        CODEC_READS.with(|reads| reads.set(reads.get() + 1));
        let position = self.inner.stream_position()?;
        if position > self.limit {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        let remaining = self.limit.saturating_sub(position);
        if remaining == 0 {
            let mut probe = [0];
            if self.inner.read(&mut probe)? == 0 {
                return Ok(0);
            }
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        let length = buffer.len().min(remaining as usize);
        self.inner.read(&mut buffer[..length])
    }
}
impl<R: std::io::Seek> std::io::Seek for CappedInput<R> {
    fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
        let position = self.inner.seek(position)?;
        if position > self.limit {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        Ok(position)
    }
}
fn io_error(error: std::io::Error) -> FullError {
    if error.kind() == std::io::ErrorKind::FileTooLarge {
        DecodeError::TooLarge.into()
    } else if error.kind() == std::io::ErrorKind::UnexpectedEof {
        DecodeError::Malformed(error.to_string()).into()
    } else {
        FullError::Io(error)
    }
}
pub(super) fn decode_input(
    input: impl std::io::Read + std::io::Seek,
    cap: usize,
    encoded_limit: u64,
) -> Result<Rgba, FullError> {
    use image::ImageDecoder;
    let input = CappedInput {
        inner: input,
        limit: encoded_limit,
    };
    #[cfg(test)]
    CODEC_STAGE.with(|stage| stage.set(CodecStage::Detecting));
    let mut reader = image::ImageReader::new(std::io::BufReader::new(input))
        .with_guessed_format()
        .map_err(io_error)?;
    #[cfg(test)]
    CODEC_STAGE.with(|stage| stage.set(CodecStage::Decoder));
    if reader.format() == Some(image::ImageFormat::WebP) {
        return decode_webp(reader.into_inner(), cap);
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(cap as u64);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(image_error)?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > cap as u64 / 4 {
        return Err(DecodeError::TooLarge.into());
    }
    let orientation = decoder.orientation().map_err(image_error)?;
    let native = decoder.total_bytes() as usize;
    let rgba_bytes = width as usize * height as usize * 4;
    if native > cap || (native > rgba_bytes && native + rgba_bytes > cap) {
        return Err(DecodeError::TooLarge.into());
    }
    let color = decoder.color_type();
    let channels = color.channel_count() as usize;
    let sample = usize::from(color.bits_per_pixel()) / channels / 8;
    if !(1..=2).contains(&sample) {
        return Err(DecodeError::Malformed("unsupported sample format".into()).into());
    }
    // One allocation serves both decoder output and RGBA conversion. In
    // particular RGB -> RGBA and EXIF rotation never duplicate a full image.
    let mut pixels = vec![0; native.max(rgba_bytes)];
    decoder.read_image(&mut pixels[..native]).map_err(image_error)?;
    finish_pixels(pixels, width, height, channels, sample, orientation)
}
fn finish_pixels(
    mut pixels: Vec<u8>,
    width: u32,
    height: u32,
    channels: usize,
    sample: usize,
    orientation: image::metadata::Orientation,
) -> Result<Rgba, FullError> {
    let rgba_bytes = width as usize * height as usize * 4;
    let stride = channels * sample;
    let convert = |pixels: &mut [u8], i: usize| {
        let mut c = [255; 4];
        for (j, channel) in c.iter_mut().enumerate().take(channels) {
            let offset = i * stride + j * sample;
            *channel = if sample == 1 {
                pixels[offset]
            } else {
                (u16::from_ne_bytes([pixels[offset], pixels[offset + 1]]) >> 8) as u8
            };
        }
        let rgba = match channels {
            1 => [c[0], c[0], c[0], 255],
            2 => [c[0], c[0], c[0], c[1]],
            3 | 4 => c,
            _ => unreachable!(),
        };
        pixels[i * 4..i * 4 + 4].copy_from_slice(&rgba);
    };
    if stride <= 4 {
        for i in (0..rgba_bytes / 4).rev() {
            convert(&mut pixels, i);
        }
    } else {
        for i in 0..rgba_bytes / 4 {
            convert(&mut pixels, i);
        }
    }
    pixels.truncate(rgba_bytes);
    let pixels = pixels.into_boxed_slice().into_vec();
    Ok(orient(Rgba { width, height, pixels }, orientation))
}

pub(super) fn orient(mut rgba: Rgba, orientation: image::metadata::Orientation) -> Rgba {
    use image::metadata::Orientation as O;
    if orientation == O::NoTransforms {
        return rgba;
    }
    let (w, h) = (rgba.width as usize, rgba.height as usize);
    let transpose = matches!(
        orientation,
        O::Rotate90 | O::Rotate270 | O::Rotate90FlipH | O::Rotate270FlipH
    );
    let (ow, oh) = if transpose { (h, w) } else { (w, h) };
    let destination = |i: usize| {
        let (x, y) = (i % w, i / w);
        let (x, y) = match orientation {
            O::NoTransforms => (x, y),
            O::Rotate90 => (h - 1 - y, x),
            O::Rotate180 => (w - 1 - x, h - 1 - y),
            O::Rotate270 => (y, w - 1 - x),
            O::FlipHorizontal => (w - 1 - x, y),
            O::FlipVertical => (x, h - 1 - y),
            O::Rotate90FlipH => (y, x),
            O::Rotate270FlipH => (h - 1 - y, w - 1 - x),
        };
        y * ow + x
    };
    // A bit per pixel (<4 MiB at the full cap), rather than a second RGBA buffer.
    let mut seen = vec![0u8; (w * h).div_ceil(8)];
    for start in 0..w * h {
        if seen[start / 8] & (1 << (start % 8)) != 0 {
            continue;
        }
        let mut pixel = [0; 4];
        pixel.copy_from_slice(&rgba.pixels[start * 4..start * 4 + 4]);
        let mut current = start;
        loop {
            seen[current / 8] |= 1 << (current % 8);
            let next = destination(current);
            for (j, component) in pixel.iter_mut().enumerate() {
                std::mem::swap(component, &mut rgba.pixels[next * 4 + j]);
            }
            current = next;
            if current == start {
                break;
            }
        }
    }
    rgba.width = ow as u32;
    rgba.height = oh as u32;
    rgba
}

fn image_error(error: image::ImageError) -> FullError {
    match error {
        image::ImageError::IoError(error) if error.kind() != std::io::ErrorKind::UnexpectedEof => io_error(error),
        image::ImageError::Limits(_) => DecodeError::TooLarge.into(),
        other => DecodeError::Malformed(other.to_string()).into(),
    }
}

#[cfg(test)]
std::thread_local! { pub(super) static WEBP_PIXEL_ADMISSION: std::cell::Cell<Option<(usize,u64)>> = const { std::cell::Cell::new(None) }; }

/// Pinned image-webp 0.2.4 decoder.rs:681-738, extended.rs:303-317,
/// vp8.rs:1200-1205. Count decoded RGBA/RGB, padded YUV and alpha planes;
/// parser tables, transform metadata and encoded bytes are separate scratch.
fn decode_webp(mut input: impl std::io::BufRead + std::io::Seek, cap: usize) -> Result<Rgba, FullError> {
    #[cfg(test)]
    WEBP_PIXEL_ADMISSION.with(|admission| admission.set(None));
    // Metadata and pixel decoding must inspect the same immutable bytes. A live
    // file could otherwise change coding/VP8 dimensions after peak admission.
    input.seek(std::io::SeekFrom::Start(0)).map_err(io_error)?;
    let mut encoded = Vec::new();
    input.read_to_end(&mut encoded).map_err(io_error)?;
    // Give admission and the codec exactly the declared RIFF extent, never a
    // trailing chunk the extended parser could otherwise index past that end.
    let end = encoded
        .get(4..8)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u32::from_le_bytes)
        .map(|size| size as u64 + 8)
        .filter(|end| *end >= 12 && *end <= encoded.len() as u64)
        .ok_or_else(|| DecodeError::Malformed("invalid WebP RIFF extent".into()))?;
    encoded.truncate(end as usize);
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(&encoded)).map_err(webp_error)?;
    decoder.set_memory_limit(cap);
    if decoder.is_animated() || decoder.num_frames() != 0 {
        return Err(DecodeError::Malformed("animated WebP is unsupported".into()).into());
    }
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(DecodeError::Malformed("invalid WebP canvas dimensions".into()).into());
    }
    // The public API does not expose ALPH compression or internal chunk ranges.
    // Reserve the worst alpha path even for lossless alpha, rather than deriving
    // allocation dispatch from a second parser. Only VP8 header dimensions need
    // an additional check: the codec checks them after allocating padded YUV.
    if decoder.is_lossy() {
        validate_vp8_dimensions(&encoded, (width, height))?;
    }
    let count = u64::from(width) * u64::from(height);
    let rgba_bytes = count * 4;
    let yuv = u64::from(width.div_ceil(16)) * u64::from(height.div_ceil(16)) * 384;
    let codec_pixels = if decoder.has_alpha() {
        5 * count + yuv
    } else if decoder.is_lossy() {
        yuv
    } else {
        rgba_bytes
    };
    let peak = rgba_bytes + codec_pixels;
    if peak > cap as u64 {
        return Err(DecodeError::TooLarge.into());
    }
    let orientation = decoder
        .exif_metadata()
        .map_err(webp_error)?
        .as_deref()
        .and_then(image::metadata::Orientation::from_exif_chunk)
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let native = decoder.output_buffer_size().ok_or(DecodeError::TooLarge)?;
    let channels = if decoder.has_alpha() { 4 } else { 3 };
    #[cfg(test)]
    WEBP_PIXEL_ADMISSION.with(|admission| admission.set(Some((cap, peak))));
    let mut pixels = vec![0; rgba_bytes as usize];
    decoder.read_image(&mut pixels[..native]).map_err(webp_error)?;
    finish_pixels(pixels, width, height, channels, 1, orientation)
}

/// Only validates VP8 dimensions; never selects coding or estimates storage.
/// ANMF is already rejected using the codec's parsed frame count. Both parsers
/// see the same immutable RIFF slice; every top-level chunk must fit that slice.
fn validate_vp8_dimensions(encoded: &[u8], canvas: (u32, u32)) -> Result<(), FullError> {
    let mut position = 12;
    while position < encoded.len() {
        let header = encoded
            .get(position..position + 8)
            .ok_or_else(|| DecodeError::Malformed("invalid WebP chunk extent".into()))?;
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let start = position + 8;
        let end = start
            .checked_add(size)
            .and_then(|end| end.checked_add(size & 1))
            .filter(|end| *end <= encoded.len())
            .ok_or_else(|| DecodeError::Malformed("invalid WebP chunk extent".into()))?;
        if &header[..4] == b"VP8 " {
            let frame = encoded
                .get(start..start + 10)
                .filter(|_| size >= 10)
                .ok_or_else(|| DecodeError::Malformed("invalid WebP frame header".into()))?;
            let dimensions = (
                u32::from(u16::from_le_bytes([frame[6], frame[7]]) & 0x3fff),
                u32::from(u16::from_le_bytes([frame[8], frame[9]]) & 0x3fff),
            );
            if dimensions != canvas {
                return Err(DecodeError::Malformed("inconsistent WebP frame dimensions".into()).into());
            }
            return Ok(());
        }
        position = end;
    }
    Err(DecodeError::Malformed("missing WebP frame".into()).into())
}

fn webp_error(error: image_webp::DecodingError) -> FullError {
    match error {
        image_webp::DecodingError::IoError(error) => io_error(error),
        image_webp::DecodingError::ImageTooLarge | image_webp::DecodingError::MemoryLimitExceeded => {
            DecodeError::TooLarge.into()
        }
        other => DecodeError::Malformed(other.to_string()).into(),
    }
}
