//! Local-only RSS cross-check for the WebP pixel reservations in
//! `crates/ente-media/src/full_decode.rs`.
//!
//! Ignored in CI: `VmHWM` is Linux-only, process-global, page-granular and
//! monotonic, so it can never be a deterministic gate. The deterministic pin is
//! the `webp_reserves_every_simultaneous_pixel_plane_before_decode` unit test,
//! which asserts the exact admission peak before any pixel allocation. Run this
//! locally to confirm each reservation still covers the real transient peak:
//! `cargo test -p ente-media --test full_rss_probe -- --ignored --nocapture`.
#![forbid(unsafe_code)]

use std::path::PathBuf;

const SIDE: u32 = 1024;
/// Arena warm-up, thread stacks and untouched allocator metadata. At 1024
/// square a green plane costs N (1 MiB), and each chroma plane N/4
/// (256 KiB). This slack can hide an omitted plane; exact unit reservations
/// remain the deterministic allocation gate.
const SLACK: usize = 1024 * 1024;

// reason: a libtest harness has no startup boundary; env selects the child case.
#[allow(clippy::disallowed_methods)]
fn probe_case() -> Option<(String, usize)> {
    let name = std::env::var("ENTE_RSS_PROBE_CASE").ok()?;
    let cap = std::env::var("ENTE_RSS_PROBE_CAP").ok()?;
    let mut digits = 0;
    for byte in cap.bytes() {
        if !byte.is_ascii_digit() {
            panic!("non-numeric ENTE_RSS_PROBE_CAP");
        }
        digits = digits * 10 + usize::from(byte - b'0');
    }
    Some((name, digits))
}

fn hwm_bytes() -> usize {
    let status = match std::fs::read_to_string("/proc/self/status") {
        Ok(status) => status,
        Err(error) => panic!("Linux /proc/self/status: {error}"),
    };
    for line in status.lines() {
        if let Some(tail) = line.strip_prefix("VmHWM:") {
            let digits: String = tail
                .trim_start()
                .bytes()
                .take_while(u8::is_ascii_digit)
                .map(char::from)
                .collect();
            let mut kilobytes = 0;
            for byte in digits.bytes() {
                kilobytes = kilobytes * 10 + usize::from(byte - b'0');
            }
            return kilobytes * 1024;
        }
    }
    panic!("VmHWM line missing")
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/full")
        .join(name)
}

/// Exact peaks from `decode_webp`: `N = SIDE²`, `Y` the padded VP8 planes.
fn reservation(name: &str) -> usize {
    let side = usize::try_from(SIDE).unwrap_or(1024);
    let count = side * side;
    let yuv = side.div_ceil(16) * side.div_ceil(16) * 384;
    match name {
        "probe-opaque-lossless.webp" => 8 * count,
        "probe-opaque-lossy.webp" => 4 * count + yuv,
        "probe-alpha-lossy.webp" | "probe-alpha-lossy-raw.webp" => 9 * count + yuv,
        _ => panic!("unknown probe fixture"),
    }
}

#[test]
#[ignore = "Linux-only VmHWM RSS probe; nondeterministic, run locally with --ignored --nocapture"]
fn reservation_covers_measured_rss_peak_at_cap_boundary() {
    let cases = [
        "probe-opaque-lossless.webp",
        "probe-opaque-lossy.webp",
        "probe-alpha-lossy.webp",
        "probe-alpha-lossy-raw.webp",
    ];
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => panic!("test binary path: {error}"),
    };
    for name in cases {
        let cap = reservation(name);
        let output = match std::process::Command::new(&exe)
            .arg("rss_probe_child")
            .arg("--exact")
            .arg("--ignored")
            .arg("--nocapture")
            .env("ENTE_RSS_PROBE_CASE", name)
            .env("ENTE_RSS_PROBE_CAP", cap.to_string())
            .output()
        {
            Ok(output) => output,
            Err(error) => panic!("{name}: spawn probe child: {error}"),
        };
        assert!(
            output.status.success(),
            "{name}: child failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        let text = match String::from_utf8(output.stdout) {
            Ok(text) => text,
            Err(error) => panic!("{name}: child stdout: {error}"),
        };
        let Some(line) = text.lines().find_map(|line| line.strip_prefix("RSS_DELTA=")) else {
            panic!("{name}: probe line missing")
        };
        let mut parts = line.split(' ');
        let delta = match parts.next() {
            Some(number) => match number.parse::<usize>() {
                Ok(delta) => delta,
                Err(error) => panic!("{name}: delta: {error}"),
            },
            None => panic!("{name}: delta missing"),
        };
        let encoded = match parts.find_map(|part| part.strip_prefix("ENCODED=")) {
            Some(number) => match number.parse::<usize>() {
                Ok(encoded) => encoded,
                Err(error) => panic!("{name}: encoded: {error}"),
            },
            None => panic!("{name}: encoded size missing"),
        };
        println!("{name}: reserved={cap}, encoded={encoded}, RSS high-water increase={delta}");
        // The measurement must observe the real peak: a broken HWM parser
        // reads zeros and would pass the upper bound vacuously.
        assert!(
            delta > cap / 2,
            "{name}: RSS increase {delta} is far below reservation {cap}; the measurement is broken"
        );
        assert!(
            delta <= cap + 2 * encoded + SLACK,
            "{name}: RSS increase {delta} exceeds reservation {cap} + encoded capacity allowance 2*{encoded} + slack {SLACK}"
        );
    }
}

#[test]
#[ignore = "helper spawned by the parent probe with ENTE_RSS_PROBE_CASE set; not run directly"]
fn rss_probe_child() {
    let Some((name, cap)) = probe_case() else { return };
    let path = fixture(&name);
    let encoded = match std::fs::metadata(&path) {
        Ok(metadata) => metadata.len() as usize,
        Err(error) => panic!("{name}: fixture metadata: {error}"),
    };
    let before = hwm_bytes();
    let decoded = ente_media::full::decode_full(&ente_media::full::FullSource::Path(path.clone()), cap);
    let rgba = match decoded {
        Ok(rgba) => rgba,
        Err(error) => panic!("{name}: decode at exact peak: {error:?}"),
    };
    assert_eq!((rgba.width, rgba.height), (SIDE, SIDE));
    let delta = hwm_bytes().saturating_sub(before);
    println!("RSS_DELTA={delta} ENCODED={encoded} OUTPUT={}", rgba.bytes());
    assert!(
        matches!(
            ente_media::full::decode_full(&ente_media::full::FullSource::Path(path), cap - 1),
            Err(ente_media::full::FullError::Decode(ente_media::DecodeError::TooLarge))
        ),
        "{name}: one byte under peak must be refused"
    );
}
