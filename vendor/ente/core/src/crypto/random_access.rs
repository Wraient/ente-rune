// Local production patch (ente-rune): random-access secretstream decryption.
// Upstream `ente_core::crypto::stream` only walks the stream forward; video seeking needs to
// decrypt any chunk on demand. This module owns the wire-format cryptography: HChaCha20 key
// derivation, the MAC-derived nonce chain, and the per-chunk MAC/tag verification. It has no
// dependency on `ente-media` types: callers supply the chunk key, the 8-byte nonce, the chunk
// index and the raw `[encrypted tag][ciphertext][MAC]` buffer.
//
// Wire format, from `crypto_secretstream-0.2.0/src/stream.rs`:
// - Chunk `k`'s ChaCha20 nonce is `(k + 1) as u32 LE || nonce_k`, where
//   `nonce_k = header[16..24] XOR MAC_0[..8] XOR ... XOR MAC_{k-1}[..8]`.
// - The Poly1305 key is keystream bytes 0..32, the tag byte is keystream byte 64 and the
//   plaintext starts at keystream byte 128.
// - Only MESSAGE (0) and FINAL (3) tags occur in Ente files; PUSH/REKEY fail closed.

use chacha20::cipher::consts::{U10, U16, U32};
use chacha20::cipher::generic_array::GenericArray;
use chacha20::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use chacha20::{ChaCha20, Nonce, hchacha};
use poly1305::universal_hash::{KeyInit as _, UniversalHash as _};
use poly1305::{Poly1305, universal_hash};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::stream::ABYTES;
use crate::crypto::{Header, Key};

/// Stored MAC length: chunk `k` is `[encrypted tag][ciphertext][MAC]`.
pub const MAC_BYTES: usize = 16;
const TAG_BLOCK_BYTES: usize = 64;
/// Ente plaintext chunks carry MESSAGE; only the last chunk carries FINAL.
pub const TAG_MESSAGE: u8 = 0;
const TAG_FINAL: u8 = 3;

/// Why one chunk could not be authenticated or decrypted.
///
/// The caller attaches the chunk index to its own error type; this error carries no reader
/// state so the primitive never depends on caller types.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ChunkError {
    /// The stored MAC did not match.
    #[error("chunk failed authentication")]
    Authentication,
    /// A chunk before the last carries FINAL.
    #[error("chunk carries FINAL although more chunks follow")]
    EarlyFinal,
    /// The last chunk does not carry FINAL.
    #[error("the last chunk is not FINAL")]
    MissingFinal,
    /// A PUSH or REKEY tag, which Ente never emits.
    #[error("chunk carries unsupported tag {tag}")]
    UnsupportedTag { tag: u8 },
    /// The chunk buffer is shorter than tag + MAC.
    #[error("chunk buffer is shorter than tag plus MAC")]
    InvalidLayout,
}

/// HChaCha20 expansion of the file key with the header's first 16 bytes.
///
/// The file [`Key`] is never stored; only this derived key leaves the function, in a zeroizing
/// buffer, and the intermediate output is cleared before returning.
pub fn derive_chunk_key(key: &Key, header: &Header) -> Zeroizing<[u8; 32]> {
    let header = header.as_bytes();
    let hchacha_nonce = GenericArray::<u8, U16>::from_slice(&header[..16]);
    let mut derived = hchacha::<U10>(GenericArray::<u8, U32>::from_slice(key.as_bytes()), hchacha_nonce);
    let mut chunk_key = Zeroizing::new([0u8; 32]);
    chunk_key.copy_from_slice(&derived);
    derived.as_mut_slice().zeroize();
    chunk_key
}

/// The nonce chain seed: the header's last 8 bytes.
pub fn initial_nonce(header: &Header) -> [u8; 8] {
    let mut nonce = [0u8; 8];
    nonce.copy_from_slice(&header.as_bytes()[16..24]);
    nonce
}

/// Advance the nonce chain: XOR the stored MAC's first 8 bytes into the previous nonce.
///
/// Only `MAC[..8]` enters the secretstream nonce (`crypto_secretstream-0.2.0/src/stream.rs:71-88`);
/// bytes 8..16 are authenticated but never feed a later nonce.
pub fn advance_nonce(nonce: &[u8; 8], mac: &[u8; 16]) -> [u8; 8] {
    let mut next = *nonce;
    for (nonce_byte, mac_byte) in next.iter_mut().zip(&mac[..8]) {
        *nonce_byte ^= mac_byte;
    }
    next
}

fn cipher_nonce(nonce: &[u8; 8], index: usize) -> [u8; 12] {
    let mut cipher_nonce = [0u8; 12];
    cipher_nonce[..4].copy_from_slice(&(index as u32 + 1).to_le_bytes());
    cipher_nonce[4..].copy_from_slice(nonce);
    cipher_nonce
}

fn cipher_for(chunk_key: &[u8; 32], nonce: &[u8; 8], index: usize) -> ChaCha20 {
    // No REKEY is ever accepted, so the counter is `k + 1` for chunk `k`.
    ChaCha20::new(
        GenericArray::<u8, U32>::from_slice(chunk_key),
        Nonce::from_slice(&cipher_nonce(nonce, index)),
    )
}

/// Decrypt chunk `index`'s tag byte using only its nonce, without touching the body.
pub fn decrypt_tag_byte(chunk_key: &[u8; 32], nonce: &[u8; 8], index: usize, ciphertext_byte: u8) -> u8 {
    let mut cipher = cipher_for(chunk_key, nonce, index);
    cipher.seek(TAG_BLOCK_BYTES as u64);
    let mut block = [0u8; TAG_BLOCK_BYTES];
    block[0] = ciphertext_byte;
    cipher.apply_keystream(&mut block);
    let tag = block[0];
    block.zeroize();
    tag
}

/// Authenticate and decrypt one chunk in place, leaving `buffer` holding the plaintext.
///
/// Nothing is written to `buffer` until the MAC has been verified. `buffer` starts as
/// `[encrypted tag][ciphertext][MAC]`; afterwards it is `[plaintext]`.
pub fn decrypt_chunk(
    chunk_key: &[u8; 32],
    nonce: &[u8; 8],
    index: usize,
    is_last: bool,
    buffer: &mut Vec<u8>,
) -> Result<(), ChunkError> {
    if buffer.len() < ABYTES {
        return Err(ChunkError::InvalidLayout);
    }
    let body_end = buffer.len() - MAC_BYTES;
    let ciphertext_tag = buffer[0];
    let mut cipher = ChaCha20::new(
        GenericArray::<u8, U32>::from_slice(chunk_key),
        Nonce::from_slice(&cipher_nonce(nonce, index)),
    );

    let mut mac_key = Zeroizing::new([0u8; 32]);
    cipher.apply_keystream(&mut *mac_key);

    // The tag block at keystream offset 64 carries the tag byte at [0]; its remaining 63 bytes
    // are keystream and are covered by the MAC in that form (libsodium's layout).
    let mut tag_block = [0u8; TAG_BLOCK_BYTES];
    tag_block[0] = ciphertext_tag;
    cipher.seek(TAG_BLOCK_BYTES as u64);
    cipher.apply_keystream(&mut tag_block);
    let plaintext_tag = tag_block[0];
    tag_block[0] = ciphertext_tag;

    let computed = compute_mac(&mac_key, &tag_block, &buffer[1..body_end]);
    let authenticated = bool::from(computed.as_slice().ct_eq(&buffer[body_end..]));
    tag_block.zeroize();
    if !authenticated {
        return Err(ChunkError::Authentication);
    }

    if is_last {
        match plaintext_tag {
            TAG_FINAL => {}
            TAG_MESSAGE => return Err(ChunkError::MissingFinal),
            tag => return Err(ChunkError::UnsupportedTag { tag }),
        }
    } else {
        match plaintext_tag {
            TAG_MESSAGE => {}
            TAG_FINAL => return Err(ChunkError::EarlyFinal),
            tag => return Err(ChunkError::UnsupportedTag { tag }),
        }
    }

    cipher.seek(128);
    cipher.apply_keystream(&mut buffer[1..body_end]);
    buffer.copy_within(1..body_end, 0);
    buffer.truncate(body_end - 1);
    Ok(())
}

/// libsodium's secretstream MAC, including its padding quirk.
///
/// Copied from `crypto_secretstream-0.2.0/src/stream.rs:90-126` so the tag is byte-identical to
/// the vendored encryptor; `associated_data` is always empty in Ente files.
fn compute_mac(
    mac_key: &[u8; 32],
    tag_block: &[u8; TAG_BLOCK_BYTES],
    ciphertext: &[u8],
) -> universal_hash::Block<Poly1305> {
    // Borrow the zeroizing keystream buffer as a Poly1305 key instead of copying it onto the
    // stack; `Array` is `repr(transparent)` over `[u8; 32]` and the length is checked here.
    let Ok(mac_key) = <&poly1305::Key>::try_from(&mac_key[..]) else {
        unreachable!("the Poly1305 key is always 32 bytes");
    };
    let mut mac = Poly1305::new(mac_key);
    let mac_padding_error_size = ((0x10i64 - 64 + ciphertext.len() as i64) & 0xf) as usize;

    let mut size_block = [0u8; MAC_BYTES];
    size_block[..8].copy_from_slice(&0u64.to_le_bytes());
    size_block[8..].copy_from_slice(&(TAG_BLOCK_BYTES as u64 + ciphertext.len() as u64).to_le_bytes());

    mac.update_padded(&[]);
    mac.update_padded(tag_block);

    let (blocks, remaining) = ciphertext.as_chunks::<MAC_BYTES>();
    for block in blocks {
        let block = poly1305::Block::from(*block);
        mac.update(std::slice::from_ref(&block));
    }

    let mut last_blocks = [0u8; 3 * MAC_BYTES];
    last_blocks[..remaining.len()].copy_from_slice(remaining);
    let size_block_offset = remaining.len() + mac_padding_error_size;
    last_blocks[size_block_offset..size_block_offset + MAC_BYTES].copy_from_slice(&size_block);
    mac.compute_unpadded(&last_blocks[..size_block_offset + MAC_BYTES])
}
