//! Headless FFmpeg video and audio decode engine for `ente-rune`.

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod ffmpeg;
pub mod machine;
pub mod queue;
pub mod types;
mod worker;

pub use machine::{DecoderEffect, DecoderEvent, DecoderState, DrainOutcome, StepOutcome, step};
pub use queue::{QueueReader, QueuedItem};
pub use types::*;
pub use worker::{Opened, VideoControl, VideoEngine};
