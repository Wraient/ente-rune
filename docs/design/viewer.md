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

Retain the authenticated original on private disk; stream download/decrypt in bounded chunks,
verify before publishing, and reuse it across codec/placement retries. The existing 128 MiB
encoded-input ceiling must become a RAM-buffer limit, not a file-size rejection. Sources and
lossless tile pyramids have separate disk leases, eviction and cleanup on logout/close; no
unbounded session-long decoded cache. If disk is full/unavailable, offer recoverable storage
failure and Retry while retaining any visible preview. Never describe it as corrupt media.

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
`45e2375524e64ba4b45ea3f1800056c8a6774f91`, `crates/rune-image/Cargo.toml:37` also enables
GIF/BMP/ICO, which can reach the generic media reader incidentally. GIF
`image-0.25.10/src/codecs/gif.rs:113-118` reads only the first frame through this API.
These are not audited headless format guarantees; see the ledger. A codec appearing in
Cargo.lock alone (e.g. TIFF) does not establish an enabled format.

Registry citations below are relative to the selected Cargo registry's `src/<registry>/`, not
machine paths. The zune source files were checked against cached `.crate` archives whose SHA-256
matches Cargo.lock. This matters: core exposes a scaling option which this JPEG version does not
consume. These are API/source findings, not measured decode benchmarks.

| Format/backend | Actual locked API and limit | Bounded Fit and full-detail zoom plan |
|---|---|---|
| JPEG, baseline/sequential | `image-0.25.10/src/codecs/jpeg/decoder.rs:30-40` reads all encoded input; `:148-164` requires native output. `zune-jpeg-0.5.15/src/decoder.rs:265-271,827-844` requires width × height × channels. `zune-core-0.5.4/src/options/decoder.rs:16-54,501-514` exposes reduced-IDCT ratios, but `zune-jpeg` has no `jpeg_get_scale` consumer or public row/region API. Setting that option is not a solution. | Selected dependency work: extend zune upstream with bounded MCU-row output and reduced-IDCT, feeding an incremental area downscaler. Do not retain the complete 1/8 frame. For zoom, replay original scanlines into visible tiles or build lossless disk-backed source tiles; no native RGBA frame in RAM. Existing row iteration in `zune-jpeg-0.5.15/src/mcu.rs:338-378,877-939` is the starting point, not a public capability. |
| JPEG, progressive | `zune-jpeg-0.5.15/src/mcu_prog.rs:99-105` allocates full coefficient blocks; reduced output alone does not remove them. | Same selected upstream backend must page coefficient arrays through a bounded disk cache, then emit MCU rows. Progressive completion may take more I/O; retain Fit preview and progress. Required before claiming huge progressive parity. |
| PNG, static/16-bit/Adam7 | `png-0.18.1/src/decoder/mod.rs:516-547` has `next_row`, `next_interlaced_row`, `read_row`; row scratch is full source width. `:155-177` excludes caller allocations from codec limits. `next_frame` (`:416`) needs whole output. | Use row decode, incremental downscale and strip-wise colour/orientation. Adam7 pass coordinates accumulate into disk-backed lossless tiles with a bounded resident tile cache, not a full source canvas. Original-detail tiles use the same spool or row replay. Extremely wide rows exceeding workspace require an upstream chunked unfilter/row-spill API; current row APIs alone do not satisfy a dimension-independent bound. |
| WebP, lossy/lossless/alpha | `image-webp-0.2.4/src/decoder.rs:659-687` requires complete output and may allocate another alpha frame. `:752-870` adds animation frames/canvas. No public scale/region API. `:421-422` masks after adding one, mapping simple VP8L 16,384 to zero. | Upstream fix the dimension bug, then add bounded sink/tile decoding: page lossless history/transform planes and animation disposal canvases to disk; stream lossy rows into the scaler. Keep current audited full decode only when **all** simultaneous storage fits. Falling back to a whole WebP buffer and resizing is forbidden. |
| GIF / APNG / animated WebP / animated AVIF where Electron plays it | Animation not implemented by this lane (GIF first-frame decoding may be enabled by desktop feature union); WebP explicitly rejected at `full_decode.rs:272-273`. | Incremental frame decode, bounded current/next frames and disposal tiles on disk; frame timers only while playing. Zoom uses the same source-resolution tile contract; never silently freeze animation to claim support. |
| HEIC/HEIF, AVIF, RAW, TIFF, JPEG 2000, PSD, BMP and other supported stills | No enabled lane decoder. Official desktop converters and browser passthrough are inventoried in the ledger. | Add format adapters with scaled/region output where verified, otherwise incremental strip decode + disk tile spool. HEIF/AVIF codec reference planes, RAW demosaic halos and TIFF strip/IFD storage must be audited and paged when necessary; a generic converter may secretly allocate a full frame. Each adapter is blocked from a boundedness claim until this audit and platform fixture tests pass (#62). |
| Video/HLS/live/motion photos | No player in the current viewer. | Bounded demux/decrypt/decoder queues, viewport-sized output surfaces, audio/seek clocks and disk spool for required conversion; live photos combine the still tile machine with a separately owned playback machine. Codec reference-frame peaks must be counted; no whole movie in RAM (#62). |

### JPEG dependency choice and concrete peak

Choose **upstream zune MCU-row streaming plus paged progressive coefficients**, behind a safe
headless `ente-media` adapter. It requires an upstream change/release or recorded upstream git
pin as its own prerequisite slice; the API does not exist in the locked version. Add a direct
zune dependency and retire the `image` JPEG wrapper only after equivalence fixtures pass. Do not
add a local workaround or an extra Rune patch entry. Proposed interfaces take a bounded row sink
and paged coefficient store; all I/O runs off the UI and async runtime threads.

Alternatives considered: merely switching to a reduced-IDCT full-output decoder still leaves
panoramas and progressive coefficient memory unbounded. libjpeg-turbo 3.1.3 offers scanline output,
scaled output and partial decompression ([usage documentation](https://github.com/libjpeg-turbo/libjpeg-turbo/blob/3.1.3/doc/libjpeg.txt)),
but its standard memory backend has no backing store
([`src/jmemnobs.c:61-86`](https://github.com/libjpeg-turbo/libjpeg-turbo/blob/3.1.3/src/jmemnobs.c#L61-L86)).
It would need a spill manager plus an audited safe wrapper/packaging on three OSes. Direct Rust
FFI would conflict with every first-party crate's `#![forbid(unsafe_code)]`; a dependency's internal
unsafe is not transitively forbidden, but needs a separate audit. The selected pure-Rust upstream
work avoids new FFI. Its feasibility is reasoned from source, **not proven**; #57 remains open
until an upstream prototype demonstrates both baseline and progressive peaks. If upstream cannot
provide it, revisit the dependency decision explicitly rather than relaxing the contract.

Example: 30,000 × 20,000 = 600 MP would need 2,400,000,000 bytes (2,288.82 MiB) for
native RGBA alone. A 1/8 JPEG frame is still 3,750 × 2,500 × 4 = 37,500,000 bytes (35.76 MiB).
For Fit at 1920 × 1080, the 3:2 image is 1620 × 1080 = 6.67 MiB; decode reduced MCU rows
and downscale directly into that output. At 1:1, emit 512 × 512 RGBA tiles (1 MiB each).
A 30,000-wide 16-bit RGBA PNG row is 240,000 bytes; three rows plus scaler scratch are
under 1 MiB, within the reserved workspace. Adam7 writes pass samples to the disk tile store.
Progressive 4:4:4 JPEG coefficient storage can be about 3,600,000,000 bytes (3,433.23 MiB),
**on disk**, with only a bounded page window resident. No native frame or whole coefficient array
is mapped into memory; mmap without controlled residency is not a bound.

The hard proposed viewer allocation envelope below is <=143.65 MiB CPU and <=63.65 MiB GPU for
this 1920 × 1080 example (conservatively reserving the whole viewport for each preview). Both
JPEG and PNG share it regardless of the 600 MP source dimensions. These are design ceilings,
not measured RSS: runtime/thread/library overhead and OS file cache require separate measurement.
Codec metadata that exceeds its resident pool is streamed/spilled, not admitted unaccounted.

## Memory budget and PhotoSwipe prefetch

Restore directional, **slide-counted** `preload: [1, 2]`: current, two in the travel direction,
one behind, wrap/deduplicate for short lists. Do not skip videos when computing slide distance;
prepare their poster/playback metadata without playing them. No evidence justifies the old
one-image-each-way policy. Current Fit/visible detail takes priority; speculative work is serial
and yields on navigation, retaining authenticated source files. Wait for retired allocations to
drop before replacement starts; never consume retry history for our own preemption.

Official `web/packages/gallery/package.json:21` pins PhotoSwipe 5.4.4;
`web/packages/gallery/components/viewer/photoswipe-core.ts:145-194` leaves preload unset.
PhotoSwipe's versioned [`src/js/photoswipe.js`](https://github.com/dimsemenov/PhotoSwipe/blob/v5.4.4/src/js/photoswipe.js)
sets `[1, 2]`; [`src/js/slide/loader.js:92-117`](https://github.com/dimsemenov/PhotoSwipe/blob/v5.4.4/src/js/slide/loader.js#L92-L117)
uses travel direction and looped indices. Its cache floor is five entries (`:9,80-83`), distinct
from the four requested slides: this design restores the preload window, not a claim of equal
cache retention or measured swipe latency. Measure these against Electron before closing #58.

Let `F = 4 × ceil(physical viewport width) × ceil(physical viewport height)` bytes. Let
`D = max(32 MiB, ceil(width/510) × ceil(height/510) × 1 MiB)` reserve all visible
512-square detail tiles with a one-pixel halo on each edge (510-square payload). Wider
resampling halos increase this reservation before admission. Each of four
Fit outputs reserves at most F (actual aspect-fit output may be smaller). This is a hard bound
for a given window, recomputed with admission on resize/DPI change, not a fixed native-image cap.
High-DPI windows require a larger finite viewport reservation; do not silently reduce final Fit
sharpness. Tiled rendering respects device texture limits. On resize, keep the old viewport budget lease until its remaining allocations retire;
the smaller new steady-state ceiling does not apply prematurely to retained old pixels.

| Pool | Hard live allocation bound | 1920 × 1080 | 3840 × 2160 |
|---|---|---|---|
| Four CPU Fit outputs, including replacements in flight | 4F | 31.65 MiB | 126.57 MiB |
| Current-detail tiles | D; 1 MiB per tile including halo | 32 MiB | 40 MiB |
| Single codec/scaler/page workspace | 64 MiB | 64 MiB | 64 MiB |
| Encoded/decrypt windows | 8 MiB | 8 MiB | 8 MiB |
| Metadata/colour/orientation workspace | 8 MiB | 8 MiB | 8 MiB |
| **CPU subtotal** | **4F + D + 80 MiB** | **143.65 MiB** | **246.57 MiB** |
| GPU Fit + detail textures, including pending retirement | 4F + D | 63.65 MiB | 166.57 MiB |

Table ceilings are rounded upward to 0.01 MiB. No extra handoff or upload copy is free: workspace owns it until transferred, or decoding waits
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
current-source scratch may need several GiB and a storage-recovery UI. Disk availability and
slower replay are honest operational limits, not settled parity exceptions.

## Explicit machine: replacement contract

Keep existing `Closed/Open`, fetch, controls, fullscreen, overlay, retry clock and `Fit/Zoomed`
geometry machines. Replace per-image decode/cap phases with this integrated decode/upload
protocol. An atlas upload is an owned phase, not a flag on Ready. The Rust shapes below are a
design, not implemented code; opaque payloads become bounded types in the first machine slice.
A `Ticket` includes session, file/content revision, attempt and target revision. Only pixel/texture
leases move; `SourceRef` is a reference to an immutable disk source whose lease the machine owns.

```rust
enum DecodeTarget {
    Fit { physical: Extent, fallback: FallbackState },
    Region { level: Level, source_rect: Rect, physical: Extent, fallback: FallbackState },
}
enum FallbackState {
    Primary,
    Refining { backend: Backend, provisional: Extent, remaining: BackendChoices },
    AtFloor { backend: Backend, blocked_epoch: CapacityEpoch },
}
enum RetainedView { Empty, Visible(VisibleView) }
enum VisibleView {
    Preview { pixels: PixelLease, geometry: SourceGeometry },
    Tiled { preview: PixelLease, tiles: TileLeases, geometry: SourceGeometry },
}
enum ImageState {
    Dormant { source: SourceLease },
    Decoding { ticket: Ticket, source: SourceLease, target: DecodeTarget,
               retained: RetainedView, reservation: ReservationId },
    Uploading { ticket: Ticket, source: SourceLease, target: DecodeTarget,
                retained: RetainedView, reservation: ReservationId },
    Visible { source: SourceLease, view: VisibleView },
    Recoverable { source: SourceLease, view: RetainedView,
                  target: DecodeTarget, cause: RecoveryCause },
    Undecodable { source: SourceLease, reason: DecodeDiagnosis },
    Retired,
}
enum ImageEvent {
    Demand(DecodeTarget),
    Decoded { ticket: Ticket, decoded: DecodedLease },
    Uploaded { ticket: Ticket, texture: TextureLease },
    ResourceLimited { ticket: Ticket, constraint: ResourceConstraint },
    Failed { ticket: Ticket, failure: ImageFailure },
    CapacityAvailable(CapacityEpoch),
    Retire,
}
enum ImageFailure {
    Undecodable(DecodeDiagnosis), // only a decode-stage diagnosis after format fallbacks
    Recoverable(RecoveryCause),
}
enum ImageEffect {
    Decode { ticket: Ticket, source: SourceRef, plan: BoundedPlan, lease: DecodeLease },
    Upload { ticket: Ticket, decoded: DecodedLease, lease: TextureLease },
    Retire(Ticket),
    Release(Lease),
    Rebuild,
    ShowRecovery(RecoveryCause),
}
```

`ReservationId` names a lease owned by the runner, not a second allocation. The runner keeps that
lease until actual drop/worker exit/GPU retirement, even after state retires its ticket. A decoded
lease transfers to upload, then to the visible view, without cloning its accounted pixels. The
pure planner can only issue Decode/Upload after reserving space in the owning budget; otherwise
it enters Recoverable with the desired target and an explicit capacity/storage cause. No separate
asynchronous planning phase or untagged planner completion exists. Source metadata probes, when
needed, belong to the existing attempt-tagged fetch/probe phase before Dormant is constructed.

These are the complete transitions; `step(&mut ImageState, ImageEvent) -> Vec<ImageEffect>` must
spell every pair out without a wildcard over either enum. `demand`, `decoded`, `uploaded`,
`limited`, `failed`, `capacity`, `retire` below are pure transition helpers, specified by the
matrix. The dispatch is Rust-shaped so adding a state/event must require updating the design:

```rust
fn step(state: &mut ImageState, event: ImageEvent) -> Vec<ImageEffect> {
    use ImageEvent as E;
    use ImageState as S;
    match (&*state, event) {
        (S::Dormant { .. } | S::Decoding { .. } | S::Uploading { .. }
         | S::Visible { .. } | S::Recoverable { .. } | S::Undecodable { .. }
         | S::Retired, E::Demand(target)) => demand(state, target),
        (S::Dormant { .. } | S::Decoding { .. } | S::Uploading { .. }
         | S::Visible { .. } | S::Recoverable { .. } | S::Undecodable { .. }
         | S::Retired, E::Decoded { ticket, decoded: pixels }) => decoded(state, ticket, pixels),
        (S::Dormant { .. } | S::Decoding { .. } | S::Uploading { .. }
         | S::Visible { .. } | S::Recoverable { .. } | S::Undecodable { .. }
         | S::Retired, E::Uploaded { ticket, texture }) => uploaded(state, ticket, texture),
        (S::Dormant { .. } | S::Decoding { .. } | S::Uploading { .. }
         | S::Visible { .. } | S::Recoverable { .. } | S::Undecodable { .. }
         | S::Retired, E::ResourceLimited { ticket, constraint }) => limited(state, ticket, constraint),
        (S::Dormant { .. } | S::Decoding { .. } | S::Uploading { .. }
         | S::Visible { .. } | S::Recoverable { .. } | S::Undecodable { .. }
         | S::Retired, E::Failed { ticket, failure }) => failed(state, ticket, failure),
        (S::Dormant { .. } | S::Decoding { .. } | S::Uploading { .. }
         | S::Visible { .. } | S::Recoverable { .. } | S::Undecodable { .. }
         | S::Retired, E::CapacityAvailable(epoch)) => capacity(state, epoch),
        (S::Dormant { .. } | S::Decoding { .. } | S::Uploading { .. }
         | S::Visible { .. } | S::Recoverable { .. } | S::Undecodable { .. }
         | S::Retired, E::Retire) => retire(state),
    }
}
```

| Image event | Dormant | Decoding | Uploading | Visible | Recoverable | Undecodable | Retired |
|---|---|---|---|---|---|---|---|
| Demand | reserve/plan -> Decoding | same target no-op; otherwise retire obsolete work, preserve view, plan latest | same target no-op; otherwise retire upload, preserve view, plan latest after release | same density/region no-op; otherwise preserve view, reserve/plan -> Decoding | explicit retry/plan with view | unchanged (new content revision creates new source machine) | ignored |
| Decoded | release incoming lease | matching -> Uploading + Upload; keep retained view | release incoming lease | release incoming lease | release incoming lease | release incoming lease | release incoming lease |
| Uploaded | release incoming lease | release incoming lease | matching -> Visible, replace only affected tiles/preview + Rebuild | release incoming lease | release incoming lease | release incoming lease | release incoming lease |
| ResourceLimited | ignored | preserve view/source; smaller plan or disk backend; if capacity unavailable -> Recoverable | retire attempted texture after GPU acknowledgement; smaller tiles/provisional decode -> Decoding or Recoverable | ignored | ignored | ignored | ignored |
| Failed | ignored | live genuine diagnosis -> Undecodable; infrastructure -> Recoverable with view | live -> Recoverable with view; content diagnosis from upload is invalid and treated as renderer failure | ignored | ignored | ignored | ignored |
| CapacityAvailable | unchanged | unchanged | unchanged | unchanged | act once on a new actionable epoch for a capacity cause, reserve/plan; other causes wait for explicit Retry/Demand | unchanged | unchanged |
| Retire | release source -> Retired | retire ticket, release view/source only after worker release -> Retired | retire ticket, release after GPU retirement -> Retired | release view/source -> Retired | release view/source -> Retired | release source -> Retired | unchanged |

All async inputs check ticket **and expected stage** before publication. Stale payloads release
only their own incoming lease; they cannot mutate state, paint, free a newer reservation or arm a
timer. Target revision changes on pan/zoom/resize. Genuine retry retains authenticated source.
Sign-out/close retires the outer session and each image machine; it never reuses an old ticket.
The source lease is retained by the retiring worker/runner until its last reader exits.

Resource fallback decreases tile/provisional dimensions monotonically to one pixel, or changes
backend once per capability plan. Retain that fallback plan in the target payload, including
already-tried backends, so repeated limits cannot restart at the largest size. At the floor, enter
Recoverable and wait for a new capacity epoch or explicit action; never arm periodic retry merely
because capacity is absent. A capacity cause carries its blocked epoch, so replaying the same
notification is a no-op. Smaller previews are provisional: subsequent source-region tiles must
reach requested density before the operation is considered fully ready. Backend exhaustion for
valid media leaves #57/#62 open, not an Undecodable diagnosis.

Transient fetch/worker failures retain the existing bounded five-attempt backoff (50 ms × 2^n,
max 2 s), then manual Retry; our preemption and planning limits do not consume network retries.
Every async operation has an absolute deadline and exactly one selected terminal answer. Expiry
is recoverable infrastructure failure. A retired allocation remains budgeted until actual release;
CapacityAvailable is emitted from release, not from logical retirement. No I/O, timer, redraw or
lease disposal runs inside step: effects own those operations.

### Acceptance stubs for the first implementation slice

The first code PR supplies compilable enums, total steps and these named tests (initially ignored
only where they require later backend/UI slices); this docs-only PR adds no executable tests:

```rust
#[test] fn huge_panorama_fit_then_original_detail_stays_within_leases() { todo!() }
#[test] fn progressive_coefficients_and_adam7_canvas_spill_before_allocation() { todo!() }
#[test] fn placement_refusal_refines_without_terminal_file_failure() { todo!() }
#[test] fn repeated_limit_or_capacity_epoch_reaches_silence() { todo!() }
#[test] fn stale_decode_and_upload_cannot_paint_after_close_reopen() { todo!() }
#[test] fn direction_reversal_and_mixed_media_keep_photoswipe_window() { todo!() }
```

Keep keyboard parity already specified by official `FileViewer.tsx:1968-2047` and
`photoswipe-core.ts:1688-1810`: Esc, arrows/Alt+arrows, WASD 80 pt, Z, H, I, F, ?;
video/mutation keys remain tracked work. Add a separate single-tap controls transition (H locks
hidden and image click zooms). Preserve independent Info/Shortcuts gates, five fullscreen/control
states and attempt-tagged retry/control timers. Zero-area resize retains geometry without decode.
Each new render state gets `--scene viewer-*`, both themes, with inspected PNGs.

## Landing order (all branches from main; no stacking)

Each slice targets <=1,000 changed production lines, excluding docs/tests/fixtures. Land a
prerequisite before branching its dependent slice; split again if its upstream work exceeds that
budget. No implementation is bundled into this PR.

| Order | Slice / acceptance evidence | Tracking |
|---|---|---|
| 1 | Upstream JPEG dependency work: row sink, reduced IDCT, coefficient paging in separate bounded changes; prototype 600 MP baseline/progressive, CMYK and all EXIF orientations; pin only after verified | #57 |
| 2 | Source/decode/placement protocol enums, total steps, admission/drop fences and deterministic resource-refusal tests | #57 |
| 3 | PNG rows + Adam7 tile spool and bounded wide-row backend; measured peak + original-detail crops | #57 |
| 4 | JPEG safe adapter/dependency switch, incremental Fit and source-detail tile spool; measured peaks, no full-frame intermediates | #57 |
| 5 | Upstream WebP dimension fix, then bounded lossy/lossless/alpha adapter in separate PRs | #57, #62 |
| 6 | Attempt-tagged engine download/decrypt/source leases, progress/cancel/deadline/recovery; keep sources across saturation | #57, #31, #17 |
| 7 | Rune tiled upload/refusal contract upstream if needed; then viewer adapter, Fit/zoom/pan scenes and real journeys | #57 |
| 8 | Directional [1,2] prefetch and mixed-media candidate tests; paired swipe/memory evidence | #58 |
| 9 | Still-format adapters one format family per PR; animation frame/disposal machine independently | #62 |
| 10 | Video/demux/seek then HLS, native conversion and live-photo composition in separate slices; three-platform fixtures | #62 |

Auth submit intent (#59), official art (#60) and slow-success reconciliation (#61) are independent
branches from main and can land while media prerequisites are being implemented. This roadmap
specifies required outcomes, not a claim that each codec change has already been prototyped.
