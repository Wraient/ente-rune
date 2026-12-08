//! Headless upload protocol and bounded wire-format primitives. No network runner yet.
#![forbid(unsafe_code)]

mod hash;
mod machine;
mod stream;

pub use ente_core::crypto::{Header, Key};
pub use hash::{DedupeHash, dedupe_hash};
pub use machine::*;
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
