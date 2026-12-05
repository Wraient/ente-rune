# JPEG Fit and checkpoint spike, 2026-12-05

Feasibility evidence for [viewer design](../design/viewer.md), not production acceptance.
The local spike source `src/lockstep.rs` has SHA-256
`b2cc7c90285c0d912f16fec32ffafba00df399e2f69e2eec832777afc0751465`.
The report and experimental fixtures remain external research artifacts; this note records the
reviewed algorithm and measurements. Preserve a reproducible fixture generator/harness in the
implementation slice before using these numbers as a regression gate.

Source evidence at that hash: `CursorState` at lines 87–96 stores position, bit accumulator/count,
marker, EOB run and DC predictors. `decode_block` at 426–543 reads earlier nonzero coefficients
in AC refinement. `Decoder::new` at 560–570 skips AC-only scans in DC mode. `checkpoint`/`restore`
at 573–585 save and restore every cursor; `next_row` at 588–630 clears one row, advances every
scan over it, then increments the MCU row. `Idct`/`RowPixels` at 633–760 produce reduced rows
and crop rendering. Thus checkpoint restore starts a complete new row with every scan at the
same row boundary; it does not discard the history a refinement scan needs within that row.
The spike's parser uses unchecked assumptions and its windows read plaintext files; production
must add checked parsing, authenticated random-access I/O, quotas and cancellation.

| Fixture / path | Median time | Peak RSS |
|---|---|---|
| 600 MP progressive 4:2:0, 1080p DC Fit | 0.76 s quiet / 1.49 s loaded | 9.8 MiB |
| Same, 4K | 0.84 / 1.76 s | 25 MiB |
| 600 MP baseline 4:2:0, 1080p | 3.2 s | 9.8 MiB |
| Same, rc4 scaled / scanline-plus-area | 8.2 / 10.9 s | 94 / 16.5 MiB |
| 600 MP progressive rc4 eighth-scale | 9.2 s | 1,810 MiB |
| 100 MP progressive 4:2:0, lockstep / current image+zune | 1.20 / 1.69 s | 9.7 / 596 MiB |
| 100 MP progressive 4:4:4, lockstep / current | 1.83 / 2.69 s | 9.7 / 889 MiB |
| 100 MP baseline 4:2:0, lockstep / current | 0.75 / 1.15 s | 9.1 / 312 MiB |
| 24 MP baseline420 / progressive420 / progressive444 | 0.39 / 0.52 / 0.71 s | 9 MiB |
| 600 MP progressive420, 512² tile with checkpoint | 155 ms quiet / 220–315 ms loaded | 10.4 MiB |
| Same bottom-right tile, no checkpoint | 5.6–7.0 s | 6.4 MiB |
| Background index construction | 5.5–6.9 s | about 75 KB **index size**, not RSS |

Medians of 3–5 runs, load 9–18 on 12 cores, RSS from VmHWM. No paired full-app/GPU/crypto
measurements. Accuracy: 53.7 dB PSNR, max difference 2 versus zune eighth-scale; 51.8–52 dB at
24 MP; tiles 56.2 dB for 4:2:0 nearest chroma / 61.7 dB for 4:4:4. Production must improve/audit
chroma filtering and verify colour/orientation. DRI, arithmetic coding, CMYK and EXIF were not
implemented. No result here establishes coverage for those cases.

Choose lockstep Fit and checkpointed zoom; discard visible-block-only scan replay and coefficient
paging. Retain zune 0.5.15 for ordinary admitted outputs; do not move to rc4. Proposed upstream
asks (not yet filed): bounded lockstep progressive, DC extraction skipping AC-only scans, and
scaled scanlines and a supported public SIMD IDCT entry point. Baseline Huffman latency needs a placeholder and later DRI parallelism.

The naive full scalar IDCT made 24 MP at 4K Fit take 1.4 s. Production should use an optimized
safe separable integer AAN/LLM transform and reduced 4×4/2×2/1×1 variants, validated against
reference output. Zune 0.5.15's IDCT module is public only with `cfg(fuzzing)` (`src/lib.rs:182-185`);
request a supported API, never enable fuzzing configuration as a production workaround.
