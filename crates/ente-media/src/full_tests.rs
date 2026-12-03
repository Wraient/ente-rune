use super::*;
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

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
const WATCHDOG: Duration = Duration::from_secs(10);
fn ticket(attempt: u64) -> FullTicket {
    FullTicket {
        generation: 1,
        attempt,
        file_id: 7,
    }
}
fn source() -> FullSource {
    FullSource::Synthetic { seed: 3 }
}
fn pixels() -> Rgba {
    Rgba {
        width: 1,
        height: 1,
        pixels: vec![1, 2, 3, 255],
    }
}
fn answer() -> (Answer, mpsc::Receiver<Result<FullImage, FullError>>) {
    let (tx, rx) = mpsc::channel();
    (
        Box::new(move |answer| {
            let _ = tx.send(answer);
        }),
        rx,
    )
}
/// Release on assertion failure too; no stranded test workers.
struct Release(mpsc::Sender<()>);
impl Drop for Release {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

#[test]
fn hung_worker_retains_reservation_and_refuses_1000_replacements_until_exit() {
    let (entered, during) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let release = Release(release);
    let (wake, released) = mpsc::channel();
    let lane = FullDecodeLane::with_decoder(
        Arc::new(move || {
            let _ = wake.send(());
        }),
        move |_, _| {
            entered.send(()).unwrap();
            blocked.recv_timeout(WATCHDOG).unwrap();
            Ok(pixels())
        },
    )
    .unwrap();
    let (done, result) = answer();
    lane.submit(ticket(1), source(), 64, done, Box::new(|| true)).unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    lane.retire(ticket(1)); // DURING decode; the allocation remains owned by this worker
    assert_eq!(
        lane.state(),
        LaneState::Wedged {
            ticket: ticket(1),
            bytes: 64
        }
    );
    for n in 2..1002 {
        assert_eq!(
            lane.submit(ticket(n), source(), 64, answer().0, Box::new(|| true)),
            Err(FullBusy::Wedged)
        );
        lane.retire(ticket(n));
    }
    assert_eq!(
        lane.state(),
        LaneState::Wedged {
            ticket: ticket(1),
            bytes: 64
        }
    );
    assert!(result.try_recv().is_err(), "retirement is silent");
    release.0.send(()).unwrap();
    released.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(lane.state(), LaneState::Ready);
    assert!(result.recv_timeout(WATCHDOG).is_err(), "late pixels were discarded");
    let (done, result) = answer();
    lane.submit(ticket(1002), source(), 64, done, Box::new(|| true))
        .unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    release.0.send(()).unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    lane.retire(ticket(1));
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(1002),
            bytes: 64
        }
    );
    assert_eq!(image.into_rgba(), pixels());
    assert_eq!(lane.state(), LaneState::Ready);
}

#[test]
fn permit_covers_handoff_and_old_retirement_never_releases_a_new_image() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let lane = FullDecodeLane::with_decoder(
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
        |_, _| Ok(pixels()),
    )
    .unwrap();
    let (done, result) = answer();
    lane.submit(ticket(1), source(), 16, done, Box::new(|| true)).unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    assert_eq!(
        lane.submit(ticket(2), source(), 16, answer().0, Box::new(|| true)),
        Err(FullBusy::Busy)
    );
    lane.retire(ticket(1));
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(1),
            bytes: 16
        }
    );
    drop(image);
    let (done, result) = answer();
    lane.submit(ticket(2), source(), 16, done, Box::new(|| true)).unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    lane.retire(ticket(1));
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(2),
            bytes: 16
        }
    );
    // Simulate a stale worker at the actual release call site used by worker
    // completion and FullImage::drop: it must neither free nor wake attempt 2.
    lane.shared.release(ticket(1));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(2),
            bytes: 16
        }
    );
    drop(image);
    assert_eq!(lane.state(), LaneState::Ready);
    let next = FullTicket {
        generation: 2,
        ..ticket(1)
    };
    let (done, result) = answer();
    lane.submit(next, source(), 16, done, Box::new(|| true)).unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    lane.retire(ticket(1));
    lane.shared.release(ticket(1));
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: next,
            bytes: 16
        }
    );
    drop(image);
}

#[test]
fn retire_during_worker_admission_discards_queued_job_without_allocating() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let (wake, released) = mpsc::channel();
    let lane = FullDecodeLane::with_decoder(
        Arc::new(move || {
            let _ = wake.send(());
        }),
        move |_, _| {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(pixels())
        },
    )
    .unwrap();
    let (entered, during) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let release = Release(release);
    let (done, result) = answer();
    lane.submit(
        ticket(1),
        source(),
        16,
        done,
        Box::new(move || {
            entered.send(()).unwrap();
            blocked.recv_timeout(WATCHDOG).unwrap();
            true
        }),
    )
    .unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    lane.retire(ticket(1));
    release.0.send(()).unwrap();
    released.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(lane.state(), LaneState::Ready);
    assert!(result.recv_timeout(WATCHDOG).is_err());
}

#[test]
fn expired_admission_never_calls_decoder_and_clamps_the_issued_reservation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let issued = Arc::new(AtomicUsize::new(0));
    let cap = issued.clone();
    let (wake, released) = mpsc::channel();
    let lane = FullDecodeLane::with_decoder(
        Arc::new(move || {
            let _ = wake.send(());
        }),
        move |_, bytes| {
            cap.store(bytes, Ordering::SeqCst);
            c.fetch_add(1, Ordering::SeqCst);
            Ok(pixels())
        },
    )
    .unwrap();
    let (done, result) = answer();
    lane.submit(ticket(1), source(), usize::MAX, done, Box::new(|| false))
        .unwrap();
    released.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(lane.state(), LaneState::Ready);
    assert!(result.recv_timeout(WATCHDOG).is_err());
    let (done, result) = answer();
    lane.submit(ticket(2), source(), usize::MAX, done, Box::new(|| true))
        .unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(2),
            bytes: 134_217_728
        }
    );
    assert_eq!(issued.load(Ordering::SeqCst), 134_217_728);
    drop(image);
}

#[test]
fn codec_error_and_panic_answer_once_and_worker_accepts_next_job() {
    let calls = AtomicUsize::new(0);
    let lane = FullDecodeLane::with_decoder(Arc::new(|| {}), move |_, _| {
        match calls.fetch_add(1, Ordering::SeqCst) {
            0 => Err(DecodeError::TooLarge.into()),
            1 => panic!("fixture decode panic"),
            _ => Ok(pixels()),
        }
    })
    .unwrap();
    for attempt in 1..=3 {
        let (done, result) = answer();
        lane.submit(ticket(attempt), source(), 16, done, Box::new(|| true))
            .unwrap();
        let out = result.recv_timeout(WATCHDOG).unwrap();
        match attempt {
            1 => assert!(matches!(out, Err(FullError::Decode(DecodeError::TooLarge)))),
            2 => assert!(matches!(out, Err(FullError::Worker))),
            _ => {
                drop(out.unwrap());
            }
        }
        assert!(result.recv_timeout(WATCHDOG).is_err(), "exactly one answer");
        assert_eq!(lane.state(), LaneState::Ready);
    }
}

#[test]
fn shutdown_during_decode_keeps_worker_owned_until_exit_and_drops_answer() {
    let (entered, during) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let release = Release(release);
    let lane = FullDecodeLane::with_decoder(Arc::new(|| {}), move |_, _| {
        entered.send(()).unwrap();
        blocked.recv_timeout(WATCHDOG).unwrap();
        Ok(pixels())
    })
    .unwrap();
    let shared = lane.shared.clone();
    let (done, result) = answer();
    lane.submit(ticket(1), source(), 16, done, Box::new(|| true)).unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    drop(lane);
    assert_eq!(
        *shared.state.lock().unwrap(),
        LaneState::Closing {
            ticket: ticket(1),
            bytes: 16
        }
    );
    release.0.send(()).unwrap();
    assert!(matches!(
        result.recv_timeout(WATCHDOG),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    assert_eq!(*shared.state.lock().unwrap(), LaneState::Closed);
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
        let image = image::RgbImage::from_pixel(10, 8, image::Rgb([10, 200, 30]));
        image.save_with_format(&path, format).unwrap();
        assert!(matches!(
            decode_full(&FullSource::Path(path.clone()), 319),
            Err(FullError::Decode(DecodeError::TooLarge))
        ));
        let rgba = decode_full(&FullSource::Path(path), 320).unwrap();
        assert_eq!(
            (rgba.width, rgba.height, rgba.bytes(), rgba.pixels.capacity()),
            (10, 8, 320, 320)
        );
        assert!(rgba.pixels[1] > 180);
        assert_eq!(rgba.pixels[3], 255);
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
fn completion_owns_the_permit_while_retirement_contends_under_its_lock() {
    let lane = Arc::new(FullDecodeLane::with_decoder(Arc::new(|| {}), |_, _| Ok(pixels())).unwrap());
    let (entered, during) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let release = Release(release);
    *lane.shared.during.lock().unwrap() = Some((entered, blocked));
    let (done, result) = answer();
    lane.submit(ticket(1), source(), 16, done, Box::new(|| true)).unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    assert!(
        lane.shared.state.try_lock().is_err(),
        "gate is inside the actual completion step"
    );
    let other = lane.clone();
    let (entered, contending) = mpsc::channel();
    let retire = std::thread::Builder::new()
        .name("retire-during-completion".into())
        .spawn(move || {
            entered.send(()).unwrap();
            other.retire(ticket(1));
        })
        .unwrap();
    contending.recv_timeout(WATCHDOG).unwrap();
    release.0.send(()).unwrap();
    retire.join().unwrap();
    let image = result.recv_timeout(WATCHDOG).unwrap().unwrap();
    assert_eq!(
        lane.state(),
        LaneState::Handoff {
            ticket: ticket(1),
            bytes: 16
        }
    );
    drop(image);
    assert_eq!(lane.state(), LaneState::Ready);
}

#[test]
fn oversized_encoded_file_is_refused_before_jpeg_reads_it_into_memory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge.jpg");
    image::RgbImage::new(1, 1).save(&path).unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(134_217_729).unwrap(); // sparse; the test never reads/allocates it
    assert!(matches!(
        decode_full(&FullSource::Path(path), 128),
        Err(FullError::Decode(DecodeError::TooLarge))
    ));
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
        entered: mpsc::Sender<()>,
        release: Option<mpsc::Receiver<()>>,
    }
    impl Read for Growing {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            if let Some(release) = self.release.take() {
                self.entered.send(()).unwrap();
                release.recv_timeout(WATCHDOG).unwrap();
                self.bytes.get_mut().extend_from_slice(&[0; 100]);
            }
            self.bytes.read(buffer)
        }
    }
    impl Seek for Growing {
        fn seek(&mut self, p: std::io::SeekFrom) -> std::io::Result<u64> {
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
                    release: Some(blocked),
                },
                128,
                limit,
            )
        })
        .unwrap();
    during.recv_timeout(WATCHDOG).unwrap();
    release.0.send(()).unwrap();
    assert!(matches!(
        worker.join().unwrap(),
        Err(FullError::Decode(DecodeError::TooLarge))
    ));
}
