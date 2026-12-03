# Full-image WebP fixtures

Generated locally with Pillow's libwebp encoder from an 8x8 RGB gradient
`(25*x, 25*y, 12*(x+y))`; alpha is `15*(x+y)`. No account or personal image data.
Lossy quality is 90; lossless uses `lossless=True, exact=True`. The lossy alpha
fixture uses compressed ALPH (compression bits = 1). Animated WebP has two
horizontally mirrored frames and is rejected before pixel decode.

Tests assert literal pixel-plane reservations for image-webp =0.2.4, including
16x16/8x8 padded YUV planes and simultaneous compressed-alpha RGBA/green planes.
Changing that pinned codec requires auditing these allocation assumptions.

`alpha-lossy-raw.webp` replaces the compressed ALPH chunk with flags=0 and the
64 raw gradient alpha bytes, and updates the RIFF length/padding.
