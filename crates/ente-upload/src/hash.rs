use crate::Result;
use ente_core::{
    b64,
    crypto::{SecretString, hash::HashState},
};
use std::io::{ErrorKind, Read};
use std::ops::Deref;
use zeroize::Zeroizing;

/// Sensitive content identity: padded RFC 4648 Base64 of unkeyed BLAKE2b-512.
#[derive(Debug, PartialEq, Eq)]
pub struct DedupeHash(SecretString);
impl DedupeHash {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Explicit copy for journal/evidence records that outlive the bundle's borrow.
    pub(crate) fn copy_for_evidence(&self) -> Self {
        Self(SecretString::new(self.0.deref().to_owned()))
    }
}

/// Electron: web/packages/base/crypto/libsodium.ts:307-329 (ref 82415edd).
/// Read the entire stable source, not metadata, ciphertext or per-chunk digests.
pub fn dedupe_hash(reader: &mut impl Read) -> Result<DedupeHash> {
    let mut state = HashState::new(Some(64), None)?;
    let mut buffer = Zeroizing::new(vec![0; 64 * 1024]);
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => state.update(&buffer[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(finish_hash(state))
}

pub(crate) fn finish_hash(state: HashState) -> DedupeHash {
    let digest = Zeroizing::new(state.finalize());
    DedupeHash(SecretString::new(b64::encode(&digest)))
}
