use super::tests::{WATCHDOG, answer, ticket};
use super::*;
use std::io::{Cursor, Read, Seek};

fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut bytes = tag.to_vec();
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(data);
    if data.len() & 1 != 0 {
        bytes.push(0);
    }
    bytes
}
fn container(chunks: &[u8]) -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(chunks.len() as u32 + 4).to_le_bytes());
    bytes.extend_from_slice(b"WEBP");
    bytes.extend_from_slice(chunks);
    bytes
}
fn extended(alpha: bool, side: u32, frames: &[u8]) -> Vec<u8> {
    let mut header = vec![if alpha { 16 } else { 0 }, 0, 0, 0];
    header.extend_from_slice(&(side - 1).to_le_bytes()[..3]);
    header.extend_from_slice(&(side - 1).to_le_bytes()[..3]);
    let mut chunks = chunk(b"VP8X", &header);
    chunks.extend_from_slice(frames);
    container(&chunks)
}
fn reject(bytes: &[u8], reason: &str) {
    let error = codec::decode_input(Cursor::new(bytes), MAX_FULL_BYTES, 4096).unwrap_err();
    assert!(
        matches!(error, FullError::Decode(DecodeError::Malformed(ref message)) if message == reason),
        "{error:?}"
    );
    assert_eq!(codec::WEBP_PIXEL_ADMISSION.with(std::cell::Cell::get), None);
}

fn hidden_frame(decoy: &[u8], hidden: &[u8], has_alpha: bool) {
    let mut frame = vec![0; 16];
    frame[6] = 7;
    frame[9] = 7;
    frame.extend_from_slice(hidden);
    let mut chunks = decoy.to_vec();
    chunks.extend_from_slice(&chunk(b"ANMF", &frame));
    let bytes = extended(has_alpha, 8, &chunks);
    let decoder = image_webp::WebPDecoder::new(Cursor::new(&bytes)).unwrap();
    assert!(!decoder.is_animated());
    assert_eq!(decoder.num_frames(), 1);
    reject(&bytes, "animated WebP is unsupported");
}
#[test]
fn parsed_frame_count_rejects_hidden_lossless_frame_with_lossy_decoy() {
    hidden_frame(
        &include_bytes!("../tests/fixtures/full/opaque-lossy.webp")[12..],
        &include_bytes!("../tests/fixtures/full/opaque-lossless.webp")[12..],
        false,
    );
}
#[test]
fn parsed_frame_count_rejects_hidden_compressed_alpha_with_lossless_decoy() {
    hidden_frame(
        &include_bytes!("../tests/fixtures/full/opaque-lossless.webp")[12..],
        &include_bytes!("../tests/fixtures/full/alpha-lossy.webp")[30..],
        true,
    );
}
#[test]
fn parsed_frame_count_rejects_static_decoy_plus_anmf_even_without_hidden_coding_change() {
    hidden_frame(
        &include_bytes!("../tests/fixtures/full/opaque-lossy.webp")[12..],
        &include_bytes!("../tests/fixtures/full/opaque-lossy.webp")[12..],
        false,
    );
}
#[test]
fn flagged_animation_is_rejected_for_the_animation_reason() {
    reject(
        include_bytes!("../tests/fixtures/full/animated.webp"),
        "animated WebP is unsupported",
    );
}

#[test]
fn codec_and_dimension_check_reject_ambiguous_and_oversized_frames_before_pixels() {
    let mut lossy = include_bytes!("../tests/fixtures/full/opaque-lossy.webp")[12..].to_vec();
    // The VP8 header claims a 1024-square frame within a 16-square canvas. The
    // codec checks that mismatch only AFTER allocating the frame's YUV planes.
    lossy[14..16].copy_from_slice(&1024u16.to_le_bytes());
    lossy[16..18].copy_from_slice(&1024u16.to_le_bytes());
    reject(&extended(false, 16, &lossy), "inconsistent WebP frame dimensions");
    let mut chunks = include_bytes!("../tests/fixtures/full/opaque-lossy.webp")[12..].to_vec();
    chunks.extend_from_slice(&include_bytes!("../tests/fixtures/full/opaque-lossless.webp")[12..]);
    // Ambiguity belongs to the codec's constructor, not a parallel local parser.
    let bytes = extended(false, 8, &chunks);
    assert!(matches!(
        image_webp::WebPDecoder::new(Cursor::new(&bytes)),
        Err(image_webp::DecodingError::ChunkMissing)
    ));
    reject(&bytes, "An expected chunk was missing");
}

#[test]
fn riff_boundary_prevents_trailing_alpha_from_changing_codec_dispatch() {
    let mut bytes = extended(
        true,
        8,
        &include_bytes!("../tests/fixtures/full/opaque-lossy.webp")[12..],
    );
    // RIFF includes VP8X+VP8, but ALPH is appended outside the declared extent.
    // Without the slice boundary, the extended parser indexes the trailing ALPH
    // and decoding succeeds. Within the extent it must report missing ALPH.
    bytes.extend_from_slice(&chunk(b"ALPH", &[0; 65]));
    assert!(matches!(codec::decode_input(Cursor::new(bytes), MAX_FULL_BYTES, 4096),
        Err(FullError::Decode(DecodeError::Malformed(ref message))) if message == "An expected chunk was missing"));
}

#[test]
fn maximum_simple_lossless_axis_returns_typed_codec_error() {
    use image::ImageEncoder;
    let mut encoded = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut encoded)
        .write_image(&vec![80; 16384 * 3], 16384, 1, image::ExtendedColorType::Rgb8)
        .unwrap();
    let decoder = image_webp::WebPDecoder::new(Cursor::new(&encoded)).unwrap();
    assert_eq!(decoder.dimensions(), (0, 1), "pinned upstream mask-before-add bug");
    // Our canvas guard owns this rejection: it fires before any pixel
    // admission, while the codec's own mismatch error would come later.
    reject(&encoded, "invalid WebP canvas dimensions");
}

#[test]
fn capped_reader_never_hands_the_inner_reader_more_than_remaining_bytes() {
    struct Observe(Cursor<Vec<u8>>);
    impl Read for Observe {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            assert!(bytes.len() <= 3, "read must be clamped before calling inner reader");
            self.0.read(bytes)
        }
    }
    impl Seek for Observe {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            self.0.seek(pos)
        }
    }
    let mut reader = codec::CappedInput {
        inner: Observe(Cursor::new(vec![1; 10])),
        limit: 3,
    };
    assert_eq!(reader.read(&mut [0; 32]).unwrap(), 3);
    assert_eq!(
        reader.read(&mut [0; 32]).unwrap_err().kind(),
        std::io::ErrorKind::FileTooLarge
    );
}

#[test]
fn refused_callbacks_are_disposed_independently_without_unwinding_submit() {
    struct PanicCapture(bool);
    impl Drop for PanicCapture {
        fn drop(&mut self) {
            if self.0 {
                panic!("capture destructor");
            }
        }
    }
    let lane = FullDecodeLane::new(Arc::new(|| {})).unwrap();
    lane.shared.transition(LaneEvent::Close);
    let a = PanicCapture(true);
    let b = PanicCapture(false);
    assert_eq!(
        lane.submit(
            ticket(1),
            FullSource::Synthetic { seed: 1 },
            4,
            Box::new(move |_| drop(a)),
            Box::new(move || {
                drop(b);
                true
            })
        ),
        Err(FullBusy::Closed)
    );
    assert_eq!(lane.state(), LaneState::Closed);
    let (done, result) = answer();
    assert_eq!(
        lane.submit(ticket(2), FullSource::Synthetic { seed: 1 }, 4, done, Box::new(|| true)),
        Err(FullBusy::Closed)
    );
    assert!(matches!(
        result.recv_timeout(WATCHDOG),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
}

#[test]
fn disconnected_worker_disposes_each_callback_before_closing_capacity() {
    struct PanicCapture(bool);
    impl Drop for PanicCapture {
        fn drop(&mut self) {
            if self.0 {
                panic!("disconnected capture");
            }
        }
    }
    let mut lane = FullDecodeLane::new(Arc::new(|| {})).unwrap();
    let (sender, receiver) = mpsc::sync_channel(1);
    drop(receiver);
    lane.sender = sender;
    let a = PanicCapture(true);
    let b = PanicCapture(false);
    assert_eq!(
        lane.submit(
            ticket(1),
            FullSource::Synthetic { seed: 1 },
            4,
            Box::new(move |_| drop(a)),
            Box::new(move || {
                drop(b);
                true
            })
        ),
        Err(FullBusy::Closed)
    );
    assert_eq!(lane.state(), LaneState::Closed);
}
