//! Shared fixture helpers for the `ente-video` integration tests: watchdogs and the `ffmpeg` CLI.
// reason: each integration-test binary compiles this module but uses only some of its helpers.
#![allow(dead_code)]

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Whole-test budget: every test body runs under it, so a hang anywhere (open, a drain, stop)
/// fails the test instead of wedging CI.
pub const TEST_LIMIT: Duration = Duration::from_secs(120);
/// Budget for one `ffmpeg` CLI run; on expiry the test fails and the child is killed and reaped.
const FFMPEG_LIMIT: Duration = Duration::from_secs(60);

/// Runs `f` on its own thread and fails the test if it outlives `timeout`. On a timeout the body
/// thread is abandoned, not killed: any decode session it holds keeps its admission slot, so a later
/// `open` in the same test binary may see `Busy`. The first failure is the one to read.
pub fn run_with_timeout<T: Send + 'static>(
    label: &'static str,
    timeout: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let spawn = |name: String, body: Box<dyn FnOnce() + Send>| {
        std::thread::Builder::new()
            .name(name)
            .spawn(body)
            .unwrap_or_else(|e| panic!("{label} spawn failed: {e}"))
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let body = spawn(label.into(), Box::new(move || drop(tx.send(f()))));
    // An observer joins the body, so one deadline also covers its thread-local destructors (`join` waits on them).
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    spawn(
        format!("{label}-join"),
        Box::new(move || drop(done_tx.send(body.join()))),
    );
    match done_rx.recv_timeout(timeout) {
        // The body panicked: re-raise its own message rather than reporting a timeout.
        Ok(Err(e)) => std::panic::resume_unwind(e),
        Ok(Ok(())) => rx
            .try_recv()
            .unwrap_or_else(|_| panic!("{label} exited without a result")),
        Err(_) => panic!("{label} timed out after {timeout:?}"),
    }
}

/// Kills (if still running) and reaps the child on every exit path, including errors and panics.
struct Reaped(Child);
impl Drop for Reaped {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

/// Runs `cmd` to completion under [`FFMPEG_LIMIT`]. Stdout and stderr go to one unnamed temp file
/// (returned as `stderr`), so no pipe can block the child and no reader outlives the deadline.
fn output_with_deadline(cmd: &mut Command) -> std::io::Result<Output> {
    // Only spawning `ffmpeg` may report `NotFound` (CLI absent); a log-file failure must fail the test, not skip it.
    let mut log = tempfile::tempfile().unwrap_or_else(|e| panic!("ffmpeg log tempfile: {e}"));
    let sinks = (log.try_clone(), log.try_clone());
    let (Ok(stdout_sink), Ok(stderr_sink)) = sinks else {
        panic!("ffmpeg log handles")
    };
    let mut child = Reaped(
        cmd.stdin(Stdio::null())
            .stdout(stdout_sink)
            .stderr(stderr_sink)
            .spawn()?,
    );
    let deadline = Instant::now() + FFMPEG_LIMIT;
    let status = loop {
        if let Some(status) = child.0.try_wait()? {
            break status;
        }
        assert!(Instant::now() < deadline, "ffmpeg {cmd:?} exceeded {FFMPEG_LIMIT:?}");
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut stderr = Vec::new();
    if let Err(e) = log.seek(SeekFrom::Start(0)).and_then(|_| log.read_to_end(&mut stderr)) {
        panic!("read ffmpeg log: {e}");
    }
    Ok(Output {
        status,
        stdout: Vec::new(),
        stderr,
    })
}

pub fn has_ffmpeg_cli() -> bool {
    ffmpeg_help().is_some()
}

/// Whether the `ffmpeg` CLI accepts `option` (e.g. `display_rotation`, added in FFmpeg 6.0); `None` when the
/// CLI is absent. Probing the option itself, not the version banner, also handles git snapshots.
pub fn ffmpeg_supports(option: &str) -> Option<bool> {
    ffmpeg_help().map(|help| help.contains(&format!("-{option}")))
}

fn ffmpeg_help() -> Option<String> {
    match output_with_deadline(Command::new("ffmpeg").args(["-hide_banner", "-h", "full"])) {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(
                out.status.success(),
                "ffmpeg -h full exited with {}: {text}",
                out.status
            );
            Some(text)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => panic!("ffmpeg -h full failed to launch: {e}"),
    }
}

pub fn run_ffmpeg(args: &[&str], out_path: &Path) -> Vec<u8> {
    let output = match output_with_deadline(Command::new("ffmpeg").arg("-y").args(args).arg(out_path)) {
        Ok(out) => out,
        Err(e) => panic!("ffmpeg CLI failed to launch: {e}"),
    };
    assert!(
        output.status.success(),
        "ffmpeg {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    match std::fs::read(out_path) {
        Ok(bytes) => bytes,
        Err(e) => panic!("read generated fixture: {e}"),
    }
}
