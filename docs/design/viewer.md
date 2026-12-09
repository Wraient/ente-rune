# Viewer: bounded decoding without media refusal

Design revision 2026-12-05, owner directive: parity or better. This is a **target design**, not
implemented behavior. The current `features/ente-feature-viewer` machine and
`crates/ente-media/src/full_decode.rs:99-143,270-298` still decode native-size JPEG/PNG/static WebP
and refuse caps; the viewer runner/view are pending. [#57](https://github.com/Wraient/ente-rune/issues/57)
tracks replacement, [#58](https://github.com/Wraient/ente-rune/issues/58) prefetch, and
[#62](https://github.com/Wraient/ente-rune/issues/62) format/playback coverage. PLAN D8 is a slice
boundary, not permission to ship permanently unsupported video/live photos.

Official reference throughout: `ente-io/ente` at
`82415edd33928745d9b0ac1b2eccbe6755d7ee7d`, read-only clone resolved with `scripts/ref-src.sh`.
Paths beginning `web/` or `desktop/` refer to that revision. The source sends an image URL to
PhotoSwipe (`web/packages/gallery/components/viewer/data-source-core.ts:278-284,319-331`), using
original/converted blobs (`web/packages/gallery/services/download-core.ts:537-562`). It does not
impose our 128 MiB cap; that does not imply Chromium can decode every possible file.

## User contract and pipeline

Fit opens at the physical display resolution after orientation, preserving aspect ratio, alpha
and colour. It never allocates a native full-resolution frame merely to resize it afterward.
A huge panorama must open and zoom to original detail. Source dimensions, not preview dimensions,
drive zoom/pan, Info and the original-size preset. A preview may paint while work continues;
zoom requests a higher-resolution level or original-source region tiles, never magnifies the
Fit bitmap as the final result. Tile boundaries include the resampling halo and cannot seam.

Keep original **ciphertext** on private disk. Remove the encoded-input size rejection entirely:
a measured 600 MP 4:4:4 JPEG is 168 MiB. The bound applies to windows, never the file length.
`vendor/ente/core/src/crypto/stream.rs:16-20,72-97` uses 4 MiB secretstream messages with
`ABYTES = 17` authentication bytes. Secretstream state can advance from the key/header and earlier MACs at fixed offsets without
decrypting every earlier payload; the current vendored API exposes sequential pull, not a seek API.
A seek adapter must preserve rekey/final-tag and authentication semantics.

For multi-cursor progressive JPEG choose a **session-key-encrypted seekable encoded-source spool**, rather than snapshots of the
private secretstream state. Sequentially authenticate/decrypt the original, re-encrypt into
independent 64 KiB AEAD pages with a fresh zeroizing in-memory session key, then require the
original final tag and EOF before publishing the spool. Authenticate source revision, page number,
length and generation; use unique nonces. Reject page substitution, truncation and reorder.
Only then start random-access decoding, sharing an 8 MiB page/window cache across scan cursors.
A source chunk must authenticate before use; about ten progressive cursors retaining separate
4 MiB chunks would exceed the 8 MiB window budget. The spool's smaller independently authenticated
pages solve that working-set problem. Single-cursor baseline JPEG and PNG can stream directly,
skipping the spool; admitted ordinary zune decode remains the MVP path. The two secretstream
buffers and decoder page cache do not coexist: spool creation and decoding
are separate admitted phases. Per-scan cursors have small windows within that shared cap.
This avoids cloning/exporting cryptographic internals; the new headless spool adapter is explicit
implementation work, not an API the current decryptor already exposes. First-open decrypt/spool
latency and encrypted disk I/O are **not included** in the codec spike timings below.

Use private directories/0600 files; retire work on close/logout and erase the session key at last
reader release. Sweep stale encrypted spools/tiles at startup before admission. Persist no plaintext media or key; a crash leaves only
ciphertext. This encoded-source spool is not coefficient paging: **no coefficient paging fallback**
is planned. Encrypt any persisted tile/index too, or keep the bounded index only in memory.
Electron keeps originals in blobs and scopes conversion temp files with `finally`
(`desktop/src/main/services/image.ts:24-30`). Disk quotas bound speculation; disk-full/I/O failure
keeps the thumbnail/preview and offers storage recovery, not a corrupt-media diagnosis. Account
for both original ciphertext and roughly one encoded-size encrypted spool (plus page tags),
reuse them for pan/replay, and never re-download merely because placement was refused.

Decode workers own one admission lease through scratch, result queues and upload. Every CPU/GPU
allocation (including codec planes, row/coefficients, metadata, colour transform, orientation,
encoded windows and upload staging) is reserved before use. Return unused bytes only after actual
drop/GPU retirement. No unaccounted view clones. Cancellation fences replies, and a retired
worker retains its reservation until exit; no replacement alongside a stuck worker. Isolate the
worker so a permanent hang can be terminated/reaped and restarted with bounded memory rather than
requiring app restart (#57, superseding the conditional isolation policy in #40).

Atlas extent or placement refusal is a planning input: split into independent smaller textures
or reduce the provisional decode and retry after real space is released. Keep a smaller visible
preview; refine with tiles to the requested density. Do not retry the same failed placement in a
frame loop. At a 1-pixel tile floor, wait for capacity/recreate the surface with a recoverable
renderer error. This is never a terminal file error. A renderer defect is fixed in Rune first.
“Could not be previewed” is reserved for content genuinely undecodable after applicable format
fallbacks; unsupported-by-our-current-backend is a tracked gap, not evidence of corruption.
Network, storage, worker expiry and resource pressure have distinct recoverable presentations.

## Landed engine extension contract (#46)

Implemented by the [S4 PR-2b engine runner](viewer-runner.md). The feature
adapter and Rune view remain follow-up slices; the legacy API below is retained.

Every `FetchFullFile` and `DecodeFull` must receive an absolute, attempt-tagged
deadline when the runner accepts the effect. The decode deadline includes waiting
for the permit and hand-off; progress must not extend either deadline. The runner
atomically selects exactly one terminal outcome (completion or expiry), retires
the issued attempt before publishing it, and fences late workers before publishing
or starting follow-up work. Expiry emits `FetchFailed` with `FetchFailure::Transient`
or `Decoded` with `DecodeFailure::Rejected`, carrying the original file id and
attempt. These events use the existing bounded retry path. PR-2 queues behind its single decode permit until the absolute deadline and
reports expiry as `Rejected`, which counts toward the retry cap like any other
decode failure; there is no retry-free saturation input. Keeping fetched
payloads across saturation instead of re-fetching is the existing #17
limitation. Queueing behind the permit applies to `FullBusy::Busy` only: when
a timed-out worker is still running, the lane reports `FullBusy::Wedged` and
the runner publishes the decoder failure immediately instead of waiting, so
the adapter must not expect the same wait in both cases. A supervisor already
parked in `Busy`, however, still answers its own deadline: expiry publishes
`Deadline`, not `Decoder(Wedged)`, even if the lane has since become wedged.
Runner deadline timers are separate from the machine's single retry/control
`WakeAt` timer.

Cancelling or timing out a non-cancelable decode must not release its permit while
its buffer is still live: the worker retains ownership until it exits and drops
the buffer. A queued replacement has its own deadline and can fail without ever
allocating. A timed-out result awaiting UI hand-off is dropped under the same
terminal-outcome arbitration, releasing only its own permit. A late answer never
releases a newer attempt's permit. The engine runner tests hung fetches, queued and running
decode expiry, completion/expiry races, and close/reopen before late completion.
See [the runner contract](viewer-runner.md) for verified scope and caveats;
feature/UI wiring remains separate.

This is the existing transport/deadline contract. Its plaintext staging and fixed input caps
remain legacy gaps; apply the migration below when wiring the replacement reader.

PR-2: services run effects (engine fetch, full-size decode, pixel hand-off,
timers, fullscreen) and route engine/decoder answers back as events. Decode runs
off the thumbnail pool — that pool's 64 MiB result budget fits thumbnails, not
full pixels — in a dedicated full-image lane honoring `DecodeFull.max_bytes` and
dropping generations older than `DecodeGeneration`. Decode permit: PR-2 runs at
most one decode at a time and holds that permit until the running task exits and
drops its buffer or hands it off. A queued decode from an older generation that
has not started is discarded without allocating; a running decode from an older
generation runs to exit and its result is dropped before hand-off (the machine
ignores the stale attempt and releases nothing). So even when a fetch completes
while a cancelled decode still exits, allocations never overlap: at most one decode operation
with its reserved output/codec pixel planes beside the serial fetch. The permit stays with a decoded
result through the hand-off queue until the UI transfers it into the accounted
cache or drops it: a newer decode waits for the permit even when its own fetch
already finished, so a select landing mid-decode waits for hand-off, then
decodes at the full cap. PR-3: Rune view
(open/zoomed/info/shortcuts/failed scenes), gestures/keys as events, headless
`--scene viewer-*` snapshots. Gesture binding: `TapImage` and `ZoomBy` focal
points are logical points measured from the viewport centre (`(0, 0)` zooms
about the centre); PR-3 converts window coordinates before emitting them.
Single-tap visibility uses `TapBackground` (PR-3a): official single tap toggles
controls without H's persistent lock, while `ToggleControls` locks hidden and
`TapImage` zooms. Mouse:
a click on a zoomable still zooms, else nothing (upstream `imageClickAction`
default `zoom-or-close`, close disabled by ente at `photoswipe-core.ts:149`); a
background click toggles visibility lock-free (`bgClickAction` at `:151`).
### Runner spool migration

The landed #46 runner is a **legacy implementation**, not the encrypted-spool design above.
At main `c873333`, `crates/ente-sync/src/viewer_fetch.rs:20-23,42-56` still creates plaintext
`.viewer` files under a 129 MiB fetch bound, and `docs/design/viewer-runner.md` describes its
four-slot process-wide registry. These are tracked gaps under #57, not privacy/format exceptions
or a claim that this design PR already replaces the storage implementation.

The implementation slice must retarget the existing reservation/install/live/pending-deletion
registry to the **encrypted source bundle**: original ciphertext plus any encrypted seekable
spool. Keep the four-source entry bound and count admitted writers, live/retired readers and
pending/orphaned paths across engine generations. Both files' disk bytes are charged to their
source bundle; encryption must not create an uncounted parallel cache. Keys and reader leases
survive until actual worker exit, with zeroization at last release. Failed unlink or uncertain
metadata keeps a charge until removal/absence is confirmed; logout and partial wipes reconcile
confirmed removals too (#80).

Remove the legacy 128/129 MiB per-file/transfer rejection when this reader lands. Entry admission
and speculative disk quotas cause eviction, waiting or recoverable storage pressure, never a
permanent content error. Admit a current source larger than the speculative byte quota with its
own finite actual-size lease after evicting speculation, or report insufficient physical storage
recoverably. RAM remains limited by the window/codec leases, independent of encoded file length.

Keep the startup sweep for **legacy plaintext `.viewer` files** after changing to a distinct,
versioned encrypted suffix (for example `.viewer.enc`). Sweep stale encrypted spools too, before
new admission, while preserving registry-protected live/retired readers and their identities.
Never treat a cleanup queue failure as completed deletion. Upgrade cleanup is best-effort unlink,
not secure erasure of old plaintext blocks. Preserve the documented Windows/open-handle and
cross-process profile-lock caveats; the process-local registry does not solve #49 by itself.

Carry the directory hardening tracked with #80 into both paths: validate cache/spool directories
are owned by the expected user and are not symlinks/reparse points **before** permission changes.
Use safe handle-relative/no-follow creation and verify directory identity/ownership on the opened
handle, rather than a check-then-open race. The current `session::private_dir` create/chmod helper
is not proof of that contract. Test foreign-owned directories, symlink substitution, mode/ACL
failures and cleanup containment on each OS; never chmod an untrusted symlink target.

Keep #46's removal of `sync_all` (`viewer_fetch.rs:151-153`). Authenticate final tags and drain
user-space write buffers before publishing Ready; these disposable files need no forced durable
flush. Cache/vault durability rules are separate. Crash remnants must be encrypted and reclaimed
at startup, not made durable plaintext by an added fsync.

## Locked decoder audit (2026-12-05)

`crates/ente-media/Cargo.toml:10-11` enables `image` JPEG/PNG/WebP only; workspace
`Cargo.toml:40-42` and `Cargo.lock:2363-2386,3739,6950-6967` lock `image 0.25.10`,
`image-webp 0.2.4`, `png 0.18.1`, `zune-core 0.5.4`, `zune-jpeg 0.5.15`.
No AVIF, HEIF, JXL or RAW decoder is enabled here. The desktop build unifies Rune image features: at Rune rev
`45e2375524e64ba4b45ea3f1800056c8a6774f91`, `crates/rune-image/Cargo.toml:36-37` also enables
GIF/BMP/ICO, which can reach the generic media reader incidentally. GIF
`image-0.25.10/src/codecs/gif.rs:113-118` reads only the first frame through this API.
These are not audited headless format guarantees; see the ledger. A codec appearing in
Cargo.lock alone (e.g. TIFF) does not establish an enabled format.

Registry citations below are relative to the selected Cargo registry's `src/<registry>/`, not
machine paths. The locked zune source files were checked against cached `.crate` archives whose SHA-256
matches Cargo.lock. This matters: core exposes a scaling option which this JPEG version does not
consume. These are API/source findings, not measured decode benchmarks.

| Format/backend | Actual locked API and limit | Bounded Fit and full-detail zoom plan |
|---|---|---|
| JPEG, baseline/sequential | Locked `image-0.25.10/src/codecs/jpeg/decoder.rs:30-40,148-164` buffers input/native output; `zune-jpeg-0.5.15/src/decoder.rs:265-271,827-844` requires full output. Core's scale option has no consumer in that locked JPEG version. | Keep locked zune 0.5.15 for normal-size output that already fits the requested density and full working-set lease. For large/resized Fit use our headless lockstep row decoder, reduced IDCT and incremental area downscale; zoom uses row checkpoints. No rc4 dependency change. |
| JPEG, progressive | Locked `zune-jpeg-0.5.15/src/mcu_prog.rs:99-105` allocates full coefficients; rc4 scanlines also wait for stable coefficients. | Use the same lockstep decoder: DC-only at <=1/8, reduced IDCT otherwise. Advance all scans per MCU row, keeping that row’s complete refinement history. Full-detail zoom restores all scan cursors from a row checkpoint; same-band tiles share decoding. No visible-block-only replay or coefficient paging. |
| PNG, static/16-bit/Adam7 | `png-0.18.1/src/decoder/mod.rs:516-547` has row/pass APIs, but width-sized scratch; `:155-177` excludes caller storage. `unfiltering_buffer.rs:53-90` also reserves unfilter/drain buffers. | Decode rows, area-downscale incrementally. Adam7 Fit accumulates pass contributions one output tile at a time, replaying as needed, so no source canvas/spool is needed. Wide-precision accumulation lives in the charged codec workspace, not an uncounted viewport-sized float canvas. Zoom replays rows/passes and keeps only the requested original samples. Extremely wide rows beyond workspace need an upstream chunked-unfilter API; current row APIs alone are not dimension-independent. |
| WebP, lossy/lossless/alpha | `image-webp-0.2.4/src/decoder.rs:659-687` requires complete output and may allocate another alpha frame. `:752-870` adds animation frames/canvas. No public scale/region API. `:421-422` masks after adding one, mapping simple VP8L 16,384 to zero. | Upstream fix the dimension bug, then add bounded sink/tile decoding: page lossless history/transform planes and animation disposal canvases to disk; stream lossy rows into the scaler. Keep current audited full decode only when no resized Fit output is required and **all** simultaneous storage fits. For a source larger than Fit, bounded sink/tile decoding is required even if a whole frame could fit the RAM ceiling. Falling back to a whole WebP buffer and resizing is forbidden. |
| GIF / APNG / animated WebP / animated AVIF where Electron plays it | Animation not implemented by this lane (GIF first-frame decoding may be enabled by desktop feature union); WebP explicitly rejected at `full_decode.rs:272-273`. | Incremental frame decode, bounded current/next frames and disposal tiles on disk; frame timers only while playing. Zoom uses the same source-resolution tile contract; never silently freeze animation to claim support. |
| HEIC/HEIF, RAW, TIFF, JPEG 2000, PSD | No explicit lane decoder. Official desktop uses sips/vips, not a Rust-only restriction. | Baseline: same subprocess converter as Electron (owner approved 2026-12-05), with viewport thumbnail/region output. See converter contract below. Native Rust adapters are later improvements. |
| AVIF, BMP, SVG and other stills | AVIF not enabled by media; Rune's `avif` feature has avif-parse/rav1d/yuv. Native `rune-image/Cargo.toml:36-37` unifies GIF/BMP/ICO; its default `svg` feature uses resvg. | Evaluate extracting/reusing the safe headless codec boundary for AVIF, without depending on Rune from ente-media. BMP/ICO need explicit media features/tests; SVG needs safe rasterization and verified official fixtures. Audit scaled/region output and codec reference planes before claiming a bound. |
| Video/HLS/live/motion photos | No player in the current viewer. | Bounded demux/decrypt/decoder queues, viewport-sized output surfaces, audio/seek clocks and disk spool for required conversion; live photos combine the still tile machine with a separately owned playback machine. Codec reference-frame peaks must be counted; no whole movie in RAM (#62). |

### JPEG choice and measured feasibility

Keep `zune-jpeg 0.5.15` for the existing bounded normal-size path; **do not upgrade to rc4** for
this work. The 2026-12-05 spike compared rc4 row/scaled output and our own lockstep decoder.
Its sanitized measurements and source evidence are recorded in
[the spike note](../research/jpeg-fit-spike.md). Production code belongs in headless `ente-media`,
roughly 1,000 lines split into reviewable slices, with an optimized safe Rust separable integer AAN/LLM IDCT (libjpeg's `jidctint` is a
reference), plus reduced 4×4/2×2/1×1 variants. Locked zune's `src/lib.rs:182-185` exposes
`idct` only under `cfg(fuzzing)` despite public selectors in `src/idct.rs:51-103`.
Do not enable that internal configuration in production; request a supported public SIMD
entry point upstream and adopt it only after API/quality validation.
No first-party FFI/unsafe or Rune dependency is needed. The spike is feasibility evidence, not a
hardened production decoder: malformed streams, resource accounting and complete JPEG coverage
remain acceptance work.

A progressive refinement scan depends on previous nonzero coefficients, including blocks outside
the requested crop. Therefore replaying scans while retaining only visible blocks is invalid for
ordinary libjpeg progressive scripts. Instead keep one entropy cursor per scan and advance **all
scans for each MCU row**, then discard that row after reduced IDCT/downscale or tile extraction.
For Fit at least 8× smaller on both axes, DC gives the 8×8 block mean before rounding/colour;
skip AC-only scans. Larger Fit uses reduced/full IDCT and streaming area downscale, not a full
source canvas. At 30,000×20,000, native RGBA8 alone would be 2,288.82 MiB; the selected path
never allocates it. Full-row 4:4:4 i16 coefficients are about 1.38 MiB, rather than 3.43 GiB
for the entire image. The row width, component sampling and scan-table allocations must be
checked before admission; exceptionally complex headers use bounded encrypted metadata storage
or sparse indexing, not file-size refusal.

After Fit, build a background **row-checkpoint index every eight MCU rows**, storing each scan's
byte offset, bit accumulator/count, marker/EOB-run state and DC predictors. Restore every cursor
at the closest earlier row checkpoint, decode the short band in lockstep, and return requested
original-detail tiles. Same-row-band requests share one decode. Index construction uses the same
serial codec lane as decode and yields to navigation; speculative tiles cannot multiply workers.
The measured 600 MP index was about 75 KB. Reserve a 4 MiB total index pool across four sources;
when needed increase checkpoint spacing/evict and rebuild, trading seek latency rather than
rejecting media. No full coefficient file or paging fallback is needed. Until a suitable checkpoint is ready,
first zoom may wait for index construction (5.5–6.9 s for the complete measured pass); the
155–315 ms figures are indexed tile service, not a guaranteed first-zoom latency.

Lane tests gate inside worker admission, completion and running decode, prove
drop-before-release and every close boundary, exercise 1,000 refused replacements,
and decode JPEG files with all eight EXIF orientations. Real WebP fixtures check
conservative admission thresholds and the reservation at pixel admission; over-cap attempts
must reach no pixel allocation. The public preflight test observes zero codec reads,
and the growing-input gate checks the codec stage after format detection. They do not claim engine deadline,
network, UI or real-service validation.

### Slide view and scenes (S4 PR-3a)

`view::ViewerView` renders the current slot and owns only handles acquired through
`PaintFull`. Each dispatch removes handles not backed by a Ready slot; closing or
replacing drops all of them. Retired handles are emptied before dropping, so a
clone in Rune's previous element tree cannot retain CPU bytes until the next commit.
While the full image is absent, the grid thumbnail stays visible, laid out at the
full-image dims when its aspect ratio matches within 0.1 (blur-up, mirroring
`data-source-core.ts` `thumbnailDimensions`), else at its own dims. Root layout measurements arrive as `Resized` events;
click, wheel and pinch focal points are converted from that untransformed root
into viewport-centred logical points. Rune owns focus and pointer capture. The
view's explicit pointer machine translates drag positions into incremental pan.

`TapBackground` now implements lock-free visibility toggling: WindowedVisible ↔
WindowedHidden; FullscreenVisible → FullscreenAutoHidden; either fullscreen-hidden
state → FullscreenVisible with a fresh three-second deadline. Closed ignores it;
both overlays ignore it. Unlike H, it never creates FullscreenLockedHidden.
PointerMoved can consequently reveal tap-hidden fullscreen controls.

The app exposes fixture-only `viewer-*` scenes, without connecting the gallery or
engine. Fetch, decode, timer and fullscreen effects are not executed by these
scenes; every fixture completion carries the issued attempt. There are no new
asynchronous operations or terminal-answer paths in this slice. WakeAt/Wake stays
the sole auto-hide path. I/? retain their existing machine mappings; the Info UI
waits for its own slice (PR-3b renders the Shortcuts UI and overlay focus, and
the view still holds `I` inactive). No editable fields are introduced.

Snapshot coverage merges presentations that are visually identical: Backoff and
Preparing (including BudgetSkipped); decrypting fetch and Decoding; auto-hidden and locked-hidden
fullscreen controls; video, live-photo and unknown-kind unsupported messages.
Reduced-cap failures share the retryable presentation. Tests retain separate
machine/input probes where the behaviours differ.
`I` keeps its machine mapping but the view holds it inactive until the Info slice
renders the panel, so it can never open an invisible overlay that swallows keys.
`?` opens the Shortcuts dialog; F and the `⋯` menu's Go fullscreen/Exit
fullscreen item toggle fullscreen with a real host path: `input` forwards the
machine's `SetFullscreen` to the window via `tx.set_full_screen`, and a
`WindowFullscreenSync` machine (`Unseen`/`Assumed`/`Synced`, total `step_sync`)
folds the OS-confirmed state (`Cx::is_full_screen`) into polled reconciliation
at the head of `input`/layout, so the chrome — including the menu item label —
converges with the window, including open-into-fullscreen and refused requests.
Like the Photos app (`photoswipe-core.ts:1414`), this client shows no toolbar
fullscreen button. Fixture fullscreen scenes declare `Assumed` (no window behind
them). The rest of the PR-2 effect routing (fetch/decode/timer/fullscreen
follow-ups) stays deferred.

Ready pixels fit the texture limit by contract; oversize is the decode lane's
job (display-resolution decode for Fit, higher-res/region decode for zoom —
see issue #57; the `image_protocol` module is the replacement lane and is
still unwired). Until that lane lands, an over-limit decode emits a Resample
effect instead of painting: the slot stays Decoding under its live attempt,
the host downscales on a blocking worker (box filter, aspect preserved) and
answers through the normal Decoded path, and a stale answer dies silent. If
the per-GPU texture limit ever drops below an admitted image, the view shows
the thumbnail placeholder, never a terminal error; a paint-time placement
refusal must route back for a smaller decode, never fail the slide.
| Offline spike case (600 MP unless noted) | Time | Process peak RSS |
|---|---|---|
| Progressive 4:2:0 Fit 1080p, DC lockstep | 0.76 s quiet / 1.49 s loaded | 9.8 MiB |
| Same, 4K Fit | 0.84 / 1.76 s | 25 MiB |
| Baseline 4:2:0 Fit 1080p | 3.2 s | 9.8 MiB |
| Progressive 512² detail tile, checkpoint index | 155 ms quiet / 220–315 ms loaded | 10.4 MiB |
| Index construction | 5.5–6.9 s | about 75 KB index (not total RSS) |
| Progressive rc4 eighth-scale comparison | 9.2 s | 1,810 MiB |

Medians of 3–5 runs; machine load 9–18 on 12 cores. These are headless plaintext-file timings,
not app/crypto/GPU results or universal bounds. Every measured lockstep case stayed <=25 MiB.
The 32 MiB codec/scaler reservation below is a proposed allocation ceiling to enforce and verify,
not an inference that all JPEG variants fit because these fixtures did. Baseline's 3.2 s exceeds
the ~1.5 s target; retain the thumbnail placeholder throughout, with progress/cancellation.
DRI restart-marker parallelism is a follow-up, not a reason to hide this delay.

Track **DRI/restart correctness, arithmetic coding, CMYK/colour and EXIF orientation** before
claiming full JPEG parity. The current path/converter remains available only when its whole
working set is admitted; missing large-variant support stays a #57/#62 gap. Validate corrupted
input, chroma quality and metadata; the scalar spike used nearest chroma (not final quality).
Its naive scalar full-IDCT also makes some Fit timings pessimistic: 24 MP at 4K took 1.4 s.
Validate the optimized integer variants against reference crops/rounding and measure again; do
not promise an unmeasured speedup.
Ask [zune upstream](https://github.com/etemesi254/zune-image/issues/new) for bounded lockstep
progressive, DC extraction skipping AC scans, and scaled scanlines, and a supported public SIMD IDCT entry point; these are issue links **to
file later**, not already-filed work or dependencies on the critical path. rc4 has scanlines,
but they do not solve bounded progressive storage and were slower on the baseline fixture.

For PNG, a 30,000-wide 16-bit RGBA row is 240,000 bytes. Unfilter/drain and output/scaler scratch
need roughly **1.7 MB** (`png-0.18.1/src/decoder/unfiltering_buffer.rs:53-90`), plus charged
Fit output/accumulation. Adam7 Fit accumulates each pass into bounded output tiles; replay passes
for zoom without a full source canvas or spool. The 600 MP JPEG/PNG allocation targets are
<=123.65 MiB CPU / <=71.65 MiB GPU at 1080p, and <=240.57 / <=188.57 MiB at 4K, as below.
Extremely wide PNG row APIs still need chunked unfiltering upstream; these ceilings are not a
claim that the existing wrappers implement dimension-independent decoding.

### Converter baseline and packaging

Owner sign-off (2026-12-05): **bundle vips on Linux/Windows; use built-in sips on macOS** for
HEIC/RAW/TIFF/PSD/JP2. Official `desktop/src/main/services/image.ts:33-61` chooses those programs;
`desktop/scripts/vips.js:6-28` packages vips `8.18.7-1` (libvips 8.18.7), `:37-94` re-hashes an
existing file, streams into a private temporary file, refuses an oversized download, verifies the
SHA-256 and publishes atomically with mode 0744, and `:96-109` selects the platform asset.
`desktop/scripts/postinstall.mjs:15` and `desktop/scripts/beforePack.js:6-10` fetch it before dev
and packaged runs. macOS has no bundled vips baseline.

**Slice 9 status: pinning, bundling, locator and scratch validation are implemented; slice 10
(#102) adds the headless conversion adapter below, viewer wiring remains.**
The helper is pinned in [`packaging/vips/manifest.json`](../../packaging/vips/manifest.json) and
`scripts/fetch-vips.py` is the fetch/verify step. The manifest also records licence, source and
notices; the packaged libvips is LGPL-3.0-or-later (upstream libvips is LGPL-2.1-or-later, and the
packaged GLib-family dependencies are LGPLv3 via the "any later version" clause; libraw is
LGPLv2.1). The release's dependency notices are at
<https://github.com/ente/libvips-packaging/blob/main/THIRD-PARTY-NOTICES.md>.

| Target | Asset | SHA-256 | Size |
|---|---|---|---|
| `linux-x86_64` | `vips-x64` | `23080fc90f113d3689d6c50e6e8c1f3f080813242c109d2b720fee002153f034` | 19,507,632 B (19.51 MB) |
| `linux-aarch64` | `vips-arm64` | `6c8f9c7d33a3995acda6d63e3aed1ddd4fb353217b63a7b17fa73debb0a6b111` | 18,719,728 B (18.72 MB) |
| `windows-x86_64` | `vips-x86_64.exe` | `91f5b1299b59452cff1762e7f4b1700fc4fd096306af76af1df394238265ff0b` | 31,219,200 B (31.22 MB) |

The manifest's `installed_size` equals the asset size: each helper is a single executable. `fetch`
stages it at `<out>/<target>/helpers/<install_name>`; the installer copies that `helpers/`
directory next to the executable, so the locator sees `<exe dir>/helpers/vips` (`helpers/vips.exe`
on Windows), never `<exe dir>/vips`, and a distribution's `/usr/bin/vips` is not mistaken for our
bundled helper. Upstream also
publishes a Windows arm64 helper (`vips.js:24-28`), but this client has no Windows arm64 target; the
locator reports `UnsupportedPlatform` there instead of guessing. The `packaging` CI job runs the
manifest fixture and `python3 -I scripts/fetch-vips.py verify` with `target/vips-cache` cached on the
manifest hash, so an unchanged pin is re-hashed rather than downloaded again. To update, change
every field from the official `vips.js` pin and rerun both commands; a mismatched size or digest
fails before anything is published. `bundle --target <t> --bundle-dir <dir>`
installs `<dir>/helpers/<install_name>` plus `THIRD-PARTY-NOTICES.md`, checks
the notices name the manifest version and LGPL, and refuses helper+notices
over `size_budget_bytes` (33,554,432). CI `linux-release` uploads
`app-bundle-linux-x86_64` (binary, `helpers/`, notices; `vips --version`
smoked), the Windows `build` job uploads `app-bundle-windows-x86_64`, and
`bundle-linux-aarch64` proves the arm64 pin bundles and runs; macOS bundles
nothing (sips). An OS installer laying down the same directory is still #62
work.

[`crates/ente-media/src/converter.rs`](../../crates/ente-media/src/converter.rs) resolves
`<exe dir>/helpers/vips`, then the debug-build-only, absolute `ENTE_VIPS_PATH` override, and uses
`/usr/bin/sips` on macOS. Release builds ignore the override, matching the official app, which has
none (`image.ts`: `isDev ? "build" : process.resourcesPath`). It returns a typed
available/unavailable result (unsupported platform, relative override, missing/non-file/
non-executable/unreadable program) and exposes the exact official argv as the slice-10 hook; it
never spawns a process. [`crates/ente-media/src/scratch.rs`](../../crates/ente-media/src/scratch.rs)
owns a fixed `ente-<uid>-converter-v2` leaf below the caller's base directory: it creates it 0700,
refuses an existing non-0700 or foreign-owned directory instead of chmodding it, creates sessions
and 0600 files relative to opened `O_DIRECTORY | O_NOFOLLOW` handles with `O_EXCL | O_NOFOLLOW`,
and cleans on drop plus a best-effort startup sweep. The previous
`ente-<uid>-converter` leaf is deliberately left untouched so new and old builds never sweep each
other's live sessions; its plaintext cleanup remains under #62. The official `temp.ts:10-24`
checks owner and 0700 mode; this is the same contract with handle-relative creation and no-follow
cleanup. The base parent must not be writable by another user; descriptor-relative recursive
removal remains #62 hardening. Windows rejects symlinks and reparse points but
cannot verify the profile ACL through `std`, so owner/ACL and by-handle verification remain
slice-10 per-OS acceptance work. The CI bundle artifacts ship the notices file next to the helper (full LGPL
texts appended in `packaging/vips/THIRD-PARTY-NOTICES.md`, with
corresponding-source locations); an OS installer laying down the same
layout, and recording the Windows reparse-placeholder sweep, remain #62
acceptance work.

### Headless converter adapter (slice 10)

`crates/ente-media/src/convert.rs` implements the synchronous conversion step for the exact
official list: `arw`, `cr2`, `cr3`, `dng`, `heic`, `jp2`, `nef`, `nrw`, `orf`, `pef`, `psd`,
`raf`, `rw2`, `srw`, `tif`, `tiff`, plus `heif` (`web/packages/media/formats.ts:4-21,26-29`). It
writes the input as a 0600 file, pre-creates the JPEG output 0600, and runs the existing
`Converter::conversion_command` argv (`desktop/src/main/services/image.ts:33-61`). A fresh
`ente-<uid>-converter-v2` session per attempt keeps both files private and deletes them on
drop; `ente-sync`'s `Engine::start` calls `ScratchRoot::prepare` under the cache lock so the
startup sweep runs before the viewer exists. Opening holds the root `.sweep.lock` only when it
is free: a sweep already running elsewhere is skipped rather than awaited, and a sweep failure
is logged, so neither startup nor a standalone `locate` waits for maintenance. Session creation
also uses the root lock, and conversion retries a busy root while checking its cancellation and
deadline, so a sweep cannot delay a conversion unobservably. Each live session/result holds an
`owner.lock`, and cleanup releases that lock and removes the directory while still holding the
root lock, so a sweep or a same-label replacement cannot interleave with the path-based removal.
The sweep retains at most 1,024 paths / 1 MiB of path bytes and stops after a one-second
budget; remaining entries are retried by the next open/start. A concurrent engine start or a
second `locate` therefore cannot delete an active attempt or a retained `ConvertedJpeg`.
`ImageConverter::locate(cache_dir)` uses `ScratchRoot::open`; `convert`/`convert_with(&ConvertCancel, extension, &bytes)`
return a `ConvertedJpeg` that owns the session and exposes `len()`, `open()` and `read_all()`. The
viewer decode runner should call it from its existing worker before native decode; no viewer
wiring is part of this slice. The caller charges `len()` against its memory budget before reading
and owns cancellation: cancel on supersede, viewer close or engine shutdown (#31).

There is **no output-size refusal and no default deadline**, matching Electron's `convertToJPEG`
(`image.ts:12-31`) and its fallback to the original blob (`convert-core.ts:29-56`). A caller may
opt into a deadline with `with_timeout`; `ConvertCancel` is the normal termination path. Errors
are typed: unavailable converter, unsupported input, scratch/I/O, timeout, cancellation, nonzero
exit, empty output and unsafe output (symlink/non-regular file). Output is checked as a regular
file and reset to 0600 after the helper exits; on Windows the base inherits ACLs, so it must be a
trusted, restrictive directory. The process lifecycle remains an explicit
`ProcessState`/`ProcessEvent`/`ProcessEffect` machine with attempt-tagged events: spawn → wait →
exit, or deadline/cancel → kill → reap. On Unix the helper runs in its own process group, so a
timeout or cancellation kills the whole converter tree; the wait is a 10 ms slice loop only while
a conversion runs. A cleanup failure is best-effort: the next `open`/start retries stale sessions,
and the engine logs a failed sweep without blocking login/sync.

Linux tests generate a 32×32 TIFF and HEIC fixture (HEIC via `heif-enc`; no committed binaries),
assert both are ≤50 KiB with a synthetic-image licence note, convert both through the real fetched
libvips 8.18.7, and skip with an explicit message when the helper is absent. Fake shell helpers
cover timeout, cancellation, nonzero exit, symlink/directory output, vips-and-sips 0600 output
mode and a cleanup failure that must not discard good bytes. CI's `linux` job stages the pinned
vips helper and requires the HEIC fixture. A measured 4000×3000 TIFF → JPEG conversion with
libvips 8.18.7 took **0.106 s** wall and **47.7 MiB** peak child RSS on this Linux x86_64 machine
(warm cache; helper process only). Thumbnail/region output, actual loader RSS per format, the
non-persistent/encrypted scratch backing and the viewer call site remain #62 work.

Use `vips thumbnail` for Fit (official thumbnail invocation `image.ts:138-148`), and demand-driven
region extraction for detail. For sips, use bounded thumbnail output and investigate its region
and memory behavior; if it cannot produce bounded full-detail regions, that remains #62 work,
not a reason to claim zoom parity. A subprocess avoids Rust FFI and isolates crashes, but does
**not** by itself prove bounded decoder RSS: audit loader/reference-plane peaks, native caches and
materialization for each format. Do not implement full-resolution JPEG conversion followed by
resize and call that bounded Fit. Slice 10 now implements the headless HEIC/RAW/TIFF/PSD/JP2
adapter above; per-OS loader/region/crash evidence and viewer wiring remain open.

The stock converter needs plaintext input/output paths. A private 0600 temp file alone is not
crash-safe privacy. The adapter must supply a streaming/anonymous non-persistent source and output
or a verified ephemeral encrypted scratch filesystem/container, so the disk backing is encrypted
and its key exists only in memory. The slice-9 scratch module validates the private-directory
contract but deliberately does not claim encryption or crash-safe non-persistence; the disk
backing and actual converter I/O remain slice-10 acceptance work. Validate this on each OS before
enabling that path. If sips/vips cannot satisfy that interface for a loader, packaging approval
does not waive privacy or memory bounds; track the adapter blocker in #62. No first-party
unsafe/FFI is introduced by this design.

## Memory budget and PhotoSwipe prefetch

Restore directional, **slide-counted** `preload: [1, 2]`: current, two in the travel direction,
one behind, wrap/deduplicate for short lists. Do not skip videos when computing slide distance;
prepare their poster/playback metadata without playing them. No evidence justifies the old
one-image-each-way policy. Current Fit/visible detail takes priority; speculative work is serial
and yields on navigation, retaining authenticated source files. Wait for retired allocations to
drop before replacement starts; never consume retry history for our own preemption.

Official `web/packages/gallery/package.json:21` pins PhotoSwipe 5.4.4;
`web/packages/gallery/components/viewer/photoswipe-core.ts:145-194` leaves preload unset.
PhotoSwipe's versioned [`src/js/photoswipe.js:245`](https://github.com/dimsemenov/PhotoSwipe/blob/v5.4.4/src/js/photoswipe.js#L245)
sets `[1, 2]` (verified against the versioned source); [`src/js/slide/loader.js:92-117`](https://github.com/dimsemenov/PhotoSwipe/blob/v5.4.4/src/js/slide/loader.js#L92-L117)
uses travel direction and looped indices. Its cache floor is five entries (`:9,80-83`), distinct
from the four requested slides: this design restores the preload window, not a claim of equal
cache retention or measured swipe latency. Measure these against Electron before closing #58.

All figures below assume **SDR RGBA8 (4 bytes/pixel)**. Let `W,H` be the physical viewport
width/height rounded up, and `F = 4 × W × H` bytes. Let
`D = max(32 MiB, (ceil(W/510)+1) × (ceil(H/510)+1) × 1 MiB)` reserve all visible
512-square detail tiles with a one-pixel halo on each edge (510-square payload). Wider
resampling halos increase this reservation before admission. At each requested output density, a fixed grid in oriented source coordinates maps
to 510-output-pixel steps; panning can intersect one extra tile per axis (54 tiles at 4K).
Region tiles are **resampled to physical output density** before upload. `level` selects a
reduced-IDCT/source sampling choice, not the displayed scale; `rect` remains the oriented-source region.
The renderer covers the viewport with 510×510 output-pixel payloads, including partially visible
edge tiles. Uploading native-density tiles at an arbitrary zoom would violate this D budget.
Reserve `Z = 8 MiB` for at most eight old/new-level transition tiles; all old/new detail combined
must fit D+Z, never two complete level caches. Retain the base preview during replacement. Each of four
Fit outputs reserves at most F (actual aspect-fit output may be smaller). This is a hard bound
for a given window, recomputed with admission on resize/DPI change, not a fixed native-image cap.
High-DPI windows require a larger finite viewport reservation; do not silently reduce final Fit
sharpness. Tiled rendering respects device texture limits. On resize, keep the old viewport budget lease until its remaining allocations retire;
the smaller new steady-state ceiling does not apply prematurely to retained old pixels.

| Pool | Hard live allocation bound | 1920 × 1080 | 3840 × 2160 |
|---|---|---|---|
| CPU Fit outputs in decode/upload flight; drop on upload acknowledgement | at most 4F reserved | 31.65 MiB | 126.57 MiB |
| Current-detail tiles + level transition | D+Z; 1 MiB per tile including halo | 40 MiB | 62 MiB |
| Single codec/scaler workspace | 32 MiB | 32 MiB | 32 MiB |
| Source row-checkpoint indexes (four sources, total) | 4 MiB | 4 MiB | 4 MiB |
| Encoded/decrypt windows | 8 MiB + 2×ABYTES | 8.01 MiB | 8.01 MiB |
| Metadata/colour/orientation workspace | 8 MiB | 8 MiB | 8 MiB |
| **CPU subtotal** | **4F + D + Z + 52 MiB + 2×ABYTES** | **123.65 MiB** | **240.57 MiB** |
| GPU Fit + detail textures, including pending retirement | 4F + D + Z | 71.65 MiB | 188.57 MiB |

Table ceilings are rounded upward to 0.01 MiB (the subtotal uses exact authentication overhead,
not the individually rounded 8.01 display). `Decryptor::pull` copies the encrypted message and
returns a Vec retaining authentication-overhead capacity, so reserve two 4 MiB+ABYTES buffers;
8 MiB alone is insufficient. Drop each CPU Fit/tile output once its GPU upload is acknowledged;
Visible retains GPU leases only. Re-decode from ciphertext on device loss. No extra handoff or upload copy is free: workspace owns it until transferred, or decoding waits
for a Fit/detail slot to be released. On resize, stop prefetch and retire old detail/neighbour outputs first, retaining only
the current old Fit preview. Old and replacement previews share a transition ceiling equal
to the maximum of the old and new viewport envelopes; gate the fourth new Fit/prefetch until actual GPU retirement of the old preview.
At most **one old plus three new Fits** coexist, within `4 × max(F_old, F_new)`.
Mounting the replacement alone does not release the old GPU charge. Keep the old budget lease until its pixels and GPU resources actually
retire, then lower the ceiling to the new viewport envelope. A resize superseding an in-flight
replacement first drains that job/upload under its already-issued viewport lease; no further
replacement allocation starts until it releases. Thus repeated resizes cannot accumulate
preview generations: peak is bounded by the largest **still-live** viewport lease (plus the
fixed workspace), not the sum of historical windows. Rebuild incrementally, never eight Fit
frames, and resume prefetch/detail only after the current replacement has mounted. Tile count includes halo allocation,
so payload size shrinks below 512 if a halo would overflow 1 MiB. Gallery's separate 48 MiB active
thumbnail budget, render targets/framebuffer, runtime overhead and video pools are not in this
viewer-still table; report them separately in paired RSS/GPU measurements.
16-bit/HDR output requires RGBA16 (8 bytes/pixel): double F and tile-byte reservations
(D = max(64 MiB, tile count × 2 MiB), Z = 16 MiB), and separately measure colour/codec scratch.
At 1080p/4K those output terms are 143.29/377.13 MiB CPU or GPU, plus CPU workspace.
HDR/16-bit presentation and precision-preserving conversion are an explicit #62 slice; an RGBA8
budget is not evidence of colour-preserving HDR parity. Unlike the old 144 MiB
policy, this does not pretend encoded/codec scratch is free. Disk quotas bound speculative cache;
current ciphertext plus the encrypted encoded-source spool may need substantial disk and a storage-recovery UI. Disk availability and
slower replay are honest operational limits, not settled parity exceptions.

## Slice 3 ownership boundary

The broker/lease/publisher capability is specified in
[viewer-broker.md](viewer-broker.md), including the pinned Rune API audit and the remaining
compositor/view integration order. It does not remove the legacy decoder caps or wire the UI.

## Explicit machine: reservation, decode and presentation

Keep the outer fetch/session, controls/fullscreen, overlay, retry clock and zoom geometry
machines. The executable first-PR artifacts now live in
[`image_protocol.rs`](../../features/ente-feature-viewer/src/image_protocol.rs),
[`transition.rs`](../../features/ente-feature-viewer/src/image_protocol/transition.rs) and
[`tests.rs`](../../features/ente-feature-viewer/src/image_protocol/tests.rs).

This is an **unwired protocol skeleton**, not the active viewer or a decoder implementation.
`ImageState`/`ImageEvent`/`ImageEffect` and broker/parent types compile. The reviewed reservation,
supersession/retirement and backend-fallback transitions have real tests. Broker accounting, move-only ownership and renderer-neutral publication are implemented in
[slice 3a](viewer-broker.md). Actual GPU allocation, desktop routing and automatic tiled
refinement remain named ignored acceptance tests; their
unimplemented event pairs are explicit no-ops/owned-payload cleanup. Do not connect this module
to the live viewer until those slices implement their target behavior below.

`Work` carries source/request/fallback/retained-view/plan data valid in each working phase.
Only Work.plan carries the planned extent; only Work.capacity owns the relevant broker epoch (Unseen or Observed(epoch)); RecoveryCause is a diagnosis, not another epoch owner.
FallbackState retains backend history without duplicate extent/epoch fields; there is no separate AtFloor variant.
`Ticket { generation, attempt }` binds a source's immutable session/file/content revision through
a caller-minted unique generation; each intent/attempt receives a fresh attempt. The opaque
lease tokens identify runner-owned resources rather than allocating storage in step. A
`TextureLease` carries the bundle's actual `Request` coverage alongside its opaque ID (no pixels). The runner must report actual output density, including provisional uploads. It represents a whole mounted preview/tile bundle, so its release is a single explicit
effect; it never contains a CPU pixel clone. `Request` contains intent only. Applicable remaining
backends are a bounded `BackendChoices` enum; the policy is a bounded per-format list: Native → Converter for other formats,
Native → Converter → Heif for HEIC/HEIF. SourceLease records the detected format; BackendChoices
can hold two remaining choices, consumed once each. The detector supplies SourceLease.format before first Demand. Heif is the tracked third-adapter slot, not
an implemented decoder. Electron's `web/packages/gallery/services/convert-core.ts:29-51` also falls back to heicToJPEG/WASM or
native after vips/sips. Audit a safe libheif/native/WASM adapter in #62; vips bundling alone does
not prove this third path redundant.
`Unsupported` retains an existing mounted preview after all applicable backends are exhausted,
with no futile Retry control. The broker now accounts reservations, including retiring work; actual allocation stays in the host effects, outside the pure transition.

`step` owns no shared budget mutation. `Reserve` goes to the single explicit worker/budget broker,
which accounts for **all images and retired workers across engine generations** and answers
`Granted` or `ResourceLimited` with the exact ticket. `MediaLease` reserves CPU/codec/staging and
GPU capacity before work; it moves to the worker and through upload. `Ticket` is just an
identity. The broker's existing lane state machine is extended for these reservations; no helper
may allocate, dispose a lease or edit shared capacity from inside image step.

On matching `Uploaded`, the runner has dropped CPU decoded storage and transfers its GPU
`TextureLease` into the `Visible` state (or the affected tile). That view is the sole texture owner until
replacement/eviction/close emits Release; the broker counts it until GPU retirement is acknowledged.
If that upload is provisional or its plan is reduced below requested output, compute the next bounded
source-region plan immediately, keep the newly mounted texture as retained, and enter Reserving
with Reserve. If capacity is unavailable or the floor is reached, enter Recoverable with that
retained view and a capacity cause. Do not enter Visible until the requested density/coverage is
complete, up to the source’s available detail. Complete means the full available source was decoded for the plan; a texture-cap-limited output must be Provisional, not Complete. A full-plan Complete Fit settles at its actual Fit source coverage (a 32×16 original in a 64×32 Fit box is final), preventing self-refund epochs from re-decoding it forever. The executable Complete path now mounts the new TextureLease, releases the old view
then emits Rebuild. It also verifies that plan extent equals requested output extent; a Region additionally requires the mounted view to cover the requested rect and level, as in the Visible coverage rule below. Cross-kind coverage cannot certify completion. Provisional
(or smaller-plan Complete) currently retains the new texture in Recoverable(RefinementPending),
releases the replaced texture and emits Rebuild. If the retained bundle strictly covers a reduced incoming bundle, release only the incoming texture and keep the sharper preview mounted; equal-density or improved results may replace it. Different source regions are different coverage, not a density downgrade. A newer CapacityAvailable epoch now re-plans
the full request on the selected backend, retaining the preview until replacement completes.
Actual allocation/renderer integration remains an ignored runner acceptance test. It never releases the new live upload as a stale payload. In the target runner an idle user still receives refinement; no repeated pointer/Demand event
is required. Each successful refinement covers new requested samples, or waits for a genuinely
new capacity epoch. It cannot cycle between the same provisional upload and the same refused plan.
`DeviceLost { generation, texture }` from Visible verifies both identities, releases the view,
emits Rebuild and Reserve for the current request, and re-decodes from encrypted source.
Stale device-loss events do nothing. Every state owning a retained view clears a matching dead
lease and emits Release + Rebuild. Recoverable also re-plans immediately; active/retiring states
keep their ticket and continue existing work, while Unsupported/Exhausted keep their diagnosis. Every transition leaving a state with mounted textures must either move that view into the next
state or emit Release plus Rebuild; terminal/Unsupported/Retired targets have no hidden view owner.
The broker still charges the texture until actual GPU retirement. A retained view in
Reserving/Decoding/Uploading/Superseding contains only previously mounted GPU leases. Stale
Uploaded payloads are released and never painted. No invisible runner-owned texture remains.

Demand preserves FallbackState for the same source/capability plan, including refusals and already
tried backends. Identical active requests are no-ops. Visible coverage also makes a smaller Fit a no-op;
Region coverage conservatively requires the same oriented-source rectangle/reduced-IDCT choice
and sufficient output extent. `rect` is [x,y,width,height] in oriented source pixels, independent
of IDCT level; `extent` is output pixels.
Changed intent replans from the **new extent**, preserving backend/remaining choices, never the
old reduced dimensions or one-pixel floor. Thus layout cannot restart a same-intent refusal loop,
while an actual changed request gets its correct density. Explicit Retry restores the full requested extent on the selected backend, preserving tried-backend history; it does not restart HEIF at Native.
It never retries Unsupported or Undecodable. New content revision creates a new image machine.
Valid unsupported formats show an honest unsupported-yet presentation with no futile Retry and
link to #62; they are not malformed media. A genuine decode diagnosis is allowed only after
applicable format fallbacks, never from renderer/upload errors.

Superseding holds the latest requested intent while retiring the one issued ticket; it emits no
new Reserve/Decode until matching Released. Repeated Demand replaces next without allocating.
Yield cancels speculative work, releases mounted detail/preview as appropriate and returns to
Dormant **keeping the source and fallback history** after release; Yielding carries the ticket during that wait.
Retire releases the **controller's** source ownership immediately. Each Decode effect causes
the runner to acquire a separate refcounted reader lease before starting work; releasing the
controller ref cannot unlink/delete source/spool/key under that worker. The worker ref and its
byte reservation survive until exit/Released. The opaque SourceLease here names controller
ownership; actual refcounts belong to the future runner, not this pure protocol. Cancellation
never consumes retry history. Released means actual reservation/worker/GPU release, not merely
logical cancellation. An unstarted Reserve retires with a correlated Released too.

The complete transition matrices below and this dispatch define every state × event pair. Each
helper that matches ImageState must also name every image-state variant with **no wildcard**;
helpers over other enums must exhaust their own enum variants; the dispatcher alone
is not a sufficient total-transition proof. All async helpers verify ticket and expected stage
before any mutation; stale payloads release only their incoming lease and otherwise do nothing.
A ResourceLimited/Failed answer ends its operation's lease first (or the broker holds admission
until its actual release); it cannot overlap fallback allocations with the retired operation.

**Ordered broker delivery is mandatory.** All refusals, grants, decode and upload completions
must go through `deliver(state, answer, current_capacity_epoch)` in the parent; raw image `step` is crate-private, with a compile-fail API test. Standalone capacity notifications use `notify_capacity(state, epoch)`. Newly admitted intent records the publication snapshot. Only a ticket/stage-matching capacity failure records its separate `diagnosed_at` epoch; content failures, Granted/Decoded progress and stale replies preserve the prior epoch for upload/recovery replay, avoiding a redundant retry at Unseen; older refusals cannot roll back a recorded epoch. This is enforced at the public API boundary in the parent
adapter. The single broker publisher snapshots its current epoch when publishing, serializes
answer then capacity snapshot as one indivisible batch, and never coalesces away that snapshot.
A capacity notification may have arrived while an image was Reserving/Decoding and been ignored;
a later refusal or Uploaded batch replays the current epoch after the image enters its waiting
state. Thus an early e+1 cannot strand a later refusal at e. Work.capacity retains the last
relevant epoch until the request is complete; equal/older epochs do nothing. The executable
adapter and named ordered-delivery probe pin refusal ordering and upload-snapshot replay.
Actual broker allocation and parent transport integration remain acceptance work.

The total source match spells every state and event variant explicitly, including deliberate
unhandled skeleton pairs. Its deny lints reject wildcard enum arms. The matrices describe the
**target** behavior; the ignored tests mark the remaining implementation, including real renderer refinement and broker release acknowledgements.


| Event | Dormant | Reserving | Decoding | Uploading | Visible |
|---|---|---|---|---|---|
| Demand | plan -> Reserving + Reserve | same no-op; changed -> Superseding + Retire | same no-op; changed -> Superseding + Retire | same no-op; changed -> Superseding + Retire | same sufficient density no-op; else preserve view -> Reserving + Reserve |
| Retry | ignored | ignored | ignored | ignored | ignored |
| Granted | release incoming | live -> Decoding + Decode | release incoming | release incoming | release incoming |
| Decoded | release incoming | release incoming | live -> Uploading + Upload | release incoming | release incoming |
| Uploaded | release incoming | release incoming | release incoming | live: if retained coverage is sharper, Release incoming and keep it mounted in Recoverable(RefinementPending); otherwise transfer texture, Release replaced texture + Rebuild. Complete requested plan/density/coverage -> Visible; incomplete/provisional -> Recoverable(RefinementPending), waiting for newer capacity | release incoming |
| ResourceLimited | ignored | live -> reduce plan/alternate backend + Reserve, or Recoverable | live -> preserve view, reduce plan/alternate backend -> Reserving + Reserve, or Recoverable | live -> release failed upload, smaller texture/decode plan -> Reserving + Reserve, or Recoverable | ignored |
| Failed | ignored | live diagnosis -> try remaining backend + Reserve, exhausted -> Undecodable + release view; infrastructure -> Recoverable; unsupported -> try remaining backend + Reserve, retaining view; exhausted -> Unsupported with view | live diagnosis -> Native then Converter + Reserve with retained view; only exhausted -> Release retained view + Rebuild, Undecodable; unsupported -> try remaining backend + Reserve, retaining view; exhausted -> Unsupported with view; infrastructure -> Recoverable with view | live unsupported -> try remaining backend + Reserve with view, exhausted -> Unsupported with view; other failure -> Recoverable with view (content diagnosis invalid at upload) | ignored |
| Released | ignored | ignored | ignored | ignored | ignored |
| CapacityAvailable | unchanged | unchanged | unchanged | unchanged | unchanged |
| Yield | unchanged (source kept) | retire -> Yielding | retire -> Yielding | retire -> Yielding | release view -> Dormant (source kept) |
| Retire | release source -> Retired | Retire ticket + Release retained view + Rebuild; source reader retains lease -> Retired | Retire ticket + Release retained view + Rebuild; source reader retains lease -> Retired | Retire ticket + Release retained view + Rebuild; source reader retains lease -> Retired | Release view/source + Rebuild -> Retired |

| Event | Superseding | Yielding | Recoverable | Unsupported | Undecodable | Retired |
|---|---|---|---|---|---|---|
| Demand | replace next, preserve fallback | -> Superseding with retiring ticket and next | changed intent replans preserving fallback; identical no-op | unchanged | unchanged | ignored |
| Retry | ignored | ignored | restore full extent on selected backend -> Reserving + Reserve | ignored, no Retry control | ignored | ignored |
| Granted | release incoming | release incoming | release incoming | release incoming | release incoming | release incoming |
| Decoded | release incoming | release incoming | release incoming | release incoming | release incoming | release incoming |
| Uploaded | release incoming | release incoming | release incoming | release incoming | release incoming | release incoming |
| ResourceLimited | ignored | ignored | ignored | ignored | ignored | ignored |
| Failed | ignored | ignored | ignored | ignored | ignored | ignored |
| Released | live retiring -> plan next, Reserving + Reserve | live retiring -> release view, Dormant with source | ignored | ignored | ignored | ignored |
| CapacityAvailable | unchanged | unchanged | new actionable epoch for Capacity or RefinementPending -> replan full request extent, Reserving + Reserve; same epoch/other cause unchanged; epoch is carried in Work.capacity | unchanged | unchanged | unchanged |
| Yield | -> Yielding, keep source | unchanged | release view -> Dormant | release retained view + Rebuild, retain unsupported diagnosis | unchanged, retain diagnosis | ignored |
| Retire | Release view + Rebuild + Release source -> Retired; runner keeps any reader lease until exit | Release view + Rebuild + Release source -> Retired | Release view/source -> Retired | Release retained view + Rebuild + Release source -> Retired | release source -> Retired | unchanged |

`Exhausted { work }` is a separate identity-exhaustion state: at `next_attempt == u64::MAX`,
Reserve emits ShowRecovery(AttemptExhausted), preserves source/preview and never panics or reuses
a ticket. Demand/Retry/completions cannot restart it; Yield releases its preview, Retire releases
controller ownership. The runner must mint a new unique source generation to resume.
`DeviceLost` invalidates matching retained leases in every owning phase; recovery re-plans while active work keeps its ticket. All enum pairs remain named.

The independent source-scoped checkpoint machine lives in `image_protocol/index.rs`:
`IndexState::{Empty,Building,Recoverable,Ready,Retired}`, `IndexEvent::{FitPresented,Indexed,Failed,Retry,TileDemand,Retire}`
and `IndexEffect::{BuildIndex,ShowRecovery,DecodeFromCheckpoint,Cancel,Release}`. Empty + FitPresented starts
background index construction; matching Indexed transfers its lease to Ready. Matching Failed enters Recoverable with ShowRecovery; Retry requires a strictly newer attempt in the same generation and restarts Building. Late Indexed after failure releases its lease and preserves recovery. Wrong-stage/stale
Indexed releases only its incoming lease. Ready + same-generation Region TileDemand emits
DecodeFromCheckpoint with the image operation's ticket; completion returns ImageEvent::Decoded
for that exact ticket. Parent routing holds demands while building, coalesces row bands, reserves
workspace before dispatch, and leases the index while a worker uses it. Retire cancels Building
or releases Ready's controller index ref; worker refs survive until exit. Other named pairs are
no-ops. The source machine and index machine have independent tickets; source generation must
match, while an index build is not a replacement image decode attempt. Parent/broker integration
is an ignored acceptance stub, not implemented scheduling.

Fallback decreases provisional dimensions to a one-pixel floor, or chooses each remaining backend
once. At the floor it waits for a new capacity epoch or explicit action; a newer epoch replans from the full current request extent, preserving backend history; it never polls absent
capacity. Full-detail source regions must eventually refine to the requested density: smaller
previews are provisional. Backend exhaustion for valid supported media remains #57/#62 work,
not a license to label it corrupt or to re-fetch indefinitely.

Transient I/O/worker failures retain the existing bounded five-attempt backoff (50 ms × 2^n,
max 2 s), then manual Retry. Network retries and capacity planning are separate explicit causes.
Every operation selects exactly one completion/expiry answer; expiry is recoverable infrastructure
failure. Every close/supersede/timeout keeps bytes charged until actual drop. The runner must test
grant-vs-retire, close/reopen, late upload, Yield/Demand and a hung worker across engine restart.

### Executable acceptance coverage

Offline tests cover refusal reservations, retirement in each live phase, converter fallback for
both Unsupported and Undecodable, identity exhaustion, changed intent after refinement/floor,
shrink coverage, lease-tagged device loss, Unsupported Yield, Region semantics and checkpoint
routing. Stale replies assert unchanged plan **and** retained preview after each event.
Mutation verification removes the relevant production transition and requires its test to fail.
No network, actual decoder, allocator or renderer is involved.

Named ignored stubs cover huge panorama/detail, DC/Adam7, provisional upload refinement, CPU drop
on GPU acknowledgement, mixed-media parent routing, checkpoint scheduling and real broker
retirement. They are lint-compatible explicit panics with slice reasons, not runtime success claims.

Keep keyboard parity already specified by official `FileViewer.tsx:1968-2047` and
`photoswipe-core.ts:1688-1810`: Esc, arrows/Alt+arrows, WASD 80 pt, Z, H, I, F, ?;
F forwards `SetFullscreen` to the window and follows `Cx::is_full_screen` back;
video/mutation keys remain tracked work. Add a separate single-tap controls transition (H locks
hidden and image click zooms). Preserve independent Info/Shortcuts gates, five fullscreen/control
states and attempt-tagged retry/control timers. Zero-area resize retains geometry without decode.
Each new render state gets `--scene viewer-*`, both themes, with inspected PNGs.

## Landing order (all branches from main; no stacking)

Each slice targets <=1,000 production lines excluding docs/tests/fixtures; split again if needed.
Rows are in MVP landing order (stable slice IDs). Normal photos and HEIC come before the spool/JPEG-hardening work. Land prerequisites before branching dependent work. Keep upstream zune work parallel/off the critical path.

| Order | Slice / acceptance evidence | Tracking |
|---|---|---|
| 1 | Protocol artifacts, intent replanning/coverage, lease-tagged device loss, exhaustion and fallback tests; wire only after target no-op pairs are implemented | #57 |
| 3 | MVP runner/broker/upload on the existing zune path, completing the live upload journey; Rune tiled upload/refusal contract; runner/view/broker leases, GPU-only retention and resize fourth-prefetch gate; named scenes and real fixture journeys | #57 |
| 9 | Package owner-approved vips 8.18.7 per Linux/Windows architecture, sips macOS; licenses/hashes/updates/size and non-persistent plaintext I/O validation | #62 |
| 10 | One converter family per PR: HEIC, RAW, TIFF, PSD, JP2 with bounded thumbnail/region/privacy tests; AVIF headless adapter independently | #62 |
| 12 | Directional [1,2] mixed-media prefetch; paired swipe/memory evidence | #58 |
| 2 | Ciphertext fetch/decrypt and authenticated seekable encoded spool, per-page AEAD/session-key lifecycle, disk-full/crash/startup-sweep tests; no encoded size cap | #57, #31, #17, #49, #80 |
| 4 | PNG row/pass Fit accumulation, region replay and wide-row bound; measured peaks/original crops | #57 |
| 5 | Dependency/API audit: retain zune 0.5.15 normal path; safe optimized separable integer AAN/LLM IDCT plus 4×4/2×2/1×1 variants, reference-crop tests; no cfg(fuzzing) workaround or rc4 upgrade | #57 |
| 6 | Harden lockstep baseline/progressive DC Fit parser and row decoder in ente-media (split parser/row engine if >1,000 lines); compare 600 MP timings/precision to spike | #57 |
| 7 | Reduced IDCT, row-checkpoint construction/restore, shared-band tile scheduler; 600 MP first detail/pan/crypto-inclusive peaks and index-size evidence | #57 |
| 8 | DRI correctness then restart-marker parallelism; arithmetic JPEG, CMYK/ICC and EXIF orientation in separately reviewable slices; same-format coverage fixtures | #57, #62 |
| 11 | WebP dimension fix and bounded lossy/lossless/alpha adapters, then animation/disposal; separate RGBA16/HDR preservation and byte accounting | #57, #62 |
| 13 | Video/demux/seek, HLS, conversion and live-photo composition, separate slices with three-platform fixtures | #62 |
| Parallel | File zune asks: bounded lockstep progressive, DC extraction, scaled scanlines, supported public SIMD IDCT; PNG chunked unfiltering. Integrate only after measured benefit | #57 |

Slice 9's packaging, locator and scratch validation are implemented: the pin lives in
`packaging/vips/manifest.json`, fetching/verification in `scripts/fetch-vips.py` plus the
`packaging` CI job, resolution in `crates/ente-media/src/converter.rs`, and the private scratch
contract in `crates/ente-media/src/scratch.rs` (see
[Converter baseline and packaging](#converter-baseline-and-packaging)). Slice 10 adds the headless
vips/sips JPEG adapter in `crates/ente-media/src/convert.rs`; viewer wiring, thumbnail/region
generation and per-OS loader/RSS evidence remain #62 acceptance work.

Auth submit intent (#59), art (#60), slow-success reconciliation (#61), code correction (#65),
sub-fit presets (#66), scrubber layout (#67) and password correction (#71) are independent branches
from main. The ledger links each issue. This roadmap does not claim those implementation slices
or full end-to-end decoder parity are already complete.

### Checkpoint build recovery

`IndexEvent::Failed { ticket, cause }` from the matching Building attempt enters
`IndexState::Recoverable { ticket, cause }` and emits `ShowRecovery(cause)` exactly once.
The parent retains pending tile demands and exposes recovery rather than spinning or claiming
full-resolution detail is available. An explicit `Retry { ticket }` must use the same source
generation and a strictly newer attempt; it returns to Building and emits BuildIndex. A stale
failure cannot stop that retry, and a stale successful index is released. On success, the parent
replays its pending demands against Ready. Retire from recovery drops that intent without I/O.
No automatic retry timer is armed; repeated FitPresented/old Retry events are silent.

Admission snapshots are recorded after Demand, Retry, matching DeviceLost recovery or matching
Released of a superseded worker emits Reserve for new intent. Only a ticket/stage-matching
`Failed { failure: Recoverable(Capacity), diagnosed_at, .. }` records `diagnosed_at` before
recovery. The broker samples that epoch when it evaluates the failure, before releasing the
operation lease; it samples the publication epoch later, including any intervening releases.
Replay compares publication against the recorded diagnosis, so later capacity remains usable.
Non-capacity failures, Granted/Decoded progress and stale replies preserve refusal history.
A
Complete upload with short actual coverage (for example, a texture cap) currently waits in
RefinementPending and attempts the full request once per genuinely newer epoch. The future
renderer must diagnose persistent caps or produce bounded tiles to avoid unproductive repeated
full decodes; a cap is never terminal. Same-epoch replay stays silent.

A Complete flag certifies only the incoming upload. If a smaller incoming bundle is released
in favour of a sharper retained view, it cannot certify that retained view's refinement: keep
Recoverable(RefinementPending) until an accepted Complete upload covers the requested plan.
The conservative rule also keeps an already-sharp retained view pending after a dropped
smaller completion; a future coverage-reuse optimization may track its provenance explicitly.
