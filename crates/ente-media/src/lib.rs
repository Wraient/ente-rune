//! Headless media: decode thumbnail bytes to RGBA on a small bounded worker pool. No Rune: the UI
//! owns turning pixels into textures and bounding its visible working set.

#![forbid(unsafe_code)]

mod decode;
mod pool;
pub mod synthetic;

pub use decode::{DecodeError, Rgba, decode_cover};
pub use pool::{ACTIVE_BYTES, DecodePool, Decoded, Job, JobSource, MAX_RESULT_BYTES, SubmitError};
