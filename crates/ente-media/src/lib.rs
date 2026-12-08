//! Headless media: bounded thumbnail workers and a dedicated full-image decode lane. No Rune: the UI
//! owns turning pixels into textures and bounding its visible working set.

#![forbid(unsafe_code)]

pub mod convert;
pub mod converter;
mod decode;
pub mod full;
mod manual;
mod pool;
pub mod scratch;
pub mod stream_reader;
pub mod synthetic;

pub use decode::{DecodeError, Rgba, decode_cover};
pub use manual::ManualDecodePool;
pub use pool::{
    ACTIVE_BYTES, DecodeExecutor, DecodePool, Decoded, DropReason, Dropped, Job, JobSource, MAX_ENCODED_BYTES,
    MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, SubmitError, Wake,
};
