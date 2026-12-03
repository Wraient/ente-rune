# Full-image WebP fixtures

Generated locally with Pillow's libwebp encoder from an 8x8 RGB gradient
`(25*x, 25*y, 12*(x+y))`; alpha is `15*(x+y)`. No account or personal image data.
Lossy quality is 90; lossless uses `lossless=True, exact=True`. The lossy alpha
fixture uses compressed ALPH (compression bits = 1). Animated WebP has two
horizontally mirrored frames and is rejected before pixel decode.

Tests assert conservative pixel-plane reservations for image-webp =0.2.4, including
16x16/8x8 padded YUV planes and simultaneous compressed-alpha RGBA/green planes.
Changing that pinned codec requires auditing these allocation assumptions.

`alpha-lossy-raw.webp` replaces the compressed ALPH chunk with flags=0 and the
64 raw gradient alpha bytes, and updates the RIFF length/padding.

`probe-*.webp` are 1024-square versions of the same gradients (values mod 256)
for the local-only RSS cross-check `tests/full_rss_probe.rs`, which decodes
each at its exact peak reservation in a fresh child process. `probe-alpha-lossy-raw.webp`
uses the same flags=0 chunk surgery (1 MiB raw alpha). They are not read by CI gates.

Crafted-container tests assemble generated chunks in memory to cover hidden ANMF
subchunks, static decoys, mismatched VP8 canvas dimensions, ambiguous coding and
trailing chunks outside the RIFF extent. The max-axis case uses the Rust encoder.
