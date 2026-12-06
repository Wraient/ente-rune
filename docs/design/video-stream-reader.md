# Video stream reader

Slice 1 of video playback: a headless, seekable reader that decrypts any 4 MiB secretstream chunk
on demand. It is the byte source a later FFmpeg custom-AVIO slice and a later progressive-download
slice build on; neither is part of this change. Plaintext exists only in the reader's cached chunk,
its replacement buffer while a new chunk is decrypted, and the caller's buffer.

## Why the sequential decryptor is not enough

`ente_core::crypto::stream::Decryptor` wraps `crypto_secretstream::PullStream`, which advances
forward one message at a time and keeps the next nonce/counter private. Seeking is therefore
impossible without decrypting every earlier chunk into memory or disk. Ente's own Electron client
has the same restriction: it streams the decrypted bytes into a `Blob`, so playback needs the whole
plaintext in memory (`web/packages/gallery/services/download-core.ts:366-436` chunk decryption,
`:447-482` `new Response(body).blob()`). The Rust reader is chunk-random-access and never writes
plaintext anywhere.

## Wire format

Sources: `crypto_secretstream-0.2.0/src/stream.rs` (the crate Ente uses through
`crypto_secretstream = "=0.2.0"`, `vendor/ente/core/Cargo.toml`) and
`vendor/ente/core/src/crypto/stream.rs`.

- The 24-byte header is stored beside the body. Bytes 0..16 seed HChaCha20; bytes 16..24 are the
  initial 8-byte nonce (`stream.rs:46-54`, `header.rs:29-32`).
- Chunk `k` is `[encrypted tag][ciphertext][16-byte MAC]`, `plaintext_len + 17` bytes. Every chunk
  but the last holds exactly 4 MiB of plaintext (`vendor/ente/core/src/crypto/stream.rs:18-20,
  284-341`). The empty file is one 17-byte FINAL chunk and nothing else; an exact multiple of
  4 MiB does not get an extra empty final chunk. A zero-length FINAL message after full chunks is
  a valid secretstream shape (Ente's producers never emit it) and is accepted like the sequential
  decryptor accepts it.
- Chunk `k`'s ChaCha20 nonce is `(k + 1) as u32 LE || nonce_k`, with
  `nonce_k = header[16..24] XOR MAC_0[..8] XOR ... XOR MAC_{k-1}[..8]`; only the **first 8** bytes
  of each 16-byte MAC enter the nonce (`stream.rs:71-88`, `:145-150`).
- The Poly1305 key is keystream 0..32, the tag byte is keystream byte 64, the payload starts at
  keystream byte 128, and the MAC covers the 64-byte tag block plus the ciphertext with libsodium's
  padding quirk (`stream.rs:56-69`, `:90-126`, `:230-303`). `compute_mac` is copied verbatim from
  `:90-126` so the result is byte-identical to the vendored encryptor.

Only MESSAGE (0) and FINAL (3) tags occur in Ente files. The web upload stream passes exactly one
of them (`web/packages/gallery/services/upload/upload-service.ts:1258-1263`,
`web/packages/base/crypto/libsodium.ts:174-191`) and the vendored Rust wrapper maps `is_final` to
the same pair (`vendor/ente/core/src/crypto/stream.rs:51-53`). PUSH (1) and REKEY (2) are rejected
with `UnsupportedTag`: a REKEY would also reseed the key and reset the counter, so the fixed
`k + 1` counter cannot describe a rekeyed stream.

## API

```text
ChunkSource::len(&self) -> u64                       fixed ciphertext body length
ChunkSource::read_at(&mut self, offset, buf)         exact bytes, or SourceError
RandomAccessDecryptor::new(&Key, header, source)     layout validation, no body I/O
RandomAccessDecryptor: Read + Seek                   plaintext; EOF is validated
```

The source owns the ciphertext bytes. The next progressive-download slice backs it with a partial
cache file and answers `SourceError::Unavailable` for ranges that have not arrived; the reader
returns that as an `io::Error` with kind `WouldBlock`, and `stream_error(&io::Error)` recovers the
typed cause so an AVIO read callback can report `AVERROR(EAGAIN)` and retry. `StreamError::
is_retryable` is true only for `Unavailable`. A failed read never advances the position and never
copies bytes. A source that answers `Unavailable` keeps the nonce entries completed before the
failure; an authentication failure instead drops the entries derived from earlier MACs, so its
retry may read those metadata ranges again. The nonce scan runs on the read after a seek, not inside
`seek` itself. A terminal `SourceError::Io` whose kind is `Interrupted` or `WouldBlock` is exposed as
`Other`, so neither a standard `Read` loop nor a kind-based waiter retries it forever; the original
error stays recoverable as the typed cause. The reader blocks on source I/O by design; the AVIO
slice runs it on the FFmpeg decode thread, never the UI thread.

Seeking to the end (an MP4 with its `moov` atom at the end does this before any frame) is only a
position change: `SeekFrom::End(0)` returns the layout-derived length without validating the final
MAC. The next nonempty read at or past `plaintext_len` authenticates the last chunk; it inspects the
earlier chunks' tag bytes and stored MACs but not their payloads. Slice 2's downloader must therefore
fetch each earlier chunk's authentication metadata — its leading 1-byte tag and trailing 16-byte MAC,
17 bytes per chunk — before the last chunk's body. A successful tail read proves the last chunk's
payload and the final tag, not the authenticity of earlier bodies.

The decrypted chunk cache is one chunk in steady state: at most `DECRYPTION_CHUNK_SIZE` = 4 MiB + 17
bytes allocated, at most 4 MiB plaintext. While a new chunk is decrypted the cached chunk stays live,
so replacement transiently holds two such buffers (8 MiB + 34 bytes); the nonce table and the
caller's buffer are separate. The cache is replaced only after the new chunk authenticates, so an
error (including `Unavailable`) keeps the previous cache intact. Eviction and reader drop zeroize
the plaintext. The HChaCha20-derived key and the per-chunk Poly1305 key live in `Zeroizing`, the
`chacha20` and `poly1305` dependencies enable their `zeroize` features so internal cipher and MAC
state is cleared on drop, and the input `Key` stays owned by the caller and is never stored.

The MAC-derived nonce table grows lazily at 8 bytes per chunk, capped at 1 MiB (131,072 chunks,
512 GiB of ciphertext body); a larger body is rejected at construction with `BodyTooLarge` so a cold
tail read cannot allocate unboundedly. Seeking to chunk `k` reads, for each
earlier chunk not yet seen, its 1-byte encrypted tag plus its 16-byte MAC and never its body; the
tag read is what rejects an earlier FINAL or PUSH/REKEY. If an inspected prefix tag is not MESSAGE,
the reader reads and authenticates that whole chunk before reporting the structural error, so a
corrupt tag reports `Authentication` instead of masquerading as FINAL/PUSH/REKEY; that exception
runs only on an invalid stream. If the authenticated re-read says MESSAGE, the source served
different bytes for the chunk between the two reads, and the reader reports `SourceChanged`.
Earlier chunks are thus inspected but their stored MACs are trusted for nonce derivation; when a
chunk fails authentication, the reader drops the nonce entries derived from those MACs and a retry
rebuilds the chain from the header nonce. A source that served a wrong byte once and is honest
afterwards therefore heals on the next read, and the reported index names the chunk whose
authentication failed, not necessarily the chunk whose stored MAC changed. The re-read that may
report `SourceChanged` authenticates the prefix chunk without publishing it to the decrypted-chunk
cache, so a failed read leaves a previously cached chunk in place. Seeking backwards reuses
the table. A progressive source must still report a range only after its bytes are durably written,
answer `Unavailable` until then, and keep served ranges stable: the retry recovery handles a one-off
wrong read, not a source that keeps changing the same range.

## Failure rules

| Input | Result |
|---|---|
| Body shorter than 17 bytes, or a final chunk shorter than 17 bytes | `InvalidLayout` at construction |
| Body above the 1 MiB nonce-table budget (131,072 chunks) | `BodyTooLarge` at construction |
| A chunk's MAC does not match | `Authentication { index }`; no plaintext from that chunk |
| Last chunk's tag is MESSAGE | `MissingFinal` |
| Any earlier chunk's tag is FINAL | `EarlyFinal { index }` after that chunk authenticates |
| PUSH or REKEY on any chunk | `UnsupportedTag { index, tag }`; an earlier prefix is authenticated first |
| Any earlier chunk's tag byte is corrupt | `Authentication { index }` when a direct read or a prefix inspection sees a non-MESSAGE value; a value that decrypts to MESSAGE is only caught by reading that chunk |
| Prefix tag byte differs from the authenticated re-read | `SourceChanged { index }`; the source violated its stability contract |
| Source range not downloaded | `Source(Unavailable)`, retryable; output and position unchanged, completed nonce entries retained |
| Chunk authentication fails at index > 0 | nonce entries derived from earlier MACs are dropped and a retry rebuilds them; a source corrected to the honest MAC heals, a persisted tamper keeps failing |
| Tampered first-8 MAC byte of chunk `j` | chunk `j` and every later chunk fail (`Authentication`) until the MAC is honest again, then a retry rebuilds |
| Tampered ciphertext byte or MAC bytes 8..16 of chunk `j` | only chunk `j` fails (`Authentication`) |
| Tampered tag byte of chunk `j` | a direct read of chunk `j` fails (`Authentication`); a later cold read also fails (`Authentication { index: j }`) when the changed byte decrypts to a non-MESSAGE tag, which is always true for Ente's MESSAGE prefixes |

A boundary truncation removes the FINAL chunk; the previously non-final full chunk becomes the
last chunk and its MESSAGE tag is rejected. A mid-chunk truncation either fails the MAC or, below
17 bytes of final chunk, the layout. A later chunk's nonce breaks only when the first 8 MAC bytes
of an earlier chunk change; a corrupt earlier tag byte that decrypts to a non-MESSAGE value instead
fails the prefix inspection that the later read performs. A corruption that decrypts to MESSAGE
passes that metadata-only inspection and is only detected when the prefix chunk itself is read, so a
stream that already carried PUSH/REKEY on that prefix can hide it from later cold reads.

EOF is also an authentication point: a nonempty read at or past `plaintext_len` decrypts the last
chunk if it is not cached, so a zero-length file (whose only chunk has no plaintext) and the read
that follows a seek to the end both require a valid FINAL chunk. A seek alone never authenticates.
Reads stop returning plaintext at the first failure.

## No state machine

The reader has no modes or phases: position and cache state are plain values, every operation is
a pure function of them, and no asynchronous work exists. AGENTS.md's explicit-state-machine rule
therefore does not apply; a `step` machine here would only encode `pos` and `cached` twice.

## Tests

`crates/ente-media/src/stream_reader_tests.rs` covers: round trips for 0, 1, chunk−1, chunk,
chunk+1 and three chunks + partial bytes, each also compared with the sequential
`decrypt_file_data`; reverse, cross-boundary and seeded-random seeks; the lazy-read byte budget;
MAC, ciphertext and header tampering (both header halves); early FINAL, corrupt prefix tags,
missing FINAL, boundary and mid-chunk truncation, empty final chunk; PUSH/REKEY rejection;
unavailable range during a chunk body read and during nonce-table building, each retried
successfully, and a prefix MAC that lies once, which must heal on retry; a prefix tag that changes
between reads, reported as `SourceChanged` while the cached chunk survives; a body above the
nonce-table budget; terminal `Interrupted` and `WouldBlock` source errors; and seek semantics. The
PR body lists the mutation checks.

Not covered here: wiring to FFmpeg's AVIO, the progressive-download source, real-service downloads,
authenticity of an earlier chunk whose bytes are never read (its tag is inspected but its MAC is
only checked when it is read), and media larger than the synthetic in-memory fixtures.
