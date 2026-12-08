# Upload hash fixtures

`pixel.png` is a synthetic one-pixel PNG, with no personal metadata.
`src/hash_vectors.rs` pins libsodium 1.0.22 `crypto_generichash` with a null key and
64-byte output, converted using standard padded Base64. Those are the same
parameters used by Electron's `chunkHashInit`/`chunkHashFinal` at official revision
82415edd33928745d9b0ac1b2eccbe6755d7ee7d (`web/packages/base/crypto/libsodium.ts:307-329`).

Inputs: empty, UTF-8 `abc`, the exact PNG bytes, and 4,194,304 bytes cycling
0..255 followed by UTF-8 `boundary`. The last fixture is generated in the test to
avoid storing a multi-megabyte synthetic blob. Short/Interrupted reads vary input
fragmentation without changing the digest. The expected digests were generated
independently with libsodium, never the Rust helper being tested.
