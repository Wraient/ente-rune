use crate::{DedupeHash, Error, Result, hash::finish_hash};
use ente_core::crypto::{
    Header, Key,
    hash::HashState,
    stream::{ENCRYPTION_CHUNK_SIZE, Encryptor},
};
use std::io::{ErrorKind, Read, Write};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Continue,
    Cancel,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamProgress {
    pub plaintext: u64,
    pub ciphertext: u64,
}
#[derive(Debug)]
pub struct EncryptedFile {
    /// Stored in the API file descriptor; NOT prepended to the PUT body.
    pub header: Header,
    pub size: StreamProgress,
    /// Dedupe identity of the actual encrypted plaintext; compare before publishing.
    pub hash: DedupeHash,
}

fn fill(reader: &mut impl Read, buffer: &mut [u8]) -> Result<usize> {
    let mut used = 0;
    while used < buffer.len() {
        match reader.read(&mut buffer[used..]) {
            Ok(0) => break,
            Ok(n) => used += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(used)
}

/// Encrypt with Ente's existing primitive, 4 MiB messages and a separate header.
/// Electron: web/packages/base/crypto/libsodium.ts:125-189 (ref 82415edd).
///
/// Peak owned buffers: 4 MiB zeroizing plaintext + 4 MiB + 17 B ciphertext,
/// plus a one-byte lookahead. Caller-supplied Read/Write buffers are additional.
/// Cancellation is checked between bounded I/O operations; it cannot interrupt a
/// blocked Read/Write. A failed/cancelled sink must be discarded, never resumed.
/// The sink is not flushed/committed here; its owner must do so before publishing.
pub fn encrypt(
    reader: &mut impl Read,
    writer: &mut (impl Write + ?Sized),
    key: &Key,
    mut control: impl FnMut(StreamProgress) -> Control,
) -> Result<EncryptedFile> {
    let mut encryptor = Encryptor::new(key);
    let header = *encryptor.header();
    let mut hash = HashState::new(Some(64), None)?;
    let mut plain = Zeroizing::new(vec![0; ENCRYPTION_CHUNK_SIZE]);
    let mut seed = Zeroizing::new([0u8; 1]);
    let mut seeded = 0;
    let mut size = StreamProgress::default();
    loop {
        if control(size) == Control::Cancel {
            return Err(Error::Cancelled);
        }
        plain[..seeded].copy_from_slice(&seed[..seeded]);
        let n = seeded + fill(reader, &mut plain[seeded..])?;
        seeded = if n == ENCRYPTION_CHUNK_SIZE {
            fill(reader, &mut seed[..])?
        } else {
            0
        };
        let final_chunk = seeded == 0;
        let encrypted = encryptor.push(&plain[..n], final_chunk)?;
        if control(size) == Control::Cancel {
            return Err(Error::Cancelled);
        }
        writer.write_all(&encrypted)?;
        hash.update(&plain[..n]);
        size.plaintext = size.plaintext.checked_add(n as u64).ok_or(Error::SizeOverflow)?;
        size.ciphertext = size
            .ciphertext
            .checked_add(encrypted.len() as u64)
            .ok_or(Error::SizeOverflow)?;
        if final_chunk {
            // Report the final persisted byte count, but never report a completed
            // upload: URL acquisition, PUT and create-file are still ahead.
            if control(size) == Control::Cancel {
                return Err(Error::Cancelled);
            }
            return Ok(EncryptedFile {
                header,
                size,
                hash: finish_hash(hash),
            });
        }
    }
}
