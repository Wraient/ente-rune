//! Public metadata, decoded NV12 frame, s16 PCM chunk and error types.

use std::io::{Read, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

pub const MAX_VIDEO_FRAMES: usize = 6;
pub const MAX_VIDEO_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_AUDIO_CHUNKS: usize = 128;
pub const MAX_AUDIO_BYTES: usize = 2 * 1024 * 1024;
pub const AUDIO_OUTPUT_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_OUTPUT_CHANNELS: u16 = 2;
/// Live decode threads admitted at once; past it `open` returns [`VideoError::Busy`].
pub const MAX_LIVE_WORKERS: usize = 16;
/// How long `stop()` waits for the worker to exit before detaching it.
pub const STOP_WAIT: Duration = Duration::from_millis(500);

/// Contract: `read`, `seek` and `drop` must not panic (a panic becomes [`VideoError::Io`]) and must return promptly:
/// FFmpeg cannot interrupt a call in progress, so a stalled call holds a decode slot until it returns (design doc).
pub trait MediaSource: Read + Seek + Send + 'static {}
impl<T: Read + Seek + Send + 'static> MediaSource for T {}

#[derive(Clone, Debug, PartialEq)]
pub struct VideoStreamInfo {
    pub width: u32,
    pub height: u32,
    pub rotation_deg: i16,
    pub fps: Option<f64>,
    pub codec_name: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioStreamInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub codec_name: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct MediaInfo {
    pub duration: Option<Duration>,
    pub video: VideoStreamInfo,
    pub audio: Option<AudioStreamInfo>,
}
/// Decoded 8-bit NV12 frame (`[Y, UV]` planes, tightly packed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoFrame {
    pub pts: Duration,
    pub width: u32,
    pub height: u32,
    pub planes: [Vec<u8>; 2],
    pub strides: [usize; 2],
}
/// Resampled 48 kHz stereo signed 16-bit interleaved PCM chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioChunk {
    pub pts: Duration,
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VideoError {
    #[error("video playback backend is not yet enabled on this platform")]
    UnsupportedPlatform,
    #[error("unsupported codec: {codec}")]
    UnsupportedCodec { codec: String },
    #[error("media contains no video stream")]
    NoVideoStream,
    #[error("corrupt or unreadable media: {reason}")]
    Corrupt { reason: String },
    #[error("media source I/O error: {reason}")]
    Io { reason: String },
    #[error("decoder stopped")]
    Stopped,
    /// Every decode slot is in use; retry once a session stops.
    #[error("too many video decode sessions are open")]
    Busy,
}

impl VideoError {
    pub(crate) fn corrupt(reason: impl Into<String>) -> Self {
        Self::Corrupt { reason: reason.into() }
    }
}
/// Runs `f`, turning a panic into `on_panic()` so the worker's state machine still settles in `Failed`.
pub(crate) fn no_panic<T, E>(f: impl FnOnce() -> Result<T, E>, on_panic: impl FnOnce() -> E) -> Result<T, E> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(on_panic()))
}
pub(crate) fn lock_unpoison<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
