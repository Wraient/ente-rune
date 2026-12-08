//! Random-access decryption of an Ente file body, without ever writing plaintext to disk.
//!
//! Ente encrypts file bodies with libsodium's `crypto_secretstream_xchacha20poly1305` in 4 MiB
//! plaintext chunks (`vendor/ente/core/src/crypto/stream.rs:18-20`). The sequential
//! [`ente_core::crypto::stream::Decryptor`] can only walk that stream forward. Video playback
//! needs to seek, so this module rebuilds a chunk's nonce from the MACs stored on the earlier
//! chunks and decrypts the requested chunk on demand.
//!
//! The wire-format cryptography lives in the vendored crate
//! (`ente_core::crypto::random_access`, next to `ente_core::crypto::stream`): HChaCha20 key
//! derivation, the MAC-derived nonce chain, and the per-chunk MAC/tag verification. This module
//! owns only seeking, the nonce table, the decrypted-chunk cache and the [`ChunkSource`] contract,
//! and calls the vendored primitive.
//!
//! Wire format, from `crypto_secretstream-0.2.0/src/stream.rs`:
//!
//! - The 24-byte header stored beside the body is the HChaCha20 input (bytes 0..16) followed by
//!   the initial 8-byte nonce (bytes 16..24) (`stream.rs:46-54`, `header.rs:29-32`).
//! - Chunk `k` is `[encrypted tag byte][ciphertext][16-byte MAC]`: `plaintext_len + 17` bytes.
//!   Every chunk except the last carries exactly `ENCRYPTION_CHUNK_SIZE` plaintext bytes; the
//!   last carries the remainder, which is empty only for an empty file
//!   (`vendor/ente/core/src/crypto/stream.rs:284-341`).
//! - Chunk `k`'s ChaCha20 nonce is `(k + 1) as u32 LE || nonce_k`, where
//!   `nonce_k = header[16..24] XOR MAC_0[..8] XOR ... XOR MAC_{k-1}[..8]`
//!   (`crypto_secretstream-0.2.0/src/stream.rs:71-88`, `:145-150`). Only the stored MAC is
//!   needed; no earlier chunk is decrypted.
//! - The Poly1305 key is keystream bytes 0..32, the plaintext tag byte is keystream byte 64 and
//!   the plaintext starts at keystream byte 128 (`stream.rs:56-69`, `:230-303`).
//!
//! Ente emits only MESSAGE and FINAL tags: the upload stream passes exactly one of them
//! (`web/packages/gallery/services/upload/upload-service.ts:1258-1263`,
//! `web/packages/base/crypto/libsodium.ts:174-191`) and the vendored Rust wrapper maps
//! `is_final` to the same two tags (`vendor/ente/core/src/crypto/stream.rs:51-53`). PUSH and
//! REKEY are rejected here; REKEY would also reseed the key and counter, so the fixed
//! `k + 1` counter cannot describe a rekeyed chunk.
//!
//! # Security
//!
//! A chunk's MAC is verified over its ciphertext and tag block before any plaintext is
//! produced. The tag is authenticated too, and the layout requires MESSAGE on every chunk but
//! the last and FINAL on the last, so truncating at a chunk boundary and forging FINAL cannot
//! pass. A changed MAC byte among the first 8 of chunk `j` fails chunk `j` and every later
//! chunk, because their nonces mix in those bytes; a changed ciphertext byte or MAC bytes 8..16
//! fail only chunk `j` (later nonces do not depend on them). A changed tag byte fails a direct
//! read of chunk `j`, and a later cold read also fails when the changed byte decrypts to a
//! non-MESSAGE value, because it then authenticates that prefix before reporting the structural
//! tag. Ente streams carry MESSAGE on every prefix, so any changed tag byte there decrypts to a
//! non-MESSAGE value and is detected. A stream that already carried PUSH or REKEY on a prefix
//! could instead have that tag corrupted to decode as MESSAGE; the metadata-only scan trusts it
//! and only a read of that prefix catches the corruption. Earlier chunks are only inspected
//! until one of them is authenticated, so their stored MACs are trusted for nonce derivation;
//! when a chunk then fails authentication, the derived nonce entries are dropped and a retry
//! rebuilds them, which heals a source that served a wrong MAC byte once (see [`ChunkSource`]).
//! Reads are lazy: for an ordinary MESSAGE prefix, reaching chunk `k` reads only the 1-byte tag
//! and 16-byte MAC of each earlier chunk not yet seen, never its body. When an inspected prefix
//! tag is not MESSAGE, that earlier chunk is read and authenticated before the structural error is
//! reported, so a corrupt tag cannot masquerade as FINAL or PUSH/REKEY; this runs only on an
//! invalid stream, and an authenticated MESSAGE re-read after a non-MESSAGE tag byte reports
//! [`StreamError::SourceChanged`].
//!
//! The reader keeps one decrypted chunk in memory and zeroizes it on eviction and drop; replacing
//! it transiently holds the old cached chunk and the new buffer, both zeroized. The key
//! arrives as a reference to the zeroizing [`Key`] and is re-derived into a zeroizing HChaCha20
//! key; the vendored primitive holds its Poly1305 key in `Zeroizing` and enables the `zeroize`
//! features of `chacha20` and `poly1305`, so cipher and MAC state is cleared on drop. There are no
//! modes or phases, so no state machine is needed.

use std::io::{self, Read, Seek, SeekFrom};

use ente_core::crypto::random_access::{
    ChunkError, MAC_BYTES, TAG_MESSAGE, advance_nonce, decrypt_chunk as decrypt_chunk_primitive, decrypt_tag_byte,
    derive_chunk_key, initial_nonce,
};
use ente_core::crypto::stream::{ABYTES, DECRYPTION_CHUNK_SIZE, ENCRYPTION_CHUNK_SIZE};
use ente_core::crypto::{Header, Key};
use zeroize::Zeroizing;

/// Ceiling on the MAC-derived nonce table: one 8-byte entry per chunk. 1 MiB covers 131,072
/// chunks (512 GiB of ciphertext body), far above any Ente file, and keeps a cold tail read's
/// table bounded instead of the 32 GiB the `u32` chunk counter alone would allow. The cap is a
/// power of two, so `Vec` growth never allocates more than the cap.
const MAX_NONCE_TABLE_BYTES: usize = 1 << 20;
const MAX_CHUNKS: u64 = (MAX_NONCE_TABLE_BYTES / 8) as u64;

/// Ciphertext bytes at rest for [`RandomAccessDecryptor`].
///
/// The next video slice backs this with a partially downloaded cache file; that source returns
/// [`SourceError::Unavailable`] for ranges that have not arrived yet.
pub trait ChunkSource {
    /// Total ciphertext length in bytes, excluding the 24-byte header. It must stay constant for
    /// the reader's lifetime; a progressive source grows availability, not this length.
    ///
    /// A successful [`read_at`](Self::read_at) is a final snapshot: only report a range as readable
    /// once its bytes are durably written, and answer [`SourceError::Unavailable`] until then.
    /// Bytes that change after being served break the nonce chain derived from the stored MACs of
    /// earlier chunks. The reader recovers on retry: when a chunk fails authentication it drops the
    /// nonce entries derived from earlier MACs and rebuilds them from the header nonce, so a source
    /// that served a wrong byte once and is honest afterwards heals on the next read. The reported
    /// index names the chunk whose authentication failed, not necessarily the chunk whose stored
    /// MAC changed.
    fn len(&self) -> u64;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Read exactly `buf.len()` ciphertext bytes starting at `offset`.
    ///
    /// A successful read is a stable snapshot of that range. On an error the contents of `buf`
    /// are unspecified and the caller retries from scratch. Return [`SourceError::Unavailable`]
    /// while a range is still incomplete; never return partial bytes.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), SourceError>;
}

/// Why a [`ChunkSource`] could not provide a range.
#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    /// The range has not been downloaded yet. Retrying may succeed: the failing `Read::read`
    /// call leaves its output and the read position unchanged, while nonce-table entries
    /// completed before the failure are retained. This holds per `read` call only: a
    /// `read_exact` that copied earlier bytes has already advanced the position, so callers that
    /// need a retryable exact range track progress with `read` or seek back before retrying.
    #[error("ciphertext range is not available yet")]
    Unavailable,
    /// The source cannot supply the bytes; a retry will not help.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Failure to construct or read a [`RandomAccessDecryptor`].
#[derive(Debug, thiserror::Error)]
pub enum StreamError {
    /// The ciphertext length cannot be split into one or more chunks that each hold at least a
    /// tag byte and a MAC. This includes a body shorter than 17 bytes and a truncated final chunk.
    #[error("ciphertext length {length} does not match the secretstream chunk layout")]
    InvalidLayout { length: u64 },
    /// The body would need a nonce table above the reader's 1 MiB budget (131,072 chunks, 512 GiB
    /// of ciphertext). Rejected at construction so a cold tail read cannot allocate unboundedly.
    #[error("ciphertext length {length} exceeds the reader's nonce-table budget")]
    BodyTooLarge { length: u64 },
    /// The stored MAC did not match. The chunk's bytes were not returned.
    #[error("chunk {index} failed authentication")]
    Authentication { index: usize },
    /// A chunk before the last carries FINAL. A valid Ente stream never contains one.
    #[error("chunk {index} carries FINAL although more chunks follow")]
    EarlyFinal { index: usize },
    /// The last chunk does not carry FINAL: the ciphertext was truncated at a chunk boundary.
    #[error("the last chunk is not FINAL; the ciphertext is truncated")]
    MissingFinal,
    /// A PUSH or REKEY tag, which Ente never emits (see the module documentation).
    #[error("chunk {index} carries unsupported tag {tag}; Ente emits MESSAGE and FINAL only")]
    UnsupportedTag { index: usize, tag: u8 },
    /// The source served a different tag byte for chunk `index` on a second read: the metadata
    /// pass saw something other than MESSAGE but the authenticated re-read found MESSAGE. A
    /// [`ChunkSource`] must keep every range it has served stable, so this is a contract violation
    /// rather than stream corruption.
    #[error("the source changed the bytes of chunk {index} between reads")]
    SourceChanged { index: usize },
    /// The source could not provide a range.
    #[error(transparent)]
    Source(#[from] SourceError),
}

impl StreamError {
    /// True when the source lacked bytes that may arrive later. Retrying the failing `read` or
    /// seek is safe; the reader keeps its nonce table and never publishes partial plaintext.
    /// A multi-call `read_exact` may already have advanced the position; seek back first.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Source(SourceError::Unavailable))
    }

    fn io_kind(&self) -> io::ErrorKind {
        match self {
            Self::Source(SourceError::Unavailable) => io::ErrorKind::WouldBlock,
            Self::Source(SourceError::Io(error)) => match error.kind() {
                // A standard `Read` retries `Interrupted` forever, and kind-based callers treat
                // `WouldBlock` as "try again"; both are terminal unless the typed cause says
                // `Unavailable`. The original error stays as the cause.
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => io::ErrorKind::Other,
                kind => kind,
            },
            Self::InvalidLayout { .. }
            | Self::BodyTooLarge { .. }
            | Self::Authentication { .. }
            | Self::EarlyFinal { .. }
            | Self::MissingFinal
            | Self::UnsupportedTag { .. }
            | Self::SourceChanged { .. } => io::ErrorKind::InvalidData,
        }
    }

    fn into_io(self) -> io::Error {
        io::Error::new(self.io_kind(), self)
    }
}

/// Recover the typed error from an [`io::Error`] returned by a [`RandomAccessDecryptor`].
///
/// The future FFmpeg AVIO adapter uses this to answer [`SourceError::Unavailable`] with
/// `AVERROR(EAGAIN)` and retry instead of reporting end of file.
pub fn stream_error(error: &io::Error) -> Option<&StreamError> {
    error.get_ref()?.downcast_ref()
}

/// Ceiling on one decrypted chunk buffer: a ciphertext chunk is at most
/// `DECRYPTION_CHUNK_SIZE` = 4 MiB + 17 bytes, and its plaintext is at most 4 MiB. Replacing the
/// cached chunk keeps the old plaintext live while the new buffer is decrypted, so two of these
/// can exist at once.
const MAX_CACHED_BYTES: usize = DECRYPTION_CHUNK_SIZE;

/// A seekable reader over a file's decrypted plaintext.
///
/// Construct it once per ciphertext body and then use it as `Read + Seek`. The plaintext is
/// never written anywhere; one decrypted chunk is held in memory and zeroized when the next
/// chunk replaces it and when the reader drops.
pub struct RandomAccessDecryptor<S> {
    /// HChaCha20 expansion of the file key; the key itself is dropped (and zeroized) in `new`.
    chunk_key: Zeroizing<[u8; 32]>,
    /// `nonces[k]` is the 8-byte secretstream nonce for chunk `k`, known for `0..nonces.len()`.
    nonces: Vec<[u8; 8]>,
    source: S,
    ciphertext_len: u64,
    plaintext_len: u64,
    chunk_count: usize,
    pos: u64,
    cached: Option<CachedChunk>,
}

/// One decrypted chunk. `Zeroizing` clears the plaintext when the chunk is evicted and when the
/// reader drops; assigning a new value to `RandomAccessDecryptor::cached` drops the old one.
struct CachedChunk {
    index: usize,
    plaintext: Zeroizing<Vec<u8>>,
}

impl<S: ChunkSource> RandomAccessDecryptor<S> {
    /// Validate the layout and prepare to read `source` with `key` and the file's 24-byte
    /// `header`. No ciphertext body is read here; the first read or seek decides what to fetch.
    pub fn new(key: &Key, header: Header, source: S) -> Result<Self, StreamError> {
        let layout = Layout::of(source.len())?;
        let chunk_key = derive_chunk_key(key, &header);
        let seed = initial_nonce(&header);
        Ok(Self {
            chunk_key,
            nonces: vec![seed],
            source,
            ciphertext_len: layout.ciphertext_len,
            plaintext_len: layout.plaintext_len,
            chunk_count: layout.chunk_count,
            pos: 0,
            cached: None,
        })
    }

    /// Decrypted length of the whole body, the offset `SeekFrom::End(0)` reports.
    pub fn plaintext_len(&self) -> u64 {
        self.plaintext_len
    }

    /// Ciphertext body length this reader was built for.
    pub fn ciphertext_len(&self) -> u64 {
        self.ciphertext_len
    }

    fn read_plaintext(&mut self, out: &mut [u8]) -> Result<usize, StreamError> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.pos >= self.plaintext_len {
            // Reaching EOF authenticates the last chunk and requires its FINAL tag, so a
            // boundary truncation is an error even when every returned byte was authenticated.
            self.verify_final()?;
            return Ok(0);
        }

        let index = (self.pos / ENCRYPTION_CHUNK_SIZE as u64) as usize;
        let offset = (self.pos % ENCRYPTION_CHUNK_SIZE as u64) as usize;
        if self.cached.as_ref().is_none_or(|cached| cached.index != index) {
            self.load_chunk(index)?;
        }
        #[expect(clippy::expect_used)] // reason: load_chunk cached this index or returned an error
        let cached = self.cached.as_ref().expect("the requested chunk was just cached");
        let count = out.len().min(cached.plaintext.len() - offset);
        out[..count].copy_from_slice(&cached.plaintext[offset..offset + count]);
        self.pos += count as u64;
        Ok(count)
    }

    /// Validate the last chunk even if its bytes were never read (a zero-length file has no
    /// bytes to read, and a seek to the end does not decrypt anything by itself).
    fn verify_final(&mut self) -> Result<(), StreamError> {
        let last = self.chunk_count - 1;
        if self.cached.as_ref().is_none_or(|cached| cached.index != last) {
            self.load_chunk(last)?;
        }
        Ok(())
    }

    /// Make `nonces[index]` available, reading the tag byte and MAC of every earlier chunk that
    /// is not known yet. An ordinary MESSAGE prefix is checked without reading its body; an
    /// unexpected tag triggers an authenticated read so corruption is not misreported.
    fn ensure_nonce(&mut self, index: usize) -> Result<(), StreamError> {
        while self.nonces.len() <= index {
            let previous = self.nonces.len() - 1;
            let (start, end) = self.chunk_range(previous);

            let mut tag = [0u8; 1];
            self.source.read_at(start, &mut tag)?;
            let tag = decrypt_tag_byte(&self.chunk_key, &self.nonces[previous], previous, tag[0]);
            if tag != TAG_MESSAGE {
                // The tag byte alone is not authenticated. Decrypt the chunk so a genuine
                // FINAL/PUSH/REKEY is reported as such and a corrupt tag byte as Authentication.
                // This path runs only for an unexpected prefix; ordinary prefixes stay metadata-only.
                // Verification must not publish the chunk: the read still fails, and the caller's
                // cached chunk has to survive until a later successful load replaces it.
                self.decrypt_chunk_at(previous)?;
                // The chunk authenticated as MESSAGE, so the source served a different tag byte
                // for it on this earlier read; that violates the source contract.
                return Err(StreamError::SourceChanged { index: previous });
            }

            let mut mac = [0u8; MAC_BYTES];
            self.source.read_at(end - MAC_BYTES as u64, &mut mac)?;
            let mac: [u8; MAC_BYTES] = mac;
            self.nonces.push(advance_nonce(&self.nonces[previous], &mac));
        }
        Ok(())
    }

    /// Load and decrypt one chunk into the single cache slot, replacing (and zeroizing) the
    /// previous one only after the new chunk authenticates.
    fn load_chunk(&mut self, index: usize) -> Result<(), StreamError> {
        let plaintext = self.decrypt_chunk_at(index)?;
        self.cached = Some(CachedChunk { index, plaintext });
        Ok(())
    }

    /// Read, authenticate and decrypt one chunk without touching the cache, so a failed
    /// verification leaves a previously cached chunk in place. The returned plaintext is
    /// zeroized on drop.
    fn decrypt_chunk_at(&mut self, index: usize) -> Result<Zeroizing<Vec<u8>>, StreamError> {
        self.ensure_nonce(index)?;
        let (start, end) = self.chunk_range(index);
        let mut buffer = Zeroizing::new(vec![0u8; (end - start) as usize]);
        debug_assert!(buffer.len() <= MAX_CACHED_BYTES);
        self.source.read_at(start, &mut buffer)?;
        let is_last = index == self.chunk_count - 1;
        match decrypt_chunk_primitive(&self.chunk_key, &self.nonces[index], index, is_last, &mut buffer) {
            Ok(()) => {}
            Err(ChunkError::Authentication) => {
                if index > 0 {
                    // Chunk `failed`'s nonce mixes in the stored MAC bytes `[0..8]` of every
                    // earlier chunk, and the metadata pass above does not authenticate those
                    // chunks. A source that once served a wrong MAC byte (a torn write, or a range
                    // reported before its bytes were durable) would otherwise fail every later
                    // chunk forever. Drop the derived entries so a retry rebuilds the chain from
                    // the header nonce; the error names the chunk that failed to authenticate,
                    // which is not necessarily the chunk whose stored MAC changed.
                    self.nonces.truncate(1);
                }
                return Err(StreamError::Authentication { index });
            }
            Err(ChunkError::EarlyFinal) => return Err(StreamError::EarlyFinal { index }),
            Err(ChunkError::MissingFinal) => return Err(StreamError::MissingFinal),
            Err(ChunkError::UnsupportedTag { tag }) => {
                return Err(StreamError::UnsupportedTag { index, tag });
            }
            Err(ChunkError::InvalidLayout) => {
                return Err(StreamError::InvalidLayout {
                    length: buffer.len() as u64,
                });
            }
        }
        Ok(buffer)
    }

    fn chunk_range(&self, index: usize) -> (u64, u64) {
        let start = index as u64 * DECRYPTION_CHUNK_SIZE as u64;
        let end = (start + DECRYPTION_CHUNK_SIZE as u64).min(self.ciphertext_len);
        (start, end)
    }
}

impl<S: ChunkSource> Read for RandomAccessDecryptor<S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.read_plaintext(out).map_err(StreamError::into_io)
    }
}

impl<S: ChunkSource> Seek for RandomAccessDecryptor<S> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let position = match from {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
            SeekFrom::End(delta) => self.plaintext_len.checked_add_signed(delta),
        };
        match position {
            Some(position) => {
                self.pos = position;
                Ok(position)
            }
            None => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start or beyond u64",
            )),
        }
    }
}

/// Validated split of a ciphertext body into secretstream chunks.
struct Layout {
    chunk_count: usize,
    ciphertext_len: u64,
    plaintext_len: u64,
}

impl Layout {
    fn of(ciphertext_len: u64) -> Result<Self, StreamError> {
        let invalid = StreamError::InvalidLayout { length: ciphertext_len };
        if ciphertext_len < ABYTES as u64 {
            return Err(invalid);
        }
        let chunk_bytes = DECRYPTION_CHUNK_SIZE as u64;
        let chunk_count = ciphertext_len.div_ceil(chunk_bytes);
        // Chunk k uses counter k + 1; keep every counter representable.
        if chunk_count > u32::MAX as u64 {
            return Err(invalid);
        }
        // Bound the nonce table below the counter limit; a cold tail read would otherwise build
        // an 8-byte entry for every earlier chunk.
        if chunk_count > MAX_CHUNKS {
            return Err(StreamError::BodyTooLarge { length: ciphertext_len });
        }
        let last_len = ciphertext_len - (chunk_count - 1) * chunk_bytes;
        if last_len < ABYTES as u64 {
            return Err(invalid);
        }
        Ok(Self {
            chunk_count: chunk_count as usize,
            ciphertext_len,
            plaintext_len: ciphertext_len - chunk_count * ABYTES as u64,
        })
    }
}

/// Chunk authentication and decryption live in the vendored crate
/// (`ente_core::crypto::random_access::decrypt_chunk`); the mapping to [`StreamError`] is in
/// [`RandomAccessDecryptor::decrypt_chunk_at`] above so this module never owns crypto rules.
#[cfg(test)]
#[path = "stream_reader_tests.rs"]
mod tests;
