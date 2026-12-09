use super::*;
#[cfg(target_os = "linux")]
use crate::converter::ProgramLocation;
use crate::converter::{
    Architecture, ConverterAvailability, HostEnvironment, OperatingSystem, locate, locate_with_sips,
};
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
fn scratch(base: &Path) -> ScratchRoot {
    let scratch_base = base.join("scratch");
    fs::create_dir(&scratch_base).expect("mkdir scratch base");
    ScratchRoot::open(&scratch_base).expect("scratch")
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
    ImageConverter::new(converter, scratch(base))
}

#[cfg(unix)]
fn sips_converter(base: &Path) -> ImageConverter {
    let program = base.join("fake-sips");
    make_executable(
        &program,
        "#!/bin/sh\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"--out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nprintf x > \"$out\"\n",
    );
    let host = HostEnvironment {
        executable: std::env::current_exe().expect("current exe"),
        dev_override: None,
        os: OperatingSystem::MacOs,
        arch: Architecture::X86_64,
    };
    let ConverterAvailability::Available(converter) = locate_with_sips(&host, &program) else {
        panic!("fake sips must be available");
    };
    ImageConverter::new(converter, scratch(base))
}

#[cfg(unix)]
#[test]
fn default_conversion_has_no_deadline() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nexit 0\n");
    assert!(
        converter.timeout.is_none(),
        "the default must match Electron's no-timeout behavior"
    );
}

#[cfg(target_os = "linux")]
const READINESS_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(target_os = "linux")]
const EXIT_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(target_os = "linux")]
fn retryable_read(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
    )
}

/// Messages from the helper's readiness reader and from the conversion worker. Waiting on
/// both means an early helper exit is reported with its exit code instead of a timeout.
#[cfg(target_os = "linux")]
enum Ready {
    Pids(std::io::Result<String>),
    Finished(Result<ConvertedJpeg, ConvertError>),
}

/// The helper announces readiness by opening and writing `ready.pids.fifo`; the blocking
/// open/write is the notification, and the channel wait below is only the failure watchdog.
/// It inherits the socket's write end without naming it. Naming it was the flaw: CI's
/// `/bin/sh` is dash, whose redirection parser accepts only a single-digit descriptor
/// (`fixredir` in `parser.c`), so `1>&$fd` exits 2 with "Bad fd number" as soon as the
/// descriptor is 10 or higher — which depends on how many files the parallel tests hold
/// open. The socket is the liveness witness: every process in the helper's tree inherits
/// the write end, so EOF after a kill proves the whole tree is gone.
#[cfg(target_os = "linux")]
struct Readiness {
    reader: std::os::unix::net::UnixStream,
    writer: Option<std::os::unix::net::UnixStream>,
    extra: Option<std::os::fd::OwnedFd>,
}

#[cfg(target_os = "linux")]
impl Readiness {
    fn new(base: &Path, sender: std::sync::mpsc::Sender<Ready>) -> Self {
        use std::os::unix::net::UnixStream;

        let fifo = base.join("ready.pids.fifo");
        rustix::fs::mkfifoat(rustix::fs::CWD, fifo.as_path(), rustix::fs::Mode::from_raw_mode(0o600))
            .expect("create readiness fifo");
        // This thread blocks in open until the helper opens the write end, then reads the
        // pids; the test thread waits on the channel with READINESS_TIMEOUT as its watchdog.
        std::thread::Builder::new()
            .name("readiness-reader".into())
            .spawn(move || {
                let _ = sender.send(Ready::Pids(fs::read_to_string(&fifo)));
            })
            .expect("spawn readiness reader");

        let (reader, writer) = UnixStream::pair().expect("socket pair");
        // Short per-read timeout; `expect_eof` retries until its overall deadline.
        reader
            .set_read_timeout(Some(Duration::from_millis(500)))
            .expect("read timeout");
        let extra = rustix::io::dup(&writer).expect("duplicate liveness fd");
        rustix::io::fcntl_setfd(&extra, rustix::io::FdFlags::empty()).expect("clear close-on-exec");
        Self {
            reader,
            writer: Some(writer),
            extra: Some(extra),
        }
    }

    fn close_parent_ends(&mut self) {
        self.writer = None;
        self.extra = None;
    }

    fn expect_eof(&mut self) {
        use std::io::Read;
        let deadline = Instant::now() + EXIT_TIMEOUT;
        let mut byte = [0u8; 1];
        loop {
            match self.reader.read(&mut byte) {
                Ok(0) => return,
                Ok(_) => panic!("unexpected data on the readiness socket"),
                Err(error) if retryable_read(&error) => {
                    if Instant::now() >= deadline {
                        panic!("converter tree survived: no EOF after {EXIT_TIMEOUT:?}");
                    }
                }
                Err(error) => panic!("converter tree survived: {error}"),
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn helper_pids(receiver: &std::sync::mpsc::Receiver<Ready>) -> String {
    match receiver.recv_timeout(READINESS_TIMEOUT) {
        Ok(Ready::Pids(Ok(pids))) => pids.trim().to_owned(),
        Ok(Ready::Pids(Err(error))) => panic!("helper readiness failed: {error}"),
        Ok(Ready::Finished(result)) => panic!("conversion finished before readiness: {result:?}"),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("helper readiness timed out after {READINESS_TIMEOUT:?}")
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("readiness channel closed"),
    }
}

#[cfg(target_os = "linux")]
fn await_conversion(receiver: &std::sync::mpsc::Receiver<Ready>) -> Result<ConvertedJpeg, ConvertError> {
    loop {
        match receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(Ready::Finished(result)) => return result,
            Ok(Ready::Pids(_)) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("conversion did not stop in time"),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("conversion channel closed"),
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn timeout_kills_and_reaps_the_converter() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let base = tempdir().expect("tempdir");
    let body = "#!/bin/sh\ndir=$(dirname \"$0\")\nprintf '%s\\n' \"$$\" > \"$dir/ready.pids.fifo\"\nexec sleep 30\n";
    let signal = Arc::new(AtomicBool::new(false));
    let converter = fake_converter(base.path(), body).with_timeout_signal(signal.clone());
    let _guard = lock_exec();
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut readiness = Readiness::new(base.path(), sender.clone());
    let cancel = ConvertCancel::new();
    let worker_cancel = cancel.clone();
    let worker_sender = sender;
    let mut worker = Some(
        std::thread::Builder::new()
            .name("timeout-worker".into())
            .spawn(move || {
                let result = converter.convert_with(&worker_cancel, "tiff", b"input");
                let _ = worker_sender.send(Ready::Finished(result));
            })
            .expect("spawn conversion worker"),
    );
    let pid = helper_pids(&receiver);
    signal.store(true, Ordering::Release);
    readiness.close_parent_ends();
    let result = await_conversion(&receiver);
    if let Some(worker) = worker.take() {
        let _ = worker.join();
    }
    readiness.expect_eof();
    let error = result.expect_err("timeout");
    assert!(matches!(error, ConvertError::Timeout { .. }), "{error:?}");
    assert!(
        !Path::new(&format!("/proc/{}", pid.trim())).exists(),
        "helper was not reaped"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn cancel_kills_the_helpers_process_group() {
    let base = tempdir().expect("tempdir");
    let body = "#!/bin/sh\ndir=$(dirname \"$0\")\nsleep 30 &\nprintf '%s %s\\n' \"$$\" \"$!\" > \"$dir/ready.pids.fifo\"\nexec sleep 30\n";
    let converter = fake_converter(base.path(), body);
    let _guard = lock_exec();
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut readiness = Readiness::new(base.path(), sender.clone());
    let cancel = ConvertCancel::new();
    let worker_cancel = cancel.clone();
    let worker_sender = sender;
    let mut worker = Some(
        std::thread::Builder::new()
            .name("group-kill-worker".into())
            .spawn(move || {
                let result = converter.convert_with(&worker_cancel, "tiff", b"input");
                let _ = worker_sender.send(Ready::Finished(result));
            })
            .expect("spawn conversion worker"),
    );
    let pids = helper_pids(&receiver);
    let mut pids = pids.split_whitespace();
    let pid = pids.next().expect("direct helper pid");
    let descendant = pids.next().expect("descendant pid");
    assert!(!descendant.is_empty());
    cancel.cancel();
    readiness.close_parent_ends();
    let result = await_conversion(&receiver);
    if let Some(worker) = worker.take() {
        let _ = worker.join();
    }
    readiness.expect_eof();
    let error = result.expect_err("cancelled");
    assert!(matches!(error, ConvertError::Cancelled), "{error:?}");
    assert!(
        !Path::new(&format!("/proc/{}", pid.trim())).exists(),
        "helper was not reaped"
    );
}

#[cfg(unix)]
#[test]
fn conversion_observes_its_deadline_while_the_root_lock_is_busy() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nexec sleep 30\n").with_timeout(Duration::from_millis(50));
    let _guard = lock_exec();
    let held = crate::scratch::hold_root_lock_for_test(converter.scratch.path());
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("deadline-root-lock".into())
        .spawn(move || {
            let result = converter.convert("tiff", b"input");
            let _ = sender.send(result);
        })
        .expect("spawn deadline worker");
    let result = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("conversion must observe its deadline while the root lock is busy");
    drop(held);
    let error = result.expect_err("deadline");
    assert!(matches!(error, ConvertError::Timeout { .. }), "{error:?}");
    worker.join().expect("join");
}

#[cfg(unix)]
#[test]
fn conversion_observes_cancellation_while_the_root_lock_is_busy() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nexec sleep 30\n");
    let _guard = lock_exec();
    let held = crate::scratch::hold_root_lock_for_test(converter.scratch.path());
    let cancel = ConvertCancel::new();
    let worker_cancel = cancel.clone();
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("cancel-root-lock".into())
        .spawn(move || {
            let result = converter.convert_with(&worker_cancel, "tiff", b"input");
            let _ = sender.send(result);
        })
        .expect("spawn cancellation worker");
    std::thread::sleep(Duration::from_millis(50));
    cancel.cancel();
    let result = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("conversion must observe cancellation while the root lock is busy");
    drop(held);
    assert!(matches!(result, Err(ConvertError::Cancelled)), "{result:?}");
    worker.join().expect("join");
}

#[cfg(unix)]
#[test]
fn pre_cancelled_conversion_returns_cancelled() {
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
fn empty_output_is_refused() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nexit 0\n");
    let _guard = lock_exec();
    let error = converter.convert("psd", b"input").expect_err("empty output");
    assert!(matches!(error, ConvertError::EmptyOutput { .. }), "{error:?}");
}

#[cfg(unix)]
#[test]
fn vips_output_is_a_0600_file_backed_result() {
    use std::os::unix::fs::PermissionsExt;
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nprintf x > \"$3\"\n");
    let _guard = lock_exec();
    let converted = converter.convert("jp2", b"input").expect("conversion");
    assert_eq!(converted.len(), 1);
    assert_eq!(
        fs::metadata(converted.path()).expect("metadata").permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(converted.read_all().expect("read"), b"x");
}

#[cfg(target_os = "linux")]
#[test]
fn output_is_0600_before_the_helper_writes() {
    let base = tempdir().expect("tempdir");
    let marker = base.path().join("mode.txt");
    let body = "#!/bin/sh\nstat -c %a \"$3\" > \"$(dirname \"$0\")/mode.txt\"\nprintf x > \"$3\"\n";
    let converter = fake_converter(base.path(), body);
    let _guard = lock_exec();
    let converted = converter.convert("jp2", b"input").expect("conversion");
    assert_eq!(fs::read_to_string(marker).expect("mode"), "600\n");
    assert_eq!(converted.read_all().expect("read"), b"x");
}

#[cfg(unix)]
#[test]
fn sips_out_path_is_a_0600_file_backed_result() {
    use std::os::unix::fs::PermissionsExt;
    let base = tempdir().expect("tempdir");
    let converter = sips_converter(base.path());
    let _guard = lock_exec();
    let converted = converter.convert("heic", b"input").expect("conversion");
    assert_eq!(converted.read_all().expect("read"), b"x");
    assert_eq!(
        fs::metadata(converted.path()).expect("metadata").permissions().mode() & 0o777,
        0o600
    );
}

#[cfg(unix)]
#[test]
fn symlinked_output_is_refused() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nrm \"$3\"\nln -s /etc/passwd \"$3\"\n");
    let _guard = lock_exec();
    let error = converter.convert("psd", b"input").expect_err("symlink output");
    assert!(matches!(error, ConvertError::UnsafeOutput { .. }), "{error:?}");
}

#[cfg(unix)]
#[test]
fn directory_output_is_refused() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nrm \"$3\"\nmkdir \"$3\"\n");
    let _guard = lock_exec();
    let error = converter.convert("psd", b"input").expect_err("directory output");
    assert!(matches!(error, ConvertError::UnsafeOutput { .. }), "{error:?}");
}

#[cfg(unix)]
#[test]
fn cleanup_failure_does_not_discard_a_good_conversion() {
    let base = tempdir().expect("tempdir");
    let converter = fake_converter(base.path(), "#!/bin/sh\nprintf x > \"$3\"\n");
    let _guard = lock_exec();
    let converted = converter.convert("tiff", b"input").expect("conversion");
    let session = converted.path().parent().expect("session parent").to_path_buf();
    assert_eq!(converted.read_all().expect("read"), b"x");
    crate::scratch::fail_next_removal();
    drop(converted);
    assert!(session.exists(), "the failed removal is left for the startup sweep");
    drop(converter);
    let _ = ScratchRoot::prepare(&base.path().join("scratch"));
    assert!(!session.exists(), "startup sweep reclaims the session");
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
        if heic_required() {
            panic!("real vips helper is required in CI; stage it with scripts/fetch-vips.py");
        }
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
    let converter = ImageConverter::new(converter, ScratchRoot::open(&scratch_base).expect("scratch"));
    let mut fixtures = vec![("tiff", tiff)];
    fixtures.extend(heic.map(|path| ("heic", path)));
    for (extension, path) in fixtures {
        let input = fs::read(path).expect("read fixture");
        let _guard = lock_exec();
        let converted = converter.convert(extension, &input).expect("convert");
        assert!(!converted.is_empty());
        assert!(
            converted
                .read_all()
                .expect("read jpeg")
                .starts_with(&[0xff, 0xd8, 0xff])
        );
    }
}

/// Slice 9 (#62): the same conversions through the bundled layout
/// (`<exe dir>/helpers/vips`), with no dev override. A same-directory
/// `<exe dir>/vips` decoy is present; the assertions pin the resolved
/// program to `helpers/vips`.
#[cfg(target_os = "linux")]
#[test]
fn bundled_vips_converts_tiff_and_heic_to_jpeg() {
    let Some(staged) = real_vips_path() else {
        if heic_required() {
            panic!("real vips helper is required in CI; stage it with scripts/fetch-vips.py");
        }
        eprintln!(
            "skipping bundled vips conversion test: helper absent; run `python3 -I scripts/fetch-vips.py fetch --target linux-x86_64`"
        );
        return;
    };
    let fixtures = tempdir().expect("tempdir");
    let base = fixtures.path().join("base.v");
    let png = fixtures.path().join("base.png");
    let tiff = fixtures.path().join("tiny.tiff");
    let heic = fixtures.path().join("tiny.heic");
    let base_str = base.to_str().expect("utf8 path");
    let png_str = png.to_str().expect("utf8 path");
    let tiff_str = tiff.to_str().expect("utf8 path");
    run_vips(&staged, &["black", base_str, "32", "32"]);
    run_vips(&staged, &["copy", base_str, tiff_str]);
    run_vips(&staged, &["copy", base_str, png_str]);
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

    let app_dir = fixtures.path().join("app");
    let bundled = app_dir.join("helpers").join("vips");
    fs::create_dir_all(bundled.parent().expect("helpers dir")).expect("mkdir helpers");
    fs::copy(&staged, &bundled).expect("copy bundled helper");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&bundled, fs::Permissions::from_mode(0o755)).expect("chmod bundled helper");
    }
    fs::write(app_dir.join("vips"), "#!/bin/sh\nexit 99\n").expect("write decoy");
    let host = HostEnvironment {
        executable: app_dir.join("ente-desktop"),
        dev_override: None,
        os: OperatingSystem::Linux,
        arch: Architecture::X86_64,
    };
    let ConverterAvailability::Available(converter) = locate(&host) else {
        panic!("bundled vips must resolve");
    };
    assert_eq!(converter.location(), ProgramLocation::Bundled);
    assert_eq!(converter.program(), bundled.as_path());

    let scratch_base = fixtures.path().join("scratch");
    fs::create_dir(&scratch_base).expect("mkdir scratch");
    let converter = ImageConverter::new(converter, ScratchRoot::open(&scratch_base).expect("scratch"));
    let mut fixtures = vec![("tiff", tiff)];
    fixtures.extend(heic.map(|path| ("heic", path)));
    for (extension, path) in fixtures {
        let input = fs::read(path).expect("read fixture");
        let _guard = lock_exec();
        let converted = converter.convert(extension, &input).expect("convert");
        assert!(!converted.is_empty());
        assert!(
            converted
                .read_all()
                .expect("read jpeg")
                .starts_with(&[0xff, 0xd8, 0xff])
        );
    }
}
