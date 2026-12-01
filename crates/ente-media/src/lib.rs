//! Headless media: decode thumbnail bytes to RGBA on a small bounded worker pool, and keep decoded
//! pixels under an entry and byte budget. No Rune: the UI owns turning pixels into textures.

#![forbid(unsafe_code)]

mod decode;
mod lru;
mod pool;
pub mod synthetic;

pub use decode::{DecodeError, Rgba, decode_cover};
pub use lru::{Budget, ByteLru};
pub use pool::{DecodePool, Decoded, Job, JobSource, SubmitError};
