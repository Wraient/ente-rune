//! Headless upload protocol, bounded wire-format primitives and the slice-2 effect runner.
//! The runner owns artifacts and result publication but no runtime; the host injects the
//! background executor and command boundary.
#![forbid(unsafe_code)]

mod hash;
mod machine;
mod runner;
mod stream;

pub use ente_core::crypto::{Header, Key};
pub use hash::{DedupeHash, dedupe_hash};
pub use machine::*;
pub use runner::*;
pub use stream::{Control, EncryptedFile, StreamProgress, encrypt};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("upload I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("upload cryptography failed: {0}")]
    Crypto(#[from] ente_core::crypto::Error),
    #[error("upload cancelled; discard partial output")]
    Cancelled,
    #[error("upload size overflow")]
    SizeOverflow,
}
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests;
