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

Keep original **ciphertext** on private disk and stream-decrypt for every decode/replay. The
existing 128 MiB encoded-input ceiling becomes a RAM-window bound, not a file-size rejection.
`vendor/ente/core/src/crypto/stream.rs:16-20,72-97` uses 4 MiB secretstream messages, authenticates
each and requires the final tag. Never publish incomplete content as a verified final image.
Repeated replay begins from the stream header; do not seek plaintext offsets in secretstream.

Encrypt any derived spill, source-region tiles or replay index with an ephemeral in-memory,
zeroizing session key; authenticate file identity, tile/level and generation with unique nonces.
Use private directories/0600 files, erase the key on logout/close, and sweep stale ciphertext at
startup before admission. A crash must leave no plaintext media scratch. This matches the privacy
intent of Electron's in-memory originals and tightly scoped conversion temp files
(`desktop/src/main/services/image.ts:24-30`, deletion in `finally`). Disk quotas bound speculation;
disk-full/I/O faults retain a visible preview and enter recoverable storage failure, not corrupt
media. Replays reuse ciphertext, never re-download merely because a decode/placement was refused.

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
| JPEG, baseline/sequential | Locked `image-0.25.10/src/codecs/jpeg/decoder.rs:30-40,148-164` buffers input/native output; `zune-jpeg-0.5.15/src/decoder.rs:265-271,827-844` requires full output. Core's scale option has no consumer in that locked JPEG version. | Pin newer upstream zune directly: rc4 `scanline_output` and `read_scanlines` supply bounded rows now; use an area downscaler without a full intermediate. Zoom replays source rows, crops to requested regions and returns tiles. Scaled scanlines are an upstream speed improvement, not a baseline blocker. |
| JPEG, progressive | Locked `zune-jpeg-0.5.15/src/mcu_prog.rs:99-105` allocates full coefficients; rc4 scanlines also wait for stable coefficients. | Implement DC-only <=1/8 Fit, skipping AC scans, then area downscale. Zoom replays all scans retaining full coefficients only for the requested source blocks. Prototype refinement/entropy-skip context and time/memory before claiming bounded progressive support; encrypted paged coefficients are a fallback only if measured replay latency is unacceptable. |
| PNG, static/16-bit/Adam7 | `png-0.18.1/src/decoder/mod.rs:516-547` has row/pass APIs, but width-sized scratch; `:155-177` excludes caller storage. `unfiltering_buffer.rs:53-90` also reserves unfilter/drain buffers. | Decode rows, area-downscale incrementally. Adam7 Fit accumulates pass contributions one output tile at a time, replaying as needed, so no source canvas/spool is needed. Wide-precision accumulation lives in the charged codec workspace, not an uncounted viewport-sized float canvas. Zoom replays rows/passes and keeps only the requested original samples. Extremely wide rows beyond workspace need an upstream chunked-unfilter API; current row APIs alone are not dimension-independent. |
| WebP, lossy/lossless/alpha | `image-webp-0.2.4/src/decoder.rs:659-687` requires complete output and may allocate another alpha frame. `:752-870` adds animation frames/canvas. No public scale/region API. `:421-422` masks after adding one, mapping simple VP8L 16,384 to zero. | Upstream fix the dimension bug, then add bounded sink/tile decoding: page lossless history/transform planes and animation disposal canvases to disk; stream lossy rows into the scaler. Keep current audited full decode only when no resized Fit output is required and **all** simultaneous storage fits. For a source larger than Fit, bounded sink/tile decoding is required even if a whole frame could fit the RAM ceiling. Falling back to a whole WebP buffer and resizing is forbidden. |
| GIF / APNG / animated WebP / animated AVIF where Electron plays it | Animation not implemented by this lane (GIF first-frame decoding may be enabled by desktop feature union); WebP explicitly rejected at `full_decode.rs:272-273`. | Incremental frame decode, bounded current/next frames and disposal tiles on disk; frame timers only while playing. Zoom uses the same source-resolution tile contract; never silently freeze animation to claim support. |
| HEIC/HEIF, RAW, TIFF, JPEG 2000, PSD | No explicit lane decoder. Official desktop uses sips/vips, not a Rust-only restriction. | Baseline: same subprocess converter as Electron (owner approved 2026-12-05), with viewport thumbnail/region output. See converter contract below. Native Rust adapters are later improvements. |
| AVIF, BMP, SVG and other stills | AVIF not enabled by media; Rune's `avif` feature has avif-parse/rav1d/yuv. Native `rune-image/Cargo.toml:36-37` unifies GIF/BMP/ICO; its default `svg` feature uses resvg. | Evaluate extracting/reusing the safe headless codec boundary for AVIF, without depending on Rune from ente-media. BMP/ICO need explicit media features/tests; SVG needs safe rasterization and verified official fixtures. Audit scaled/region output and codec reference planes before claiming a bound. |
| Video/HLS/live/motion photos | No player in the current viewer. | Bounded demux/decrypt/decoder queues, viewport-sized output surfaces, audio/seek clocks and disk spool for required conversion; live photos combine the still tile machine with a separately owned playback machine. Codec reference-frame peaks must be counted; no whole movie in RAM (#62). |

### Current upstream JPEG choice and concrete peak

Source freshness checked 2026-12-05: published `zune-jpeg 0.5.16-rc3` adds
`RawDecodeSession::decode_next_imcu_row` (`src/decoder.rs:609,734`). Upstream rc4 at
[`8e90e5c5f` (2026-12-02)](https://github.com/etemesi254/zune-image/tree/8e90e5c5f)
adds converted `scanline_output` (`crates/zune-jpeg/src/decoder.rs:2547`),
`read_scanlines` (`:845`) and `skip_scanlines` (`:944`). The same file's `:751-757` explicitly
excludes scaled/cropped output and provisional progressive rows; packed full-output scaling uses
`jpeg_get_scale` (`:2271,2363,3748,4149`). Thus **baseline Fit is bounded using rc4 scanlines plus
our area downscaler now**, without waiting for upstream work. Directly pin this source in a
headless dependency slice, verify fixtures and retire the image JPEG wrapper; do not add a Rune
patch or keep the obsolete claim that all row output needs inventing upstream.

Choose a safe Rust scanline adapter. libjpeg-turbo also has scanline/scaled/partial output
([3.1.3 usage](https://github.com/libjpeg-turbo/libjpeg-turbo/blob/3.1.3/doc/libjpeg.txt)),
but its standard backend has no backing store
([`jmemnobs.c:61-86`](https://github.com/libjpeg-turbo/libjpeg-turbo/blob/3.1.3/src/jmemnobs.c#L61-L86)).
It adds native packaging and safe-wrapper work; direct FFI conflicts with first-party
`#![forbid(unsafe_code)]`. Dependency-internal unsafe is not transitively forbidden, but requires
its own audit. rc4 scanlines avoid that new FFI. Upstream requests are **scaled scanlines for
speed** and **bounded progressive decoding**, not baseline streaming. They run off the critical path.

For progressive JPEG, a DC term represents the exact DCT 8×8 block mean (before output rounding
and colour/upsampling). A <=1/8 preview needs DC coefficients only: at 30,000 × 20,000 (600 MP),
4:4:4 i16 DC storage is about 56.25 MB / 53.65 MiB, or 28.125 MB / 26.83 MiB for 4:2:0.
This fits the proposed 64 MiB codec workspace with bounded row/scaler state; quantify all extra
context in the prototype. Skip AC scans for that preview. Above 1/8 Fit, progressively refine the
visible source regions; DC-only output is provisional, never the final sharp Fit on a larger display.

For full-detail zoom, replay every scan and retain full coefficients for visible blocks only:
a 512² 4:4:4 tile needs about 1.5 MiB of i16 coefficients, processed serially. Entropy/refinement
skip context outside the region still needs an audit; do not assume cropping the output removes
its cost. Replay from the encrypted source, area-downscale when needed, and bound all context.
**Prototype both region replay and encrypted coefficient paging on a 600 MP file**, recording
Fit time, first-detail time, pan latency, replay count, CPU peak, scratch bytes and disk-full
behavior. Prefer replay/DC Fit. Page full coefficients only if that evidence shows replay too
slow; the roughly 3.6 GB / 3,433.23 MiB 4:4:4 coefficient file is an encrypted fallback, not the
default design. Neither progressive path is already supplied by rc4.

Native RGBA for 600 MP is 2,400,000,000 bytes / 2,288.82 MiB. A complete 1/8 RGBA image is
still 37,500,000 bytes / 35.76 MiB; baseline must stream rows even at that scale. At 1920×1080,
Fit for the 3:2 source is 1620×1080 (6.67 MiB), filled directly by row/pass accumulation. A
30,000-wide 16-bit RGBA PNG row is 240,000 bytes; decoder unfilter/drain plus output/scaler buffers
need roughly **1.7 MB**, not the earlier three-row estimate (`png-0.18.1/src/decoder/unfiltering_buffer.rs:53-90`).
Adam7 Fit uses pass accumulation; zoom replays passes, without a full source canvas in RAM.

Both formats target the envelope below: <=151.65 MiB CPU and <=71.65 MiB GPU at 1920×1080,
independent of the 600 MP source size. These are proposed allocation ceilings, not measured RSS.
Progressive parsing beyond the audited workspace, enormous PNG rows and codec scratch remain
explicit backend work, not hidden allocations or permission to reject valid supported media.

### Converter baseline and packaging

Owner sign-off (2026-12-05): **bundle vips on Linux/Windows; use built-in sips on macOS** for
HEIC/RAW/TIFF/PSD/JP2. Official `desktop/src/main/services/image.ts:33-61` chooses those programs;
`desktop/scripts/vips.js:6-28` packages vips `8.18.7-1` (libvips 8.18.7). Approximate helper
payloads there are 19.51 MB Linux x64, 18.72 MB Linux arm64, 31.22 MB Windows x64 and 21.21 MB
Windows arm64, before our installer/package overhead. macOS has no bundled vips baseline. Verify
supported architectures, licenses, hashes, updates and installed size in the packaging slice.

Use `vips thumbnail` for Fit (official thumbnail invocation `image.ts:138-148`), and demand-driven
region extraction for detail. For sips, use bounded thumbnail output and investigate its region
and memory behavior; if it cannot produce bounded full-detail regions, that remains #62 work,
not a reason to claim zoom parity. A subprocess avoids Rust FFI and isolates crashes, but does
**not** by itself prove bounded decoder RSS: audit loader/reference-plane peaks, native caches and
materialization for each format. Do not implement full-resolution JPEG conversion followed by
resize and call that bounded Fit.

The stock converter needs plaintext input/output paths. A private 0600 temp file alone is not
crash-safe privacy. The adapter must supply a streaming/anonymous non-persistent source and output
or a verified ephemeral encrypted scratch filesystem/container, so the disk backing is encrypted
and its key exists only in memory. Validate this on each OS before enabling that path. If sips/vips
cannot satisfy that interface for a loader, packaging approval does not waive privacy or memory
bounds; track the adapter blocker in #62. No first-party unsafe/FFI is introduced by this design.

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

Let `F = 4 × ceil(physical viewport width) × ceil(physical viewport height)` bytes. Let
`D = max(32 MiB, (ceil(width/510)+1) × (ceil(height/510)+1) × 1 MiB)` reserve all visible
512-square detail tiles with a one-pixel halo on each edge (510-square payload). Wider
resampling halos increase this reservation before admission. Tiles use a fixed source-level
grid: panning can intersect one extra tile per axis (54 tiles at 4K). Reserve another
`Z = 8 MiB` for at most eight old/new-level transition tiles; all old/new detail combined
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
| Single codec/scaler/page workspace | 64 MiB | 64 MiB | 64 MiB |
| Encoded/decrypt windows | 8 MiB + 2×ABYTES | 8.01 MiB | 8.01 MiB |
| Metadata/colour/orientation workspace | 8 MiB | 8 MiB | 8 MiB |
| **CPU subtotal** | **4F + D + Z + 80 MiB + 2×ABYTES** | **151.65 MiB** | **268.57 MiB** |
| GPU Fit + detail textures, including pending retirement | 4F + D + Z | 71.65 MiB | 188.57 MiB |

Table ceilings are rounded upward to 0.01 MiB (the subtotal uses exact authentication overhead,
not the individually rounded 8.01 display). `Decryptor::pull` copies the encrypted message and
returns a Vec retaining authentication-overhead capacity, so reserve two 4 MiB+ABYTES buffers;
8 MiB alone is insufficient. Drop each CPU Fit/tile output once its GPU upload is acknowledged;
Visible retains GPU leases only. Re-decode from ciphertext on device loss. No extra handoff or upload copy is free: workspace owns it until transferred, or decoding waits
for a Fit/detail slot to be released. On resize, stop prefetch and retire old detail/neighbour outputs first, retaining only
the current old Fit preview. Old and replacement previews share a transition ceiling equal
to the maximum of the old and new viewport envelopes; one old F plus one new F fits within
`4 × max(F_old, F_new)`. Keep the old budget lease until its pixels and GPU resources actually
retire, then lower the ceiling to the new viewport envelope. A resize superseding an in-flight
replacement first drains that job/upload under its already-issued viewport lease; no further
replacement allocation starts until it releases. Thus repeated resizes cannot accumulate
preview generations: peak is bounded by the largest **still-live** viewport lease (plus the
fixed workspace), not the sum of historical windows. Rebuild incrementally, never eight Fit
frames, and resume prefetch/detail only after the current replacement has mounted. Tile count includes halo allocation,
so payload size shrinks below 512 if a halo would overflow 1 MiB. Gallery's separate 48 MiB active
thumbnail budget, render targets/framebuffer, runtime overhead and video pools are not in this
viewer-still table; report them separately in paired RSS/GPU measurements. Unlike the old 144 MiB
policy, this does not pretend encoded/codec scratch is free. Disk quotas bound speculative cache;
current ciphertext and exceptional encrypted fallback scratch may need several GiB and a storage-recovery UI. Disk availability and
slower replay are honest operational limits, not settled parity exceptions.

## Explicit machine: reservation, decode and presentation

Keep the outer fetch/session, controls/fullscreen, overlay, retry clock and zoom geometry
machines. The image pipeline below is a target specification, not shipped code. `Ticket` includes
session, file/content revision, attempt, target revision and stage. `Request` carries user/layout
intent only; the planner's resource history never arrives through Demand.

```rust
enum Request {
    Fit { physical: Extent },
    Region { level: Level, source_rect: Rect, physical: Extent },
}
enum FallbackState {
    Primary,
    Refining { backend: Backend, provisional: Extent, remaining: BackendChoices },
    AtFloor { backend: Backend, blocked_epoch: CapacityEpoch },
}
enum RetainedView { Empty, Visible(VisibleView) }
enum VisibleView {
    Preview { texture: TextureLease, geometry: SourceGeometry },
    Tiled { preview: TextureLease, tiles: TextureTileLeases, geometry: SourceGeometry },
}
enum ImageState {
    Dormant { source: SourceLease, fallback: FallbackState },
    Reserving { ticket: Ticket, source: SourceLease, request: Request,
                fallback: FallbackState, retained: RetainedView, plan: BoundedPlan },
    Decoding { ticket: Ticket, source: SourceLease, request: Request,
               fallback: FallbackState, retained: RetainedView, reservation: ReservationId },
    Uploading { ticket: Ticket, source: SourceLease, request: Request,
                fallback: FallbackState, retained: RetainedView, reservation: ReservationId },
    Visible { source: SourceLease, request: Request, fallback: FallbackState, view: VisibleView },
    Superseding { retiring: Ticket, next: Request, retained: RetainedView,
                  source: SourceLease, fallback: FallbackState },
    Yielding { retiring: Ticket, retained: RetainedView, source: SourceLease, fallback: FallbackState },
    Recoverable { source: SourceLease, retained: RetainedView, request: Request,
                  fallback: FallbackState, cause: RecoveryCause },
    Unsupported { source: SourceLease, format: MediaFormat },
    Undecodable { source: SourceLease, reason: DecodeDiagnosis },
    Retired,
}
enum ImageEvent {
    Demand(Request),
    Retry,
    Granted { ticket: Ticket, lease: MediaLease },
    Decoded { ticket: Ticket, decoded: DecodedLease },
    Uploaded { ticket: Ticket, texture: TextureLease },
    ResourceLimited { ticket: Ticket, constraint: ResourceConstraint },
    Failed { ticket: Ticket, failure: ImageFailure },
    Released { ticket: Ticket },
    CapacityAvailable(CapacityEpoch),
    Yield,
    Retire,
}
enum ImageFailure {
    Undecodable(DecodeDiagnosis),
    Unsupported(MediaFormat),
    Recoverable(RecoveryCause),
}
enum ImageEffect {
    Reserve { ticket: Ticket, plan: BoundedPlan },
    Decode { ticket: Ticket, source: SourceRef, plan: BoundedPlan, lease: MediaLease },
    Upload { ticket: Ticket, decoded: DecodedLease },
    Retire(Ticket),
    Release(Lease),
    Rebuild,
    ShowRecovery(RecoveryCause),
}
```

`step` owns no shared budget mutation. `Reserve` goes to the single explicit worker/budget broker,
which accounts for **all images and retired workers across engine generations** and answers
`Granted` or `ResourceLimited` with the exact ticket. `MediaLease` reserves CPU/codec/staging and
GPU capacity before work; it moves to the worker and through upload. `ReservationId` is just an
identity. The broker's existing lane state machine is extended for these reservations; no helper
may allocate, dispose a lease or edit shared capacity from inside image step.

On matching `Uploaded`, the runner has dropped CPU decoded storage and transfers its GPU
`TextureLease` into `VisibleView` (or the affected tile). That view is the sole texture owner until
replacement/eviction/close emits Release; the broker counts it until GPU retirement is acknowledged.
If that upload is provisional or leaves requested regions uncovered, compute the next bounded
source-region plan immediately, keep the newly mounted texture as retained, and enter Reserving
with Reserve. If capacity is unavailable or the floor is reached, enter Recoverable with that
retained view and a capacity cause. Do not enter Visible until the requested density/coverage is
complete. Consequently an idle user still receives refinement; no repeated pointer/Demand event
is required. Each successful refinement covers new requested samples, or waits for a genuinely
new capacity epoch. It cannot cycle between the same provisional upload and the same refused plan.
Device loss retires old texture leases and re-decodes from ciphertext. Every transition leaving a state with mounted textures must either move that view into the next
state or emit Release plus Rebuild; terminal/Unsupported/Retired targets have no hidden view owner.
The broker still charges the texture until actual GPU retirement. A retained view in
Reserving/Decoding/Uploading/Superseding contains only previously mounted GPU leases. Stale
Uploaded payloads are released and never painted. No invisible runner-owned texture remains.

Demand preserves FallbackState for the same source/capability plan, including refusals and already
tried backends. Identical requests are no-ops; a new viewport/region changes intent but does not
reset a failed capability choice. Only explicit user Retry resets recoverable attempt planning.
It never retries Unsupported or Undecodable. New content revision creates a new image machine.
Valid unsupported formats show an honest unsupported-yet presentation with no futile Retry and
link to #62; they are not malformed media. A genuine decode diagnosis is allowed only after
applicable format fallbacks, never from renderer/upload errors.

Superseding holds the latest requested intent while retiring the one issued ticket; it emits no
new Reserve/Decode until matching Released. Repeated Demand replaces next without allocating.
Yield cancels speculative work, releases mounted detail/preview as appropriate and returns to
Dormant **keeping the source and fallback history** after release; Yielding carries the ticket during that wait.
Retire is teardown and releases source ownership too, once any worker reader exits. Cancellation
never consumes retry history. Released means actual reservation/worker/GPU release, not merely
logical cancellation. An unstarted Reserve retires with a correlated Released too.

The complete transition matrices below and this dispatch define every state × event pair. Each
helper must also exhaustively match all image states with **no wildcard**; the dispatcher alone
is not a sufficient total-transition proof. All async helpers verify ticket and expected stage
before any mutation; stale payloads release only their incoming lease and otherwise do nothing.
A ResourceLimited/Failed answer ends its operation's lease first (or the broker holds admission
until its actual release); it cannot overlap fallback allocations with the retired operation.

```rust
fn step(state: &mut ImageState, event: ImageEvent) -> Vec<ImageEffect> {
    use ImageEvent as E;
    use ImageState as S;
    match (&*state, event) {
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::Demand(request)) => demand(state, request),
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::Retry) => retry(state),
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::Granted { ticket, lease }) => granted(state, ticket, lease),
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::Decoded { ticket, decoded }) => decoded(state, ticket, decoded),
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::Uploaded { ticket, texture }) => uploaded(state, ticket, texture),
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::ResourceLimited { ticket, constraint }) => limited(state, ticket, constraint),
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::Failed { ticket, failure }) => failed(state, ticket, failure),
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::Released { ticket }) => released(state, ticket),
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::CapacityAvailable(epoch)) => capacity(state, epoch),
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::Yield) => yield_work(state),
        (S::Dormant { .. } | S::Reserving { .. } | S::Decoding { .. }
         | S::Uploading { .. } | S::Visible { .. } | S::Superseding { .. }
         | S::Yielding { .. } | S::Recoverable { .. } | S::Unsupported { .. }
         | S::Undecodable { .. } | S::Retired, E::Retire) => retire(state),
    }
}
```

| Event | Dormant | Reserving | Decoding | Uploading | Visible |
|---|---|---|---|---|---|
| Demand | plan -> Reserving + Reserve | same no-op; changed -> Superseding + Retire | same no-op; changed -> Superseding + Retire | same no-op; changed -> Superseding + Retire | same sufficient density no-op; else preserve view -> Reserving + Reserve |
| Retry | ignored | ignored | ignored | ignored | ignored |
| Granted | release incoming | live -> Decoding + Decode | release incoming | release incoming | release incoming |
| Decoded | release incoming | release incoming | live -> Uploading + Upload | release incoming | release incoming |
| Uploaded | release incoming | release incoming | release incoming | live: transfer texture, Release replaced texture + Rebuild; complete density/coverage -> Visible; provisional -> retained new view, next plan Reserving + Reserve, or Recoverable at capacity/floor | release incoming |
| ResourceLimited | ignored | live -> reduce plan/alternate backend + Reserve, or Recoverable | live -> preserve view, reduce plan/alternate backend -> Reserving, or Recoverable | live -> release failed upload, smaller texture/decode plan -> Reserving, or Recoverable | ignored |
| Failed | ignored | live infrastructure -> Recoverable; unsupported -> Release retained view + Rebuild, Unsupported | live diagnosis -> Release retained view + Rebuild, Undecodable; unsupported -> Release retained view + Rebuild, Unsupported; infrastructure -> Recoverable with view | live -> Recoverable with view (content diagnosis invalid at upload) | ignored |
| Released | ignored | ignored | ignored | ignored | ignored |
| CapacityAvailable | unchanged | unchanged | unchanged | unchanged | unchanged |
| Yield | unchanged (source kept) | retire -> Yielding | retire -> Yielding | retire -> Yielding | release view -> Dormant (source kept) |
| Retire | release source -> Retired | Retire ticket + Release retained view + Rebuild; source reader retains lease -> Retired | Retire ticket + Release retained view + Rebuild; source reader retains lease -> Retired | Retire ticket + Release retained view + Rebuild; source reader retains lease -> Retired | Release view/source + Rebuild -> Retired |

| Event | Superseding | Yielding | Recoverable | Unsupported | Undecodable | Retired |
|---|---|---|---|---|---|---|
| Demand | replace next, preserve fallback | -> Superseding with retiring ticket and next | changed intent replans preserving fallback; identical no-op | unchanged | unchanged | ignored |
| Retry | ignored | ignored | reset recoverable retry/plan -> Reserving + Reserve | ignored, no Retry control | ignored | ignored |
| Granted | release incoming | release incoming | release incoming | release incoming | release incoming | release incoming |
| Decoded | release incoming | release incoming | release incoming | release incoming | release incoming | release incoming |
| Uploaded | release incoming | release incoming | release incoming | release incoming | release incoming | release incoming | release incoming |
| ResourceLimited | ignored | ignored | ignored | ignored | ignored | ignored |
| Failed | ignored | ignored | ignored | ignored | ignored | ignored |
| Released | live retiring -> plan next, Reserving + Reserve | live retiring -> release view, Dormant with source | ignored | ignored | ignored | ignored |
| CapacityAvailable | unchanged | unchanged | new actionable epoch for capacity cause -> Reserving + Reserve; same epoch/other cause unchanged | unchanged | unchanged | unchanged |
| Yield | -> Yielding, keep source | unchanged | release view -> Dormant | unchanged, retain unsupported diagnosis | unchanged, retain diagnosis | ignored |
| Retire | release view/source after retiring reader exits -> Retired | same | release view/source -> Retired | release source -> Retired | release source -> Retired | unchanged |

Fallback decreases provisional dimensions to a one-pixel floor, or chooses each remaining backend
once. At the floor it waits for a new capacity epoch or explicit action; it never polls absent
capacity. Full-detail source regions must eventually refine to the requested density: smaller
previews are provisional. Backend exhaustion for valid supported media remains #57/#62 work,
not a license to label it corrupt or to re-fetch indefinitely.

Transient I/O/worker failures retain the existing bounded five-attempt backoff (50 ms × 2^n,
max 2 s), then manual Retry. Network retries and capacity planning are separate explicit causes.
Every operation selects exactly one completion/expiry answer; expiry is recoverable infrastructure
failure. Every close/supersede/timeout keeps bytes charged until actual drop. The runner must test
grant-vs-retire, close/reopen, late upload, Yield/Demand and a hung worker across engine restart.

### Acceptance stubs for the first implementation slice

The first code PR supplies compilable enums, total steps and exhaustive helpers without `_`, plus these named tests (initially ignored
only where they require later backend/UI slices); this docs-only PR adds no executable tests:

```rust
#[test] fn huge_panorama_fit_then_original_detail_stays_within_leases() { todo!() }
#[test] fn dc_fit_and_adam7_pass_accumulation_stay_bounded() { todo!() }
#[test] fn placement_refusal_refines_without_terminal_file_failure() { todo!() }
#[test] fn repeated_limit_or_capacity_epoch_reaches_silence() { todo!() }
#[test] fn stale_decode_and_upload_cannot_paint_after_close_reopen() { todo!() }
#[test] fn direction_reversal_and_mixed_media_keep_photoswipe_window() { todo!() }
#[test] fn grants_and_superseding_yield_release_before_replacement() { todo!() }
#[test] fn unsupported_media_has_no_futile_retry() { todo!() }
#[test] fn upload_ack_drops_cpu_pixels_and_retains_only_gpu_lease() { todo!() }
#[test] fn provisional_upload_refines_without_more_user_input() { todo!() }
#[test] fn every_terminal_and_retire_path_releases_retained_textures() { todo!() }
```

Keep keyboard parity already specified by official `FileViewer.tsx:1968-2047` and
`photoswipe-core.ts:1688-1810`: Esc, arrows/Alt+arrows, WASD 80 pt, Z, H, I, F, ?;
video/mutation keys remain tracked work. Add a separate single-tap controls transition (H locks
hidden and image click zooms). Preserve independent Info/Shortcuts gates, five fullscreen/control
states and attempt-tagged retry/control timers. Zero-area resize retains geometry without decode.
Each new render state gets `--scene viewer-*`, both themes, with inspected PNGs.

## Landing order (all branches from main; no stacking)

Each slice targets <=1,000 changed production lines excluding docs/tests/fixtures; split a
larger slice again. Land prerequisites before branching dependent work. Upstream changes run
in parallel, never block baseline rc4 JPEG or PNG on hypothetical new APIs.

| Order | Slice / acceptance evidence | Tracking |
|---|---|---|
| 1 | Protocol: intent-only Demand, Retry, Reserve/Granted, Superseding/Released, Yield and Unsupported; total steps/helpers and resource-refusal tests | #57 |
| 2 | Attempt-tagged ciphertext download/decrypt/replay leases, progress/cancel/deadlines, ephemeral spill encryption/startup sweep; race/crash tests | #57, #31, #17 |
| 3 | Rune tiled upload/refusal contract upstream if needed; then runner/view, GPU-only retained surfaces, Fit/zoom scenes and real journeys using fixtures | #57 |
| 4 | PNG row/pass Fit accumulator, region replay and wide-row bound; measured peaks/original-detail crops | #57 |
| 5 | Direct rc4 zune dependency + baseline scanline/area-scaler adapter; 600 MP peaks, CMYK and EXIF equivalence | #57 |
| 6 | Progressive DC-only Fit and visible-region replay prototype versus encrypted paging; record 600 MP timings/bytes, refinement context and disk-full recovery before selecting fallback | #57 |
| 7 | Package vips 8.18.7 per Linux/Windows architecture, built-in sips path on macOS, license/hash/update/installer-size checks; validate non-persistent plaintext I/O or encrypted scratch per OS | #62; owner approved |
| 8 | Converter adapters one family per PR (HEIC, RAW, TIFF, PSD, JP2), bounded thumbnail/region and privacy tests; AVIF headless extraction/native adapter independently | #62 |
| 9 | Upstream WebP dimension fix then lossy/lossless/alpha bounded adapters in separate PRs; animation/disposal separately | #57, #62 |
| 10 | Directional [1,2] mixed-media prefetch; paired swipe/memory evidence | #58 |
| 11 | Video/demux/seek, HLS, conversion and live-photo composition in separate slices; three-platform fixtures | #62 |
| Parallel | Upstream scaled scanlines (speed), bounded progressive APIs, and very-wide PNG chunked unfiltering; integrate only after evidence | #57 |

Auth submit intent (#59), official art (#60), slow-success reconciliation (#61), code correction
([#65](https://github.com/Wraient/ente-rune/issues/65)), sub-fit preset
([#66](https://github.com/Wraient/ente-rune/issues/66)) and scrubber layout
([#67](https://github.com/Wraient/ente-rune/issues/67)) gaps are independent branches from main. This roadmap is not
a claim of prototype or real-service success. The ledger links each tracked issue.
