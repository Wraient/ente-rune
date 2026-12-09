# Viewer admission and ownership boundary (slice 3a)

This slice implements the four-lease CPU/GPU broker, resize admission gate, ordered image
publisher and move-only resource owners. It does **not** wire the desktop, implement a renderer,
change the native decoder's caps, or establish large-image parity. #57 remains open. The real
JPEG fixture uses the existing zune path; its upload/retirement acknowledgements are simulated.

The dependency graph is `broker + ownership -> runner publisher -> compositor adapter -> view
and desktop wiring`. Land 3a (this boundary), 3b (the compositor's tile upload/draw/refusal and GPU
fixtures), then 3c (view/desktop integration and named real fixture journeys), each from main
and below 1,000 counted lines unless an explicit size exception applies. #56 supplied the view, reconciliation and desktop viewer files and is now merged; 3a keeps the publisher boundary separate and does not edit them. Encryption/spool, streaming large codecs and directional prefetch
remain their separately numbered slices in [viewer.md](viewer.md).

**Slice 3b-lite status (2026-12-07).** `features/ente-feature-viewer/src/fit.rs` hosts the runner
for the current image only and draws one Fit texture through a Rune compositor (`fit_gpu.rs`).
Decodes run as `ente_sync::Command::Blocking` jobs on the engine runtime, one at a time on the
pool worker auth also uses, so logout's sign-out record always finds the other; uploads, retirements and
abandonment acknowledgements settle on `on_submitted_work_done` fences, and Rune's `release_gpu`
(device loss) completes every owner at once. An abandoned owner is acknowledged after the next
frame's fence rather than a whole-device teardown (decision "Viewer 3b-lite: fenced abandonment
teardown"). Not yet: neighbour prefetch, tiles, Recovery UI.

**Slice 3c-1 status (2026-12-07).** Tiles open the viewer (`apps/desktop/src/viewer_host.rs`);
`ente_feature_viewer::source` picks the current still image and the Fit host shows it. The host
keeps one runner across viewer sessions, logouts and engine restarts: `show`/`close` close the
running runner into `FitState::Closing`, which keeps pumping (fences, worker answers, abandonment
acks) until `BrokerState::Closed`, and only then starts the next source at the closed session's
viewport. Acceptance tests in `fit_tests.rs` pin close/reopen, logout during a decode, an engine
restart while the old worker holds its permit, device loss while closing, and an abandoned texture
holding close until its teardown fence acks (#109). While open, the host forwards gallery timeline
changes to the viewer (`TimelineUpdated`, remap-by-id per `photoswipe-core.ts:365-386`) and retries a
refused full-file request on a backoff timer, ending in the viewer's retryable failure state.

**Slice 3c-2a status (2026-12-08, leased fetch + progress, no prefetch).** The source
machine's `Fetch` effect sends `ViewerCommand::Fetch` with an absolute deadline and the
engine's plaintext-slot reservation (replacing the removed legacy single-file
`RequestFullFile` lane: its command/event variants, engine scheduler/download/publish path
and media download are gone; the acceptance probe fetches through the leased path and fails
fast on typed failures). Answers arrive as `Event::Viewer` (retired answers are silent) and
progress as coalesced `Event::ViewerProgress`, mapped onto the viewer machine's Fetching
slot for the status island; terminal source failures still reach the slot through the
existing `SourceFailed` bridge. The host executes the slots-owned detail decode through
`ViewerCommand::Decode` with the stashed lease, so the Ready slot carries the image's
natural dimensions and the zoom control/zoom/pan work for grid-opened stills. The host
retains each delivered `FetchedFile` until
navigation/close/logout drops it, and the Fit decode job retains its own clone until it
opens the file — a superseding fetch cannot delete a delivered path before decode.

**Slice 3c-2b status (2026-12-08, neighbour prefetch, #58).** The window is
directional PhotoSwipe `preload: [1, 2]`: current, two ahead in travel
direction, one behind, wrapping and deduping at list ends and in short lists,
looking past videos and live photos (video slides are skipped for now). Window
neighbours the slots admit fetch through the leased engine lane under the
slot's own attempt; answers carry it, so a superseded prefetch's late answer is
silent. Admission stays serial through the shared reconcile step, current
first; a fast swipe's preemption cancels the prefetch before the current
photo's own fetch, and a superseded prefetch with no follow-up fetch still
retires promptly instead of orphaning. Delivery installs the lease and drives
the slot's decode; a refused or engineless send fails the slot through the
normal bounded retry. A terminally failed current slide admits its neighbours
at once instead of waiting for navigation. The runner is unchanged: its single
fetch slot already serializes and retires, staying within the existing
broker/lease budgets, and a settled window arms nothing.

## Broker contract

`BrokerState::{Open, Closing, Closed}` owns a fixed four-entry array of explicit slot states:
Working, Texture, RetiringWork, RetiringTexture, Abandoned and Empty. One working/retiring worker at a
time; up to four live/retiring Fit allocations. Duplicate live tickets never receive a second
terminal answer. Invalid, exhausted, closed and capacity refusals are distinct. CPU admission
includes the caller's audited codec/input/staging peak, not just decoded output. Each new Fit output is at most one current viewport RGBA8 envelope; codec CPU admission uses four current envelopes plus workspace, even while a larger old preview survives. The broker
checks additions before allocation. This is not a new claim about zune's scratch allocations:
the eventual decoder adapter must supply that audit; it cannot pass RGBA bytes as its estimate.

For this Fit-only boundary, transition GPU is bounded by four times the largest still-live physical
viewport RGBA8 envelope. Write `F(e) = width(e) × height(e) × 4` bytes: transition GPU
is at most `4 × max(F(current), F(each live admitting viewport))`; new CPU admission is at most
`4 × F(current) + workspace`. A retained 200×200 preview followed by a 100×100 viewport permits
a 640,000-byte transition GPU ceiling, but only 160,000 bytes plus workspace for new CPU work.
The four-slot bound and per-output `GPU <= F(admitting viewport)` imply the aggregate GPU bound
for valid slots; the aggregate check is defensive, not independently reachable through valid
admission. Mixed-viewport and fourth-slot journeys pin that invariant. Detail
and HDR pools are not implemented here. Every slot retains its admitting viewport through
retirement, so repeated shrink cannot lower the ceiling beneath live allocations or accumulate
unbounded generations. Retire does not refund. Only actual worker exit or GPU completion does.
Upload acknowledgement refunds CPU after the payload and staging dropped, retaining GPU bytes.

Resize retires neighbours and any previous in-flight replacement, preserving the selected old
preview. Prefetch waits until a replacement is mounted. After mount, the four-entry bound allows
only three new Fits while the old preview still owns a GPU slot; the fourth waits for its actual
retirement acknowledgement. Cancelling an old worker yields and re-demands its existing intent without infrastructure recovery UI; a prefetch waits on capacity until the replacement mounts. A same-request resize also resumes after actual worker exit. Cancelling does not allow another worker alongside it.
The smaller steady ceiling applies only after the larger live viewport leases disappear.
The gate has only Steady/Replacing states; old-preview retirement is enforced by the slot count, not a redundant gate phase. An image never treats its own upload, mount or older-texture retirement epoch as a new refinement wake when it had no earlier external wake pending. A Capacity wait still receives genuine release wakes, including its own retired resources; only active work and RefinementPending consume their own publications. Publications carry Change or NonProgress through upload, mount/reuse and physical retirement.
Upload classification runs at ordered dispatch, after earlier retirement/image events in the same poll. Provisional, reduced-plan Complete, stale and discarded uploads are NonProgress for every image,
so two neighbours cannot wake one another indefinitely. Capacity waiters can still use the freed
bytes; genuine earlier external changes still replay after upload. A viewport resize itself
publishes Change so same-intent growth can refine. Opening the gate publishes capacity even if an already-sharp retained preview needed no new
upload. Capacity wakeups and the reservations they trigger consider the current image before speculative images.

## Ownership and publication

`WorkPermit` moves into the host's decode command before allocation. `WorkResource<T>` drops
its payload before publishing worker release. After upload/staging completion, `uploaded`
drops CPU storage and returns `GpuResource<T>`, which holds only the GPU object. Remove it from
all draws, move it into an encoder-completion callback via `retire()`, then call `complete()`.
Dropping a raw GPU handle or a retirement callback publishes Abandoned without refunding its charge: handle drop
alone cannot prove that in-flight commands stopped referencing it. A dropped retirement callback
publishes a distinct Abandoned notice, as Rune's `rune-staging/src/lib.rs:166-183` LostGuard does.
The runner reports AbandonedTexture(ack) and keeps the slot charged in Abandoned; `ack.id()` identifies it. The host
passes the emitted opaque `GpuTeardown` acknowledgement to runner `release_gpu(&ack)` only after
confirmed teardown: on a healthy device, the completion fence of a frame submitted after the drop
(no earlier command can still use the texture); on device loss, compositor `release_gpu`. A
dropped callback alone never confirms teardown.
The acknowledgement retains its issuing runner's identity; another runner rejects it even when
numeric IDs collide. Only `Slot::Abandoned` accepts teardown, so a retiring worker or texture
cannot be refunded early. Ordinary completion cannot refund an abandoned slot. Never refund at
callback drop alone.
Lease IDs are monotonic and never reused; a late old-generation acknowledgement cannot refund
a newer texture within that runner; the opaque origin also fences replacement runners. The normal callback calls complete(); dropping it without invocation takes only the same raw-owner abandonment path. A move-only value field is taken at completion, so Drop cannot publish twice. The adapter owns the device-generation registry, not the decoder.

The inbox bound is derived from the producer graph, not a lossy overflow policy. Each of at most
four admitted move-only permits has either one Failed/UploadAbandoned notice, or Uploaded followed by exactly one
Released/Abandoned notice. Moving into GPU ownership removes the permit sender; completing GPU
retirement takes its value before Drop, so neither path can publish a third notice. Broker slots
are reused only after the runner consumes settlement. `release_gpu` is the exception only after
an Abandoned notice was consumed and the host confirms teardown (a completed post-drop fence or device loss). Host effects are not
executed until the runner returns. Thus no valid producer interleaving can exceed eight queued
notices. The shared `Port::channel` constructor allocates `2 * MAX_LEASES`; an over-approximation
test publishes both notices for all four leases before any drain and verifies every identity.
The actual broker admits only one worker at a time, making its production peak stricter.
Debug builds assert that sending never returns Full; Disconnected is allowed after runner drop.
Poll drains `2 * MAX_LEASES`. A new producer or early slot reuse must revise both this proof
and its tests before landing. Notifications wake the host; no idle timer drives polling. Waker panics are isolated. The queue-only Rune scheduler must run before fallible application
observers (`wake_after_schedule` enforces that composition); catching an opaque callback that
panics before scheduling cannot manufacture a wake. GPU settlement arms Abandoned before calling
a foreign destructor and upgrades to Released only after successful completion. During CPU-to-GPU transfer, CPU disposal and texture cleanup have separate unwind boundaries.
CPU failure still answers its ticket. If texture cleanup also panics, the runner records
Abandoned and retains GPU charges until the bound teardown acknowledgement arrives. There is
one explicit raw-drop refund exception: CPU disposal failed before publishing/mounting the
new texture, upload/staging completion was already confirmed by the caller, and raw texture
cleanup succeeded. Only then may its failed permit refund the reservation. This exception
never applies to a published or mounted GPU owner. Unwinding therefore
notifies the host without refunding unconfirmed GPU storage.
The runner processes image answers and the current capacity snapshot through `deliver`, never
exposes raw step or an externally forgeable grant, and forwards genuine capacity changes to all
four images. Diagnosis epochs remain separate from publication epochs. Only pre-admission broker refusals
report capacity: a worker already owns its reservation. A worker's capacity error is classified
as recoverable infrastructure, so releasing its own reservation cannot retrigger it forever.
Fixed codec/texture constraints must change the adapter's plan/capabilities, not masquerade as
new broker capacity. A Complete upload attempted at the full requested plan is final at its
actual coverage (for example a source smaller than the Fit box); it does not refine forever on
its own release epochs. Provisional or reduced-plan output still waits for new capacity.
Typed placement/refusal policy remains 3b work. A pending Reserve that
never acquired a lease still receives a correlated Released when superseded.

The app must own one MediaRunner across engine/session generations, retain its Closing state
until BrokerState::Closed, and only then replace that controller. Constructing independent
runners is not a process-wide budget. Enforcing that app lifetime and testing close/reopen or
engine restart with a held old worker/GPU owner are acceptance work for 3c, before live wiring.

The host retains a refcounted source reader while its worker runs. The source token released by
the image controller is not that reader's sole owner. The legacy engine/decode deadline and
cancellation contracts still apply; 3a does not replace their supervisor or account isolation.

## Pinned Rune upload audit

Audited Rune `45e2375524e64ba4b45ea3f1800056c8a6774f91`, 2026-12-05. Paths below are in that
read-only checkout, not in this repository.

The ordinary Pixels path does not provide the required image lease contract:

- `crates/rune-image/src/pixels.rs:205-242` retains producer RGBA in `Pixels`.
- `pixels.rs:544-552,951-956` says GPU backing drops the atlas-page CPU shadow, while recreating
  live slots from the retained Pixels source. It is not GPU-only image retention.
- `crates/rune/src/render/upload.rs:195-245` returns no per-image acknowledgement and drops
  oversized pages silently; `runtime/paint/content/shape.rs:102-108` omits failed placement.

The **documented custom compositor** is a supported alternative, so these facts do not require
an upstream issue to unblock our route:

- `crates/rune/README.md:3573-3592`, `crates/rune/src/compose.rs:45-68,99-115` expose the frame's
  device, queue and encoder plus device replacement/teardown. `release_gpu` drops device objects.
- `README.md:3630-3684`, `compose.rs:270-288` document effect slots, physical geometry, painter
  order, clipping and outgoing-slot identity. A tiled image can own standalone textures and draw
  at `El::effect`, preserving UI ordering without depending on atlas placement.
- `crates/rune-media/src/native_surface/pipeline/frame.rs:423,481` and
  `crates/rune-staging/src/lib.rs:516` use `encoder.on_submitted_work_done` for resource lifetime;
  `crates/rune-gpu/src/metal/submit.rs:605` implements completion on the native Metal path.
- Locked wgpu 30.0.2 `src/api/device.rs:294,529-543,948-983` exposes texture creation and scoped
  errors; `src/api/queue.rs:242-260,306-323` documents upload staging and completion. Explicit
  staging must be reserved until completion, rather than treating `write_texture` as free.

Slice 3b will preflight device extent and broker bytes, capture validation/OOM errors as typed
placement refusals, and bind upload acknowledgement to the matching encoder completion. Its
texture handles then retain no decoded RGBA. On replacement/close, retirement callback drops
all texture/bind-group owners before completing the lease. Device loss fences generations and
re-decodes from the source. Smaller tiles or provisional output are planning responses, never
terminal content diagnoses. No periodic polling, cloned hidden CPU copy, or same-placement retry
loop is acceptable. This custom renderer needs three-platform GPU evidence; source/API
availability is not a claim that those journeys were already tested.

Resize validates the viewport and retained preview again after draining ownership notices. A stale preview, a retired target image or an invalid/closed broker returns an explicit `ResizeRefused` host effect alongside the already-produced poll effects; it does not change the current image or admit a demand under the old viewport. The host refreshes its lease identity before trying again. Ownership notices completed in the same poll suppress redundant RetireTexture effects for
those IDs and prevent installation of their uploads in either order. A terminal notice for an
image's retained texture is delivered before a live replacement upload, so the coverage check
compares only usable textures. A Released notice settles the freed slot before the image's
replacement reservation; an abandoned texture invalidates its view only after the host confirms
teardown, so settlement also precedes the reservation it triggers. Every outstanding abandoned
lease keeps its own record, so a newer abandonment cannot lose an older texture's invalidation. The image receives a
tagged Renderer failure and retains its previous usable preview until a live replacement arrives.

Mounted acknowledges a newly accepted replacement. Reuse acknowledges a settled Visible image, including a source-limited Complete Fit, even
when the accepted Fit box exceeds actual source detail. Recoverable previews still require
coverage, so failed grow replacements cannot open the gate. An empty-preview resize yields
current intent before retirement, preventing old-view invalidation from restoring an obsolete
request. Broker retirement immediately invalidates the matching image view, while physical retirement alone refunds bytes. Close terminalizes image intent before draining notices through the same completed-owner filter, so queued uploads cannot become visible and already-completed owners are not retired again.

The 3b adapter must keep pending uploads (their WorkResource, staging and GPU objects) in an owned registry until submission completion or confirmed device teardown. A CPU decoder exit or dropped upload callback alone cannot refund submitted GPU work: callbacks should carry registry IDs, and failed()/Drop of the work owner must wait for that fence. The post-ack GPU owner then uses the retirement/abandonment path above. This fence is an actual-GPU acceptance test for 3b, not established by the simulated renderer tests here.

The pure upload-settlement predicate is shared by image transition and ordered publication,
including plan extent, coverage kind/region dimensions and sharper retained previews. Estimator
panics are isolated and produce the same tagged Infrastructure failure as an unavailable
estimate; Retry can create a fresh attempt. No estimator panic may strand Reserving.

Incompatible upload coverage (Fit/Region kind, or a different requested region rectangle or
level) is a tagged Renderer failure. Retire only the incoming GPU lease, keep the previous
usable preview mounted and charged, and leave Uploading. A matching region at lower output
density remains a provisional refinement; valid complete Fits retain the source-limit exception.

If cleanup begins during an existing worker/host unwind, the private CPU payload guard and
GPU settlement path isolate payload destructor panics. The permit remains armed until CPU
cleanup finishes; failed GPU cleanup remains Abandoned. The original outer panic still
propagates to its supervisor. Ordinary non-unwinding cleanup semantics are unchanged.
