//! Headless vips/sips conversion to JPEG for the formats Electron converts.
//!
//! Official rev `82415edd33928745d9b0ac1b2eccbe6755d7ee7d`:
//! - `web/packages/media/formats.ts:4-21` lists the conversion extensions; `:26-29` also
//!   treats `heif` as HEIC.
//! - `desktop/src/main/services/image.ts:12-31,33-61` writes a 0600 input, runs
//!   `vips copy <in> <out>` (Linux/Windows) or `sips -s format jpeg <in> --out <out>`
//!   (macOS), and deletes both files in `finally`.
//! - `desktop/src/main/utils/temp.ts:10-24` validates the private 0700 temp directory.
//!
//! This module runs on the caller's worker thread and blocks until the helper exits,
//! times out, or is cancelled. Never call it from the UI thread. Every attempt uses a fresh
//! [`crate::scratch::ScratchSession`], so input and output are 0600 files deleted on drop;
//! [`crate::scratch::ScratchRoot::prepare`] sweeps leftovers at startup.
//!
//! The output bound ([`MAX_OUTPUT_BYTES`]) and deadline ([`DEFAULT_TIMEOUT`]) are deliberate
//! resource bounds, not Electron parity: a conversion that exceeds them returns a typed
//! error and leaves the native backend to handle the image.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::converter::{Converter, ConverterAvailability, UnavailableReason, locate_current};
use crate::scratch::{ScratchError, ScratchRoot, ScratchSession};

/// Default conversion deadline. Long enough for a large RAW, short enough to reap a stuck
/// loader; the caller can override it with [`ImageConverter::with_timeout`].
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
/// Default output cap. A JPEG larger than this is refused with [`ConvertError::OversizeOutput`].
pub const MAX_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;
const WAIT_SLICE: Duration = Duration::from_millis(10);
static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

/// Every extension in the official conversion list, plus `heif` from `isHEICExtension`.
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
    OversizeOutput {
        limit: u64,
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
            Self::OversizeOutput { limit } => write!(formatter, "converter output exceeds {limit} bytes"),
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
            | Self::OversizeOutput { .. } => None,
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
    timeout: Duration,
    max_output: u64,
}

impl ImageConverter {
    /// Resolve the helper and prepare/sweep the scratch root. This is the production
    /// constructor used at viewer startup; [`Self::new`] takes already prepared parts.
    pub fn locate(base: &Path) -> Result<Self, ConvertError> {
        let converter = match locate_current() {
            ConverterAvailability::Available(converter) => converter,
            ConverterAvailability::Unavailable(reason) => return Err(ConvertError::Unavailable(reason)),
        };
        let scratch = ScratchRoot::prepare(base)?;
        Ok(Self {
            converter,
            scratch,
            timeout: DEFAULT_TIMEOUT,
            max_output: MAX_OUTPUT_BYTES,
        })
    }

    pub fn new(converter: Converter, scratch: ScratchRoot) -> Self {
        Self {
            converter,
            scratch,
            timeout: DEFAULT_TIMEOUT,
            max_output: MAX_OUTPUT_BYTES,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_output_limit(mut self, max_output: u64) -> Self {
        self.max_output = max_output;
        self
    }

    pub fn convert(&self, extension: &str, input: &[u8]) -> Result<Vec<u8>, ConvertError> {
        self.convert_with(&ConvertCancel::new(), extension, input)
    }

    /// Convert `input` with the official extension. On success the returned bytes are the
    /// JPEG output; the scratch session is removed before returning.
    pub fn convert_with(&self, cancel: &ConvertCancel, extension: &str, input: &[u8]) -> Result<Vec<u8>, ConvertError> {
        let format = ConversionFormat::from_extension(extension).ok_or_else(|| ConvertError::UnsupportedFormat {
            extension: extension.to_owned(),
        })?;
        let attempt = NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed);
        let label = format!("convert-{}-{attempt}", std::process::id());
        let session = self.scratch.session(&label)?;
        let input_name = format!("input.{}", format.extension());
        write_input(&session, &input_name, input)?;
        let output_name = "output.jpeg";
        let output = session.create_file(output_name)?;
        drop(output);
        let input_path = session.path().join(&input_name);
        let output_path = session.path().join(output_name);
        let mut command = self.converter.conversion_command(&input_path, &output_path);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = command.spawn().map_err(|error| ConvertError::Io {
            action: "spawn converter",
            path: self.converter.program().to_path_buf(),
            source: error,
        })?;
        let outcome = self.wait_for_child(&mut child, cancel, attempt, &output_path)?;
        if !outcome.success {
            return Err(ConvertError::NonZeroExit { code: outcome.code });
        }
        let bytes = read_output(&output_path, self.max_output)?;
        session.close()?;
        Ok(bytes)
    }

    fn wait_for_child(
        &self,
        child: &mut Child,
        cancel: &ConvertCancel,
        attempt: u64,
        output_path: &Path,
    ) -> Result<ExitOutcome, ConvertError> {
        let mut state = ProcessState::NotStarted;
        let _ = step(&mut state, ProcessEvent::Spawn { attempt });
        let deadline = Instant::now() + self.timeout;
        loop {
            if cancel.is_cancelled() {
                let effects = step(&mut state, ProcessEvent::Cancel { attempt });
                let cause = stop_cause(&state);
                reap(child, &mut state, effects, attempt, self.converter.program())?;
                return Err(stop_error(cause, self.timeout, self.max_output));
            }
            if Instant::now() >= deadline {
                let effects = step(&mut state, ProcessEvent::Deadline { attempt });
                let cause = stop_cause(&state);
                reap(child, &mut state, effects, attempt, self.converter.program())?;
                return Err(stop_error(cause, self.timeout, self.max_output));
            }
            if let Ok(metadata) = fs::metadata(output_path)
                && metadata.len() > self.max_output
            {
                let effects = step(&mut state, ProcessEvent::Oversize { attempt });
                let cause = stop_cause(&state);
                reap(child, &mut state, effects, attempt, self.converter.program())?;
                return Err(stop_error(cause, self.timeout, self.max_output));
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    let _ = step(&mut state, ProcessEvent::Exit { attempt });
                    return Ok(ExitOutcome::from(status));
                }
                Ok(None) => std::thread::sleep(WAIT_SLICE),
                Err(error) => {
                    let _ = child.kill();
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

fn read_output(path: &Path, limit: u64) -> Result<Vec<u8>, ConvertError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| ConvertError::Io {
        action: "inspect converter output",
        path: path.to_path_buf(),
        source: error,
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(ConvertError::Io {
            action: "inspect converter output",
            path: path.to_path_buf(),
            source: io::Error::from(io::ErrorKind::InvalidData),
        });
    }
    if metadata.len() > limit {
        return Err(ConvertError::OversizeOutput { limit });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|error| ConvertError::Io {
            action: "privatise converter output",
            path: path.to_path_buf(),
            source: error,
        })?;
    }
    let file = File::open(path).map_err(|error| ConvertError::Io {
        action: "open converter output",
        path: path.to_path_buf(),
        source: error,
    })?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| ConvertError::Io {
            action: "read converter output",
            path: path.to_path_buf(),
            source: error,
        })?;
    if bytes.len() as u64 > limit {
        return Err(ConvertError::OversizeOutput { limit });
    }
    Ok(bytes)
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
    Oversize,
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
    Oversize { attempt: u64 },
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
            ProcessEvent::Exit { .. }
            | ProcessEvent::Deadline { .. }
            | ProcessEvent::Cancel { .. }
            | ProcessEvent::Oversize { .. } => vec![],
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
                ProcessEvent::Oversize { attempt } if attempt == current => {
                    *state = ProcessState::Stopping {
                        attempt,
                        cause: StopCause::Oversize,
                    };
                    vec![ProcessEffect::Kill, ProcessEffect::Reap]
                }
                ProcessEvent::Oversize { .. } => vec![],
            }
        }
        ProcessState::Stopping { attempt, .. } => {
            let current = *attempt;
            match event {
                ProcessEvent::Spawn { .. }
                | ProcessEvent::Deadline { .. }
                | ProcessEvent::Cancel { .. }
                | ProcessEvent::Oversize { .. } => vec![],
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
            | ProcessEvent::Cancel { .. }
            | ProcessEvent::Oversize { .. } => vec![],
        },
    }
}

fn stop_cause(state: &ProcessState) -> StopCause {
    match state {
        ProcessState::Stopping { cause, .. } => *cause,
        ProcessState::NotStarted | ProcessState::Running { .. } | ProcessState::Reaped => StopCause::Timeout,
    }
}

fn stop_error(cause: StopCause, timeout: Duration, limit: u64) -> ConvertError {
    match cause {
        StopCause::Timeout => ConvertError::Timeout { limit: timeout },
        StopCause::Cancel => ConvertError::Cancelled,
        StopCause::Oversize => ConvertError::OversizeOutput { limit },
    }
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
            ProcessEffect::Kill => {
                let _ = child.kill();
            }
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
