//! Headless vips/sips conversion to JPEG for the formats Electron converts.
//!
//! Official rev `82415edd33928745d9b0ac1b2eccbe6755d7ee7d`:
//! - `web/packages/media/formats.ts:4-21` lists the conversion extensions; `:26-29` also
//!   treats `heif` as HEIC (the official gate misses that one).
//! - `desktop/src/main/services/image.ts:12-31,33-61` writes a 0600 input, runs
//!   `vips copy <in> <out>` (Linux/Windows) or `sips -s format jpeg <in> --out <out>`
//!   (macOS), and deletes both files in `finally`. Electron applies no size cap and no
//!   timeout (`electron.ts:36`, `execAsync`).
//! - `desktop/src/main/utils/temp.ts:10-24` validates the private 0700 temp directory.
//! - `web/packages/gallery/services/convert-core.ts:29-56` falls back to the original blob
//!   on conversion failure. Our native backend does not decode these formats, so this module
//!   never refuses on output size; the caller owns cancellation and memory budgeting.
//!
//! This module runs on the caller's worker thread and blocks until the helper exits or is
//! cancelled. Never call it from the UI thread. Every attempt uses a fresh
//! [`crate::scratch::ScratchSession`], so input and output are 0600 files deleted on drop;
//! [`ScratchRoot::prepare`] sweeps leftovers at startup.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::converter::{Converter, ConverterAvailability, UnavailableReason, locate_current};
use crate::scratch::{ScratchError, ScratchRoot, ScratchSession};

const WAIT_SLICE: Duration = Duration::from_millis(10);
static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

/// Every extension in the official conversion list (`formats.ts:4-21`), plus `heif`, which
/// Electron's `needsJPEGConversion` gate misses but `isHEICExtension` accepts (`:26-29`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConversionFormat {
    Heic,
    Heif,
    Arw,
    Cr2,
    Cr3,
    Dng,
    Jp2,
    Nef,
    Nrw,
    Orf,
    Pef,
    Psd,
    Raf,
    Rw2,
    Srw,
    Tif,
    Tiff,
}

impl ConversionFormat {
    pub fn from_extension(extension: &str) -> Option<Self> {
        let extension = extension.to_ascii_lowercase();
        let format = match extension.as_str() {
            "heic" => Self::Heic,
            "heif" => Self::Heif,
            "arw" => Self::Arw,
            "cr2" => Self::Cr2,
            "cr3" => Self::Cr3,
            "dng" => Self::Dng,
            "jp2" => Self::Jp2,
            "nef" => Self::Nef,
            "nrw" => Self::Nrw,
            "orf" => Self::Orf,
            "pef" => Self::Pef,
            "psd" => Self::Psd,
            "raf" => Self::Raf,
            "rw2" => Self::Rw2,
            "srw" => Self::Srw,
            "tif" => Self::Tif,
            "tiff" => Self::Tiff,
            _ => return None,
        };
        Some(format)
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Heic => "heic",
            Self::Heif => "heif",
            Self::Arw => "arw",
            Self::Cr2 => "cr2",
            Self::Cr3 => "cr3",
            Self::Dng => "dng",
            Self::Jp2 => "jp2",
            Self::Nef => "nef",
            Self::Nrw => "nrw",
            Self::Orf => "orf",
            Self::Pef => "pef",
            Self::Psd => "psd",
            Self::Raf => "raf",
            Self::Rw2 => "rw2",
            Self::Srw => "srw",
            Self::Tif => "tif",
            Self::Tiff => "tiff",
        }
    }
}

/// Cancellation shared with another thread. Cancelling an attempt that already finished
/// changes nothing.
#[derive(Clone, Default)]
pub struct ConvertCancel(Arc<AtomicBool>);

impl ConvertCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// A converted JPEG backed by a 0600 file inside its own scratch session.
///
/// The caller must charge [`Self::len`] against its memory budget before [`Self::read_all`];
/// the future viewer should stream [`Self::open`] instead. Dropping this value removes the
/// session best-effort; the startup sweep reclaims a failed removal.
pub struct ConvertedJpeg {
    _session: ScratchSession,
    path: PathBuf,
    len: u64,
}

impl ConvertedJpeg {
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn open(&self) -> Result<File, ConvertError> {
        File::open(&self.path).map_err(|error| ConvertError::Io {
            action: "open converted jpeg",
            path: self.path.clone(),
            source: error,
        })
    }

    /// Convenience for tests and small callers; charge `len()` first.
    pub fn read_all(&self) -> Result<Vec<u8>, ConvertError> {
        let len = usize::try_from(self.len).map_err(|_| ConvertError::Io {
            action: "read converted jpeg",
            path: self.path.clone(),
            source: io::Error::new(io::ErrorKind::InvalidData, "converted jpeg length exceeds usize"),
        })?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|error| ConvertError::Io {
            action: "read converted jpeg",
            path: self.path.clone(),
            source: io::Error::other(error),
        })?;
        bytes.resize(len, 0);
        self.open()?.read_exact(&mut bytes).map_err(|error| ConvertError::Io {
            action: "read converted jpeg",
            path: self.path.clone(),
            source: error,
        })?;
        Ok(bytes)
    }
}

impl std::fmt::Debug for ConvertedJpeg {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ConvertedJpeg")
            .field("path", &self.path)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub enum ConvertError {
    Unavailable(UnavailableReason),
    UnsupportedFormat {
        extension: String,
    },
    Scratch(ScratchError),
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    Timeout {
        limit: Duration,
    },
    Cancelled,
    NonZeroExit {
        code: Option<i32>,
    },
    UnsafeOutput {
        path: PathBuf,
    },
    EmptyOutput {
        path: PathBuf,
    },
}

impl std::fmt::Display for ConvertError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(reason) => write!(formatter, "converter unavailable: {reason:?}"),
            Self::UnsupportedFormat { extension } => write!(formatter, "unsupported conversion input: {extension}"),
            Self::Scratch(error) => write!(formatter, "converter scratch: {error}"),
            Self::Io { action, path, source } => write!(formatter, "cannot {action} {}: {source}", path.display()),
            Self::Timeout { limit } => write!(formatter, "converter timed out after {limit:?}"),
            Self::Cancelled => formatter.write_str("converter cancelled"),
            Self::NonZeroExit { code } => write!(formatter, "converter exited with {code:?}"),
            Self::UnsafeOutput { path } => {
                write!(formatter, "converter output is not a regular file: {}", path.display())
            }
            Self::EmptyOutput { path } => write!(formatter, "converter wrote no output: {}", path.display()),
        }
    }
}

impl std::error::Error for ConvertError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Scratch(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            Self::Unavailable(_)
            | Self::UnsupportedFormat { .. }
            | Self::Timeout { .. }
            | Self::Cancelled
            | Self::NonZeroExit { .. }
            | Self::UnsafeOutput { .. }
            | Self::EmptyOutput { .. } => None,
        }
    }
}

impl From<ScratchError> for ConvertError {
    fn from(error: ScratchError) -> Self {
        Self::Scratch(error)
    }
}

/// Converts one image to JPEG with the already-resolved helper and private scratch root.
/// The synchronous call belongs on the viewer's decode/worker lane, never the UI thread.
pub struct ImageConverter {
    converter: Converter,
    scratch: ScratchRoot,
    timeout: Option<Duration>,
    #[cfg(test)]
    timeout_signal: Option<Arc<AtomicBool>>,
}

impl ImageConverter {
    /// Open the scratch leaf, best-effort sweep stale unlocked sessions, and resolve the
    /// helper. Opening never waits for a held sweep. Live sessions/results hold an
    /// `owner.lock`, so a second `locate` cannot delete them.
    pub fn locate(base: &Path) -> Result<Self, ConvertError> {
        let converter = match locate_current() {
            ConverterAvailability::Available(converter) => converter,
            ConverterAvailability::Unavailable(reason) => return Err(ConvertError::Unavailable(reason)),
        };
        let scratch = ScratchRoot::open(base)?;
        Ok(Self {
            converter,
            scratch,
            timeout: None,
            #[cfg(test)]
            timeout_signal: None,
        })
    }

    pub fn new(converter: Converter, scratch: ScratchRoot) -> Self {
        Self {
            converter,
            scratch,
            timeout: None,
            #[cfg(test)]
            timeout_signal: None,
        }
    }

    /// Optional explicit deadline. The default is no deadline, matching Electron; callers
    /// should normally rely on [`ConvertCancel`] on supersede/close (see #31).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_timeout_signal(mut self, signal: Arc<AtomicBool>) -> Self {
        self.timeout_signal = Some(signal);
        self
    }

    pub fn convert(&self, extension: &str, input: &[u8]) -> Result<ConvertedJpeg, ConvertError> {
        self.convert_with(&ConvertCancel::new(), extension, input)
    }

    /// Convert `input` with the official extension. The returned JPEG owns the scratch
    /// session; charge its `len()` against your memory budget before reading it. The caller
    /// owns cancellation: cancel on supersede, viewer close or engine shutdown (#31).
    ///
    /// On Unix the scratch is plaintext 0600 inside a 0700 directory; on Windows it inherits
    /// the base directory's ACLs, so the base must be trusted and restrictive. It is swept at
    /// startup. Do not pass private media until the #62 encrypted/non-persistent backing lands.
    pub fn convert_with(
        &self,
        cancel: &ConvertCancel,
        extension: &str,
        input: &[u8],
    ) -> Result<ConvertedJpeg, ConvertError> {
        if cancel.is_cancelled() {
            return Err(ConvertError::Cancelled);
        }
        let format = ConversionFormat::from_extension(extension).ok_or_else(|| ConvertError::UnsupportedFormat {
            extension: extension.to_owned(),
        })?;
        let started = Instant::now();
        if let Some(timeout) = self.timeout
            && started.elapsed() >= timeout
        {
            return Err(ConvertError::Timeout { limit: timeout });
        }
        let attempt = NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed);
        let label = format!("convert-{}-{attempt}", std::process::id());
        // Session creation waits for the root lock in short, non-blocking attempts so
        // cancellation/deadline are observed while a sweep or another attempt owns it.
        let session = loop {
            if cancel.is_cancelled() {
                return Err(ConvertError::Cancelled);
            }
            if let Some(timeout) = self.timeout
                && started.elapsed() >= timeout
            {
                return Err(ConvertError::Timeout { limit: timeout });
            }
            match self.scratch.try_session(&label)? {
                Some(session) => break session,
                None => std::thread::sleep(WAIT_SLICE),
            }
        };
        if cancel.is_cancelled() {
            return Err(ConvertError::Cancelled);
        }
        if let Some(timeout) = self.timeout
            && started.elapsed() >= timeout
        {
            return Err(ConvertError::Timeout { limit: timeout });
        }
        let input_name = format!("input.{}", format.extension());
        write_input(&session, &input_name, input)?;
        let output_name = "output.jpeg";
        let output = session.create_file(output_name)?;
        drop(output);
        let input_path = session.path().join(&input_name);
        let output_path = session.path().join(output_name);
        let mut command = self.converter.conversion_command(&input_path, &output_path);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if cancel.is_cancelled() {
            return Err(ConvertError::Cancelled);
        }
        if let Some(timeout) = self.timeout
            && started.elapsed() >= timeout
        {
            return Err(ConvertError::Timeout { limit: timeout });
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(|error| ConvertError::Io {
            action: "spawn converter",
            path: self.converter.program().to_path_buf(),
            source: error,
        })?;
        let outcome = self.wait_for_child(&mut child, cancel, attempt, started)?;
        if !outcome.success {
            return Err(ConvertError::NonZeroExit { code: outcome.code });
        }
        finish_output(session, output_path)
    }

    fn wait_for_child(
        &self,
        child: &mut Child,
        cancel: &ConvertCancel,
        attempt: u64,
        started: Instant,
    ) -> Result<ExitOutcome, ConvertError> {
        let mut state = ProcessState::NotStarted;
        let _ = step(&mut state, ProcessEvent::Spawn { attempt });
        loop {
            if cancel.is_cancelled() {
                let effects = step(&mut state, ProcessEvent::Cancel { attempt });
                let cause = stop_cause(&state);
                reap(child, &mut state, effects, attempt, self.converter.program())?;
                return Err(stop_error(cause, self.timeout));
            }
            let signal_expired = {
                #[cfg(test)]
                {
                    self.timeout_signal
                        .as_ref()
                        .is_some_and(|signal| signal.load(Ordering::Acquire))
                }
                #[cfg(not(test))]
                {
                    false
                }
            };
            let expired = self.timeout.is_some_and(|timeout| started.elapsed() >= timeout) || signal_expired;
            if expired {
                let effects = step(&mut state, ProcessEvent::Deadline { attempt });
                let cause = stop_cause(&state);
                reap(child, &mut state, effects, attempt, self.converter.program())?;
                return Err(stop_error(cause, self.timeout));
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    let _ = step(&mut state, ProcessEvent::Exit { attempt });
                    return Ok(ExitOutcome::from(status));
                }
                Ok(None) => std::thread::sleep(WAIT_SLICE),
                Err(error) => {
                    kill_child(child);
                    let _ = child.wait();
                    return Err(ConvertError::Io {
                        action: "wait for converter",
                        path: self.converter.program().to_path_buf(),
                        source: error,
                    });
                }
            }
        }
    }
}

fn write_input(session: &ScratchSession, name: &str, input: &[u8]) -> Result<(), ConvertError> {
    let mut file = session.create_file(name)?;
    file.write_all(input).map_err(|error| ConvertError::Io {
        action: "write converter input",
        path: session.path().join(name),
        source: error,
    })?;
    file.flush().map_err(|error| ConvertError::Io {
        action: "flush converter input",
        path: session.path().join(name),
        source: error,
    })
}

fn finish_output(session: ScratchSession, path: PathBuf) -> Result<ConvertedJpeg, ConvertError> {
    let metadata = fs::symlink_metadata(&path).map_err(|error| ConvertError::Io {
        action: "inspect converter output",
        path: path.clone(),
        source: error,
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(ConvertError::UnsafeOutput { path });
    }
    if metadata.len() == 0 {
        return Err(ConvertError::EmptyOutput { path });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(|error| ConvertError::Io {
            action: "privatise converter output",
            path: path.clone(),
            source: error,
        })?;
    }
    Ok(ConvertedJpeg {
        _session: session,
        path,
        len: metadata.len(),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ExitOutcome {
    success: bool,
    code: Option<i32>,
}

impl From<std::process::ExitStatus> for ExitOutcome {
    fn from(status: std::process::ExitStatus) -> Self {
        Self {
            success: status.success(),
            code: status.code(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StopCause {
    Timeout,
    Cancel,
}

#[derive(Debug)]
enum ProcessState {
    NotStarted,
    Running { attempt: u64 },
    Stopping { attempt: u64, cause: StopCause },
    Reaped,
}

#[derive(Clone, Copy, Debug)]
enum ProcessEvent {
    Spawn { attempt: u64 },
    Exit { attempt: u64 },
    Deadline { attempt: u64 },
    Cancel { attempt: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProcessEffect {
    Wait,
    Kill,
    Reap,
}

// reason: the process lifecycle table is exhaustive over these enums; unhandled pairs are explicit.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn step(state: &mut ProcessState, event: ProcessEvent) -> Vec<ProcessEffect> {
    match state {
        ProcessState::NotStarted => match event {
            ProcessEvent::Spawn { attempt } => {
                *state = ProcessState::Running { attempt };
                vec![ProcessEffect::Wait]
            }
            ProcessEvent::Exit { .. } | ProcessEvent::Deadline { .. } | ProcessEvent::Cancel { .. } => vec![],
        },
        ProcessState::Running { attempt } => {
            let current = *attempt;
            match event {
                ProcessEvent::Spawn { .. } => vec![],
                ProcessEvent::Exit { attempt } if attempt == current => {
                    *state = ProcessState::Reaped;
                    vec![]
                }
                ProcessEvent::Exit { .. } => vec![],
                ProcessEvent::Deadline { attempt } if attempt == current => {
                    *state = ProcessState::Stopping {
                        attempt,
                        cause: StopCause::Timeout,
                    };
                    vec![ProcessEffect::Kill, ProcessEffect::Reap]
                }
                ProcessEvent::Deadline { .. } => vec![],
                ProcessEvent::Cancel { attempt } if attempt == current => {
                    *state = ProcessState::Stopping {
                        attempt,
                        cause: StopCause::Cancel,
                    };
                    vec![ProcessEffect::Kill, ProcessEffect::Reap]
                }
                ProcessEvent::Cancel { .. } => vec![],
            }
        }
        ProcessState::Stopping { attempt, .. } => {
            let current = *attempt;
            match event {
                ProcessEvent::Spawn { .. } | ProcessEvent::Deadline { .. } | ProcessEvent::Cancel { .. } => vec![],
                ProcessEvent::Exit { attempt } if attempt == current => {
                    *state = ProcessState::Reaped;
                    vec![]
                }
                ProcessEvent::Exit { .. } => vec![],
            }
        }
        ProcessState::Reaped => match event {
            ProcessEvent::Spawn { .. }
            | ProcessEvent::Exit { .. }
            | ProcessEvent::Deadline { .. }
            | ProcessEvent::Cancel { .. } => vec![],
        },
    }
}

fn stop_cause(state: &ProcessState) -> StopCause {
    match state {
        ProcessState::Stopping { cause, .. } => *cause,
        ProcessState::NotStarted | ProcessState::Running { .. } | ProcessState::Reaped => StopCause::Timeout,
    }
}

fn stop_error(cause: StopCause, timeout: Option<Duration>) -> ConvertError {
    match cause {
        StopCause::Timeout => ConvertError::Timeout {
            limit: timeout.unwrap_or_default(),
        },
        StopCause::Cancel => ConvertError::Cancelled,
    }
}

/// On Unix the helper owns its own process group (set at spawn), so this kills the whole
/// converter tree. Windows has no process groups here, so only the direct helper is killed.
fn kill_child(child: &mut Child) {
    #[cfg(unix)]
    {
        use rustix::process::{Pid, Signal, kill_process_group};
        if let Ok(raw) = i32::try_from(child.id())
            && let Some(pid) = Pid::from_raw(raw)
        {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
    let _ = child.kill();
}

fn reap(
    child: &mut Child,
    state: &mut ProcessState,
    effects: Vec<ProcessEffect>,
    attempt: u64,
    program: &Path,
) -> Result<(), ConvertError> {
    for effect in effects {
        match effect {
            ProcessEffect::Wait => {}
            ProcessEffect::Kill => kill_child(child),
            ProcessEffect::Reap => {
                child.wait().map_err(|error| ConvertError::Io {
                    action: "reap converter",
                    path: program.to_path_buf(),
                    source: error,
                })?;
                let _ = step(state, ProcessEvent::Exit { attempt });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "convert_tests.rs"]
mod tests;
