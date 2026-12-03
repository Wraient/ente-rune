use super::tests::{Release, WATCHDOG};
use super::tests::{answer, ticket};
use super::*;
use std::io::{Read, Seek};
#[test]
fn in_place_exif_orientation_matches_image_for_all_eight_transforms() {
    for width in [1, 2, 7] {
        for height in [1, 3, 4] {
            let original = image::RgbaImage::from_fn(width, height, |x, y| image::Rgba([x as u8, y as u8, 17, 255]));
            for exif in 1..=8 {
                let orientation = image::metadata::Orientation::from_exif(exif).unwrap();
                let mut reference = image::DynamicImage::ImageRgba8(original.clone());
                reference.apply_orientation(orientation);
                let expected = reference.into_rgba8();
                let actual = orient(
                    Rgba {
                        width,
                        height,
                        pixels: original.clone().into_raw(),
                    },
                    orientation,
                );
                assert_eq!(
                    (actual.width, actual.height, actual.pixels),
                    (expected.width(), expected.height(), expected.into_raw())
                );
            }
        }
    }
}

#[test]
fn full_codec_outputs_native_rgba_without_crop_or_upscale_for_supported_formats() {
    let dir = tempfile::tempdir().unwrap();
    for format in [
        image::ImageFormat::Jpeg,
        image::ImageFormat::Png,
        image::ImageFormat::WebP,
    ] {
        let path = dir.path().join("image");
        let image = image::RgbImage::from_fn(10, 8, |x, y| {
            image::Rgb([(x * 20) as u8, (y * 20) as u8, ((x + y) * 10) as u8])
        });
        image.save_with_format(&path, format).unwrap();
        let cap = if format == image::ImageFormat::WebP { 640 } else { 320 };
        assert!(matches!(
            decode_full(&FullSource::Path(path.clone()), cap - 1),
            Err(FullError::Decode(DecodeError::TooLarge))
        ));
        let rgba = decode_full(&FullSource::Path(path), cap).unwrap();
        assert_eq!(
            (rgba.width, rgba.height, rgba.bytes(), rgba.pixels.capacity()),
            (10, 8, 320, 320)
        );
        for (x, y) in [(0, 0), (5, 4), (9, 7)] {
            let offset = (y * 10 + x) * 4;
            let expected = [(x * 20) as u8, (y * 20) as u8, ((x + y) * 10) as u8];
            for channel in 0..3 {
                assert!(
                    rgba.pixels[offset + channel].abs_diff(expected[channel])
                        <= if format == image::ImageFormat::Jpeg { 20 } else { 0 }
                );
            }
            assert_eq!(rgba.pixels[offset + 3], 255);
        }
    }
    assert!(
        matches!(decode_full(&FullSource::Path(dir.path().join("missing.png")), 320), Err(FullError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound)
    );
    let path = dir.path().join("bad.png");
    std::fs::write(&path, b"not an image").unwrap();
    assert!(matches!(
        decode_full(&FullSource::Path(path), 320),
        Err(FullError::Decode(DecodeError::Malformed(_)))
    ));
}

#[test]
fn sixteen_bit_png_converts_in_one_reserved_allocation_and_releases_excess_capacity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deep.png");
    image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::from_pixel(3, 2, image::Rgba([0, 65535, 32768, 65535]))
        .save(&path)
        .unwrap();
    // Native 16-bit output + exact-capacity handoff together need 72 bytes.
    assert!(matches!(
        decode_full(&FullSource::Path(path.clone()), 71),
        Err(FullError::Decode(DecodeError::TooLarge))
    ));
    let rgba = decode_full(&FullSource::Path(path), 72).unwrap();
    assert_eq!(
        (rgba.width, rgba.height, rgba.bytes(), rgba.pixels.capacity()),
        (3, 2, 24, 24)
    );
    assert_eq!(&rgba.pixels[..4], &[0, 255, 128, 255]);
}

#[test]
fn oversized_encoded_file_is_refused_before_jpeg_reads_it_into_memory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge.jpg");
    image::RgbImage::new(1, 1).save(&path).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(134_217_729)
        .unwrap();
    codec::CODEC_READS.with(|reads| reads.set(0));
    let result = decode_full(&FullSource::Path(path), 128);
    assert_eq!(
        codec::CODEC_READS.with(std::cell::Cell::get),
        0,
        "public file path rejected before any codec read"
    );
    assert!(matches!(result, Err(FullError::Decode(DecodeError::TooLarge))));
}

#[test]
fn codec_reads_exif_orientation_from_the_file_and_rotates_native_pixels() {
    use image::ImageEncoder;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rotated.png");
    let original = image::RgbImage::from_fn(2, 3, |x, y| image::Rgb([(y * 2 + x + 1) as u8, 0, 0]));
    // Little-endian TIFF IFD: one SHORT orientation entry, value 6 (90° CW).
    let exif = vec![
        b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
    ];
    let mut encoded = vec![];
    let mut encoder = image::codecs::png::PngEncoder::new(&mut encoded);
    encoder.set_exif_metadata(exif).unwrap();
    encoder
        .write_image(original.as_raw(), 2, 3, image::ExtendedColorType::Rgb8)
        .unwrap();
    std::fs::write(&path, encoded).unwrap();
    let rgba = decode_full(&FullSource::Path(path), 24).unwrap();
    assert_eq!((rgba.width, rgba.height), (3, 2));
    assert_eq!(
        rgba.pixels.as_chunks::<4>().0.iter().map(|p| p[0]).collect::<Vec<_>>(),
        [5, 3, 1, 6, 4, 2]
    );
}

#[test]
fn input_growing_during_codec_read_is_rejected_without_truncation() {
    use std::io::{Read, Seek};
    struct Growing {
        bytes: std::io::Cursor<Vec<u8>>,
        entered: mpsc::Sender<u64>,
        phase: GrowingPhase,
    }
    enum GrowingPhase {
        Detecting(mpsc::Receiver<()>),
        Codec(mpsc::Receiver<()>),
        Streaming,
    }
    impl Read for Growing {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            match std::mem::replace(&mut self.phase, GrowingPhase::Streaming) {
                GrowingPhase::Detecting(release) => self.phase = GrowingPhase::Detecting(release),
                GrowingPhase::Codec(release) => {
                    assert_eq!(
                        codec::CODEC_STAGE.with(std::cell::Cell::get),
                        codec::CodecStage::Decoder,
                        "growth gate is inside codec construction, after format detection"
                    );
                    self.entered.send(self.bytes.position()).unwrap();
                    release.recv_timeout(WATCHDOG).unwrap();
                    self.bytes.get_mut().extend_from_slice(&[0; 100]);
                }
                GrowingPhase::Streaming => {}
            }
            self.bytes.read(buffer)
        }
    }
    impl Seek for Growing {
        fn seek(&mut self, p: std::io::SeekFrom) -> std::io::Result<u64> {
            if matches!(p, std::io::SeekFrom::Start(0)) {
                self.phase = match std::mem::replace(&mut self.phase, GrowingPhase::Streaming) {
                    GrowingPhase::Detecting(release) | GrowingPhase::Codec(release) => GrowingPhase::Codec(release),
                    GrowingPhase::Streaming => GrowingPhase::Streaming,
                };
            }
            self.bytes.seek(p)
        }
    }
    let mut encoded = std::io::Cursor::new(vec![]);
    image::DynamicImage::new_rgb8(1, 1)
        .write_to(&mut encoded, image::ImageFormat::Jpeg)
        .unwrap();
    let limit = encoded.get_ref().len() as u64;
    encoded.set_position(0);
    let (entered, during) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let release = Release(release);
    let worker = std::thread::Builder::new()
        .name("growing-codec-input".into())
        .spawn(move || {
            decode_input(
                Growing {
                    bytes: encoded,
                    entered,
                    phase: GrowingPhase::Detecting(blocked),
                },
                128,
                limit,
            )
        })
        .unwrap();
    assert_eq!(
        during.recv_timeout(WATCHDOG).unwrap(),
        0,
        "JPEG constructor reads after format rewind"
    );
    release.0.send(()).unwrap();
    assert!(matches!(
        worker.join().unwrap(),
        Err(FullError::Decode(DecodeError::TooLarge))
    ));
}

#[test]
fn webp_reserves_every_simultaneous_pixel_plane_before_decode() {
    let dir = tempfile::tempdir().unwrap();
    // 8x8: output RGBA=256. VP8 YUV is padded to 16x16 + two 8x8 planes=384.
    // Compressed ALPH simultaneously holds RGBA=256 and green=64.
    for (name, data, peak) in [
        (
            "opaque-lossless",
            include_bytes!("../tests/fixtures/full/opaque-lossless.webp").as_slice(),
            512,
        ),
        (
            "opaque-lossy",
            include_bytes!("../tests/fixtures/full/opaque-lossy.webp").as_slice(),
            640,
        ),
        (
            "alpha-lossless",
            include_bytes!("../tests/fixtures/full/alpha-lossless.webp").as_slice(),
            256,
        ),
        (
            "alpha-lossy-raw",
            include_bytes!("../tests/fixtures/full/alpha-lossy-raw.webp").as_slice(),
            704,
        ),
        (
            "alpha-lossy",
            include_bytes!("../tests/fixtures/full/alpha-lossy.webp").as_slice(),
            960,
        ),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, data).unwrap();
        assert!(
            matches!(
                decode_full(&FullSource::Path(path.clone()), peak - 1),
                Err(FullError::Decode(DecodeError::TooLarge))
            ),
            "{name}"
        );
        assert_eq!(
            codec::WEBP_PIXEL_ADMISSION.with(std::cell::Cell::get),
            None,
            "{name}: reject before allocating any pixel plane"
        );
        drop(decode_full(&FullSource::Path(path.clone()), peak).unwrap());
        assert_eq!(
            codec::WEBP_PIXEL_ADMISSION.with(std::cell::Cell::get),
            Some((peak, peak as u64)),
            "{name}: exact peak reserved at pixel admission"
        );
        let lane = FullDecodeLane::new(Arc::new(|| {})).unwrap();
        let (done, result) = answer();
        lane.submit(ticket(1), FullSource::Path(path), peak, done, Box::new(|| true))
            .unwrap();
        let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
        assert_eq!(
            lane.state(),
            LaneState::Handoff {
                ticket: ticket(1),
                bytes: peak
            }
        );
        let rgba = image.into_rgba();
        assert_eq!((rgba.width, rgba.height, rgba.bytes()), (8, 8, 256));
    }
    // A malformed extended container must not make a lossy presence flag hide
    // the lossless RGBA allocation chosen by the codec's VP8L-first dispatch.
    let mut payload = b"WEBPVP8X".to_vec();
    payload.extend_from_slice(&10u32.to_le_bytes());
    payload.extend_from_slice(&[0, 0, 0, 0, 7, 0, 0, 7, 0, 0]);
    payload.extend_from_slice(&include_bytes!("../tests/fixtures/full/opaque-lossless.webp")[12..]);
    payload.extend_from_slice(&include_bytes!("../tests/fixtures/full/opaque-lossy.webp")[12..]);
    let mut ambiguous = b"RIFF".to_vec();
    ambiguous.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    ambiguous.extend_from_slice(&payload);
    let path = dir.path().join("ambiguous.webp");
    std::fs::write(&path, ambiguous).unwrap();
    assert!(matches!(
        decode_full(&FullSource::Path(path), 640),
        Err(FullError::Decode(DecodeError::Malformed(_)))
    ));
    let path = dir.path().join("animated.webp");
    std::fs::write(&path, include_bytes!("../tests/fixtures/full/animated.webp")).unwrap();
    assert!(matches!(
        decode_full(&FullSource::Path(path), MAX_FULL_BYTES),
        Err(FullError::Decode(DecodeError::Malformed(_)))
    ));
}

#[test]
fn jpeg_file_exif_covers_all_eight_orientations() {
    use image::ImageEncoder;
    let dir = tempfile::tempdir().unwrap();
    let original = image::RgbImage::from_fn(8, 12, |x, y| {
        image::Rgb([(x * 25) as u8, (y * 17) as u8, ((x + y) * 10) as u8])
    });
    for orientation in 1..=8 {
        let exif = vec![
            b'I',
            b'I',
            42,
            0,
            8,
            0,
            0,
            0,
            1,
            0,
            18,
            1,
            3,
            0,
            1,
            0,
            0,
            0,
            orientation,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ];
        let mut encoded = vec![];
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 95);
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .write_image(original.as_raw(), 8, 12, image::ExtendedColorType::Rgb8)
            .unwrap();
        let mut reference = image::load_from_memory(&encoded).unwrap();
        reference.apply_orientation(image::metadata::Orientation::from_exif(orientation).unwrap());
        let expected = reference.into_rgba8();
        let path = dir.path().join("oriented.jpg");
        std::fs::write(&path, encoded).unwrap();
        let actual = decode_full(&FullSource::Path(path), 384).unwrap();
        assert_eq!(
            (actual.width, actual.height, actual.pixels),
            (expected.width(), expected.height(), expected.into_raw()),
            "EXIF {orientation}"
        );
    }
}

#[test]
fn live_input_seek_limits_are_enforced_and_exact_boundary_is_readable() {
    use std::io::SeekFrom;
    let mut input = CappedInput {
        inner: std::io::Cursor::new(vec![1, 2, 3]),
        limit: 2,
    };
    assert_eq!(
        input.seek(SeekFrom::End(0)).unwrap_err().kind(),
        std::io::ErrorKind::FileTooLarge
    );
    assert_eq!(
        input.read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::FileTooLarge
    );
    assert_eq!(input.seek(SeekFrom::Start(2)).unwrap(), 2);
    assert_eq!(
        input.read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::FileTooLarge
    );
    let mut exact = CappedInput {
        inner: std::io::Cursor::new(vec![1, 2]),
        limit: 2,
    };
    assert_eq!(exact.seek(SeekFrom::Start(2)).unwrap(), 2);
    assert_eq!(exact.read(&mut [0]).unwrap(), 0);
}

#[test]
fn webp_admission_and_decode_share_an_immutable_encoded_snapshot() {
    enum Phase {
        Signature,
        FirstRewind,
        SecondRewind,
        Changed,
    }
    struct Changing {
        bytes: std::io::Cursor<Vec<u8>>,
        phase: Phase,
        changes: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl Read for Changing {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            self.bytes.read(bytes)
        }
    }
    impl Seek for Changing {
        fn seek(&mut self, seek: std::io::SeekFrom) -> std::io::Result<u64> {
            if matches!(seek, std::io::SeekFrom::Start(0)) {
                self.phase = match self.phase {
                    Phase::Signature => Phase::FirstRewind,
                    Phase::FirstRewind => Phase::SecondRewind,
                    Phase::SecondRewind => {
                        self.bytes =
                            std::io::Cursor::new(include_bytes!("../tests/fixtures/full/alpha-lossy.webp").to_vec());
                        self.changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Phase::Changed
                    }
                    Phase::Changed => Phase::Changed,
                };
            }
            self.bytes.seek(seek)
        }
    }
    let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rgba = decode_input(
        Changing {
            bytes: std::io::Cursor::new(include_bytes!("../tests/fixtures/full/opaque-lossless.webp").to_vec()),
            phase: Phase::Signature,
            changes: changes.clone(),
        },
        512,
        1024,
    )
    .unwrap();
    assert_eq!(
        changes.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "never revisit mutable source after snapshot"
    );
    assert!(rgba.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
}
