use super::*;
use crate::converter::{Architecture, ConverterAvailability, HostEnvironment, OperatingSystem, locate};
use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use tempfile::tempdir;

// A fork in another test can inherit an open script fd and make the next exec fail with
// ETXTBSY. Serialize script writes and process spawns across these tests.
static EXEC_LOCK: Mutex<()> = Mutex::new(());

fn lock_exec() -> MutexGuard<'static, ()> {
    EXEC_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn format_list_matches_the_official_conversion_extensions() {
    let expected = [
        "heic", "heif", "arw", "cr2", "cr3", "dng", "jp2", "nef", "nrw", "orf", "pef", "psd", "raf", "rw2", "srw",
        "tif", "tiff",
    ];
    for extension in expected {
        let format = ConversionFormat::from_extension(extension).expect(extension);
        assert_eq!(format.extension(), extension);
    }
    assert!(ConversionFormat::from_extension("BMP").is_none());
    assert!(ConversionFormat::from_extension("crw").is_none());
    assert!(ConversionFormat::from_extension("heif").is_some());
}

#[test]
fn process_state_machine_names_the_lifecycle() {
    let mut state = ProcessState::NotStarted;
    assert_eq!(
        step(&mut state, ProcessEvent::Spawn { attempt: 1 }),
        vec![ProcessEffect::Wait]
    );
    assert!(matches!(state, ProcessState::Running { attempt: 1 }));
    assert_eq!(step(&mut state, ProcessEvent::Exit { attempt: 1 }), vec![]);
    assert!(matches!(state, ProcessState::Reaped));
}

#[test]
fn deadline_stops_once_and_reaps() {
    let mut state = ProcessState::NotStarted;
    let _ = step(&mut state, ProcessEvent::Spawn { attempt: 4 });
    assert_eq!(
        step(&mut state, ProcessEvent::Deadline { attempt: 4 }),
        vec![ProcessEffect::Kill, ProcessEffect::Reap]
    );
    assert!(matches!(
        state,
        ProcessState::Stopping {
            attempt: 4,
            cause: StopCause::Timeout
        }
    ));
    assert_eq!(step(&mut state, ProcessEvent::Exit { attempt: 4 }), vec![]);
    assert_eq!(step(&mut state, ProcessEvent::Deadline { attempt: 4 }), vec![]);
}

#[test]
fn stale_attempt_events_change_nothing() {
    let mut state = ProcessState::NotStarted;
    let _ = step(&mut state, ProcessEvent::Spawn { attempt: 7 });
    assert_eq!(step(&mut state, ProcessEvent::Cancel { attempt: 6 }), vec![]);
    assert!(matches!(state, ProcessState::Running { attempt: 7 }));
    assert_eq!(
        step(&mut state, ProcessEvent::Deadline { attempt: 7 }),
        vec![ProcessEffect::Kill, ProcessEffect::Reap]
    );
    assert_eq!(step(&mut state, ProcessEvent::Exit { attempt: 7 }), vec![]);
    assert!(matches!(state, ProcessState::Reaped));
}

#[cfg(unix)]
fn make_executable(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let _guard = lock_exec();
    fs::write(path, body).expect("write fake converter");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod fake converter");
}

#[cfg(unix)]
fn fake_converter(base: &Path, body: &str) -> ImageConverter {
    let program = base.join("fake-vips");
    make_executable(&program, body);
    let host = HostEnvironment {
        executable: std::env::current_exe().expect("current exe"),
        dev_override: Some(program),
        os: OperatingSystem::Linux,
        arch: Architecture::X86_64,
    };
    let ConverterAvailability::Available(converter) = locate(&host) else {
        panic!("fake converter must be available");
    };
    let scratch_base = base.join("scratch");
    fs::create_dir(&scratch_base).expect("mkdir scratch base");
    ImageConverter::new(converter, ScratchRoot::prepare(&scratch_base).expect("scratch"))
}

#[cfg(unix)]
#[test]
fn timeout_kills_and_reaps_the_converter() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nexec sleep 5\n").with_timeout(Duration::from_millis(50));
    let _guard = lock_exec();
    let started = Instant::now();
    let error = converter.convert("heic", b"not a real image").expect_err("timeout");
    assert!(matches!(error, ConvertError::Timeout { .. }), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[cfg(unix)]
#[test]
fn cancellation_kills_and_reaps_the_converter() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nexec sleep 5\n");
    let cancel = ConvertCancel::new();
    cancel.cancel();
    let _guard = lock_exec();
    let error = converter
        .convert_with(&cancel, "tiff", b"not a real image")
        .expect_err("cancelled");
    assert!(matches!(error, ConvertError::Cancelled), "{error:?}");
}

#[cfg(unix)]
#[test]
fn nonzero_exit_is_typed() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nexit 7\n");
    let _guard = lock_exec();
    let error = converter.convert("tiff", b"input").expect_err("exit");
    assert!(
        matches!(error, ConvertError::NonZeroExit { code: Some(7) }),
        "{error:?}"
    );
}

#[cfg(unix)]
#[test]
fn oversize_output_is_typed_and_bounded() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(
        base.path(),
        "#!/bin/sh\ndd if=/dev/zero of=\"$3\" bs=1024 count=4 2>/dev/null\n",
    )
    .with_output_limit(1024);
    let _guard = lock_exec();
    let error = converter.convert("psd", b"input").expect_err("oversize");
    assert!(
        matches!(error, ConvertError::OversizeOutput { limit: 1024 }),
        "{error:?}"
    );
}

#[cfg(unix)]
#[test]
fn oversize_is_stopped_while_the_helper_runs() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(
        base.path(),
        "#!/bin/sh\ndd if=/dev/zero of=\"$3\" bs=1024 count=4 2>/dev/null\nexec sleep 5\n",
    )
    .with_output_limit(1024);
    let _guard = lock_exec();
    let started = Instant::now();
    let error = converter.convert("psd", b"input").expect_err("oversize");
    assert!(
        matches!(error, ConvertError::OversizeOutput { limit: 1024 }),
        "{error:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[cfg(target_os = "linux")]
#[test]
fn output_is_private_inside_the_scratch_session() {
    let base = tempdir().expect("tempdir");
    let marker = base.path().join("mode.txt");
    let body = format!(
        "#!/bin/sh\nprintf x > \"$3\"\nstat -c %a \"$3\" > \"{}\"\n",
        marker.display()
    );
    let converter = fake_converter(base.path(), &body);
    let _guard = lock_exec();
    let bytes = converter.convert("jp2", b"input").expect("conversion");
    assert_eq!(bytes, b"x");
    assert_eq!(fs::read_to_string(marker).expect("mode"), "600\n");
}

#[cfg(unix)]
#[test]
fn unsupported_format_is_typed() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nexit 0\n");
    let error = converter.convert("bmp", b"input").expect_err("unsupported");
    assert!(matches!(
        error,
        ConvertError::UnsupportedFormat { ref extension } if extension == "bmp"
    ));
}

#[cfg(target_os = "linux")]
#[expect(clippy::disallowed_methods)] // reason: test discovers the fetched helper override
fn real_vips_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(crate::converter::DEV_OVERRIDE_ENV) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/vips/linux-x86_64/helpers/vips");
    path.is_file().then_some(path)
}

#[cfg(target_os = "linux")]
#[expect(clippy::disallowed_methods)] // reason: CI sets this flag to require the HEIC fixture
fn heic_required() -> bool {
    std::env::var_os("ENTE_REQUIRE_HEIC_FIXTURE").is_some()
}

#[cfg(target_os = "linux")]
fn run_vips(vips: &Path, args: &[&str]) {
    let _guard = lock_exec();
    let output = std::process::Command::new(vips)
        .args(args)
        .output()
        .expect("run vips fixture generator");
    assert!(
        output.status.success(),
        "vips {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_vips_converts_tiff_and_heic_to_jpeg() {
    let Some(vips) = real_vips_path() else {
        eprintln!(
            "skipping real vips conversion test: helper absent; run `python3 -I scripts/fetch-vips.py fetch --target linux-x86_64`"
        );
        return;
    };
    // Fixtures are generated here from a synthetic 32×32 black image; no third-party content.
    let fixtures = tempdir().expect("tempdir");
    let base = fixtures.path().join("base.v");
    let png = fixtures.path().join("base.png");
    let tiff = fixtures.path().join("tiny.tiff");
    let heic = fixtures.path().join("tiny.heic");
    let base_str = base.to_str().expect("utf8 path");
    let png_str = png.to_str().expect("utf8 path");
    let tiff_str = tiff.to_str().expect("utf8 path");
    run_vips(&vips, &["black", base_str, "32", "32"]);
    run_vips(&vips, &["copy", base_str, tiff_str]);
    run_vips(&vips, &["copy", base_str, png_str]);
    let encoded = {
        let _guard = lock_exec();
        std::process::Command::new("heif-enc")
            .args(["-o", heic.to_str().expect("heic path"), png_str])
            .status()
    };
    let heic = match encoded {
        Ok(status) if status.success() => Some(heic),
        _ if heic_required() => panic!("HEIC fixture generation failed; heif-enc with HEVC is required in CI"),
        _ => {
            eprintln!("skipping HEIC fixture: heif-enc with HEVC support is absent");
            None
        }
    };
    for path in [Some(&tiff), heic.as_ref()].into_iter().flatten() {
        let size = fs::metadata(path).expect("fixture metadata").len();
        assert!(size <= 50 * 1024, "fixture {path:?} is {size} bytes");
    }

    let host = HostEnvironment {
        executable: std::env::current_exe().expect("current exe"),
        dev_override: Some(vips),
        os: OperatingSystem::Linux,
        arch: Architecture::X86_64,
    };
    let ConverterAvailability::Available(converter) = locate(&host) else {
        panic!("fetched vips must resolve");
    };
    let scratch_base = fixtures.path().join("scratch");
    fs::create_dir(&scratch_base).expect("mkdir scratch");
    let converter = ImageConverter::new(converter, ScratchRoot::prepare(&scratch_base).expect("scratch"));
    let mut fixtures = vec![("tiff", tiff)];
    fixtures.extend(heic.map(|path| ("heic", path)));
    for (extension, path) in fixtures {
        let input = fs::read(path).expect("read fixture");
        let _guard = lock_exec();
        let jpeg = converter.convert(extension, &input).expect("convert");
        assert!(
            jpeg.starts_with(&[0xff, 0xd8, 0xff]),
            "{extension} did not produce JPEG"
        );
    }
}
