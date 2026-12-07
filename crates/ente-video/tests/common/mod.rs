//! Shared fixture helpers for the `ente-video` integration tests: watchdogs and the `ffmpeg` CLI.
// reason: each integration-test binary compiles this module but uses only some of its helpers.
#![allow(dead_code)]

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::RecvTimeoutError;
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
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name(label.into()).spawn(move || {
        let _ = tx.send(f());
    });
    let h = spawned.unwrap_or_else(|e| panic!("{label} spawn failed: {e}"));
    match rx.recv_timeout(timeout) {
        Ok(val) => {
            if let Err(e) = h.join() {
                std::panic::resume_unwind(e);
            }
            val
        }
        // The body panicked: re-raise its own message rather than reporting a timeout.
        Err(RecvTimeoutError::Disconnected) => match h.join() {
            Err(e) => std::panic::resume_unwind(e),
            Ok(()) => panic!("{label} exited without a result"),
        },
        Err(RecvTimeoutError::Timeout) => panic!("{label} timed out after {timeout:?}"),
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
    let mut log = tempfile::tempfile()?;
    let (stdout_sink, stderr_sink) = (log.try_clone()?, log.try_clone()?);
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
    log.seek(SeekFrom::Start(0))?;
    log.read_to_end(&mut stderr)?;
    Ok(Output {
        status,
        stdout: Vec::new(),
        stderr,
    })
}

pub fn has_ffmpeg_cli() -> bool {
    ffmpeg_version().is_some()
}

/// `Some(major)` when the `ffmpeg` CLI is on `PATH`; the major is `u32::MAX` for builds that report
/// no release number (git snapshots such as `N-113000-g...`), which are newer than any release.
pub fn ffmpeg_version() -> Option<u32> {
    match output_with_deadline(Command::new("ffmpeg").arg("-version")) {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success(),
                "ffmpeg -version exited with {}: {text}",
                out.status
            );
            Some(parse_major(&text))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => panic!("ffmpeg -version failed to launch: {e}"),
    }
}

/// Major release from `ffmpeg version 7.1.1 ...` or `ffmpeg version n6.1 ...`.
fn parse_major(version_output: &str) -> u32 {
    let word = version_output.split_whitespace().nth(2).unwrap_or("");
    let digits: String = word
        .trim_start_matches('n')
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().unwrap_or(u32::MAX)
}

#[test]
fn parse_major_reads_release_tags_and_treats_snapshots_as_newest() {
    assert_eq!(parse_major("ffmpeg version 7.1.1 Copyright (c) 2000-2025"), 7);
    assert_eq!(parse_major("ffmpeg version n6.1.2 Copyright"), 6);
    assert_eq!(parse_major("ffmpeg version 4.4.2-0ubuntu0.22.04.1 Copyright"), 4);
    assert_eq!(parse_major("ffmpeg version N-113000-gabcdef Copyright"), u32::MAX);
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
