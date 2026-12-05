# Viewer state machine (S4 PR-1)

Pure `ViewerState` / `ViewerEvent` / `ViewerEffect` + `step` for the full-size photo
viewer. Photo-only (video/live photos show unsupported, PLAN D8). Wiring (PR-2) and
the Rune view + scenes (PR-3) bind the effects/events named here.

Reference: official viewer at `82415ed` (`FileViewer.tsx`, `photoswipe-core.ts`,
`data-source-core.ts`, `download-progress.ts`, `FileInfo.tsx`).

## Shape

`Closed { next_attempt }` / `Open(..)`; per-file `Fetching | Decoding | Backoff |
Ready | BudgetSkipped | Failed`, five control states (visible/hidden x
windowed/fullscreen + locked-hidden, exactly the official auto-hide model in
`photoswipe-core.ts:618-690`), `Fit | Zoomed`, and a `None | Info | Shortcuts`
overlay gate. Attempts ride every async completion; a wrong attempt changes nothing
(stale answers die at the slot). `WakeAt { deadline, timer }` arms one deadline at
a time; `Wake { timer }` answers it, and any other id is stale and ignored before
the session is touched. An unchanged armed deadline keeps its id across other
events, so a Wake that arrives after a resize or a control change still matches;
any changed deadline arms a fresh id, even a past one, which fires at once —
a fired past wake either admits its due (progress) or finds an empty next wake
(silence), so it never loops. `next_wake` counts only dues admission can still act on: the current
slide's retry always, neighbours only with nothing in flight, a non-backing-off
current, and room left in the budget. Cancel is silent: navigation
retires its attempt, so a late answer matches nobody (cancel != failure).
In-window preemption preserves the retry count in an immediately due Backoff;
leaving the window drops the slot.

## Transitions (every state x event)

The `step` match names every pair (compiler- and deny-lint-exhaustive); this is
the same table in prose for PR-2/PR-3 binders.

| Event | Closed | Open |
|---|---|---|
| `Open` (non-empty) | start session, arm timer | **replace** session: cancel old work + timer (exit fullscreen only if windowed), arm anew |
| `Close`, `SignedOut`, empty `Open`/`TimelineUpdated` | ignored (counter kept) | cancel work + timer, exit fullscreen, `Closed` with gallery position |
| `Next`/`Prev`, nav keys | ignored | move (wrap with ≥3 items, clamp with 1–2), reset zoom, preempt serial work for the current slide, rebuild |
| zoom/pan input, `TapImage` | ignored | `Fit`↔preset/scale/pan inside the padded area; no-op when unzoomable |
| `ToggleControls`, `PointerMoved` | ignored | visibility + hide-timer; orphaned timer cancelled by id |
| info/shortcuts keys, `Esc`, unmapped keys | ignored | overlay gate (shortcuts blocks keys; `Alt`+arrows pass under Info) |
| `OpenInfo`/`OpenShortcuts`/`CloseInfo`/`CloseShortcuts` | ignored | each acts only on its own state (`None` to open, matching overlay to close); all other pairings no-op |
| `ToggleFullscreen`, `WindowFullscreenChanged` | ignored | toggle/exit with `SetFullscreen`; platform reports followed, never toggled back |
| `Resized` | ignored | viewport update + zoom reclamp (zoom kept at zero area) |
| `Retry` | ignored | reset current `Retryable`/`CapLimited` failure to absent, re-admit |
| `FetchProgress` (live attempt) | ignored | progress paint; stale attempt: nothing |
| `FetchReady` / `FetchFailed` (live) | ignored | advance slot: emit decode, or backoff-or-fail; stale: nothing |
| `Decoded` (live) | ignored | `Ready` + paint/admit; `Rejected` counts toward the retry cap; `TooLarge`→`CapLimited` under a reduced cap, terminal at the full cap; malformed terminal; stale: nothing |
| `Wake` | ignored | live id: consume, hide/admit, re-arm; stale id: nothing (checked before the session is touched) |
| `TimelineUpdated` | ignored | reposition (opener follows file id), reset zoom on file/kind change, clear restored failures, trim thumbs, reclaim non-images, admit |
| unmapped keys | ignored | ignored (overlay gate first) |

## Budget (vs PLAN D6)

Gallery thumbs hold 48 MiB decoded; the viewer holds full pixels instead:
`VIEWER_CACHE_BYTES = 144 MiB` (3 x 48 MiB 12 MP slides = the whole prefetch
window), dropped to 0 on close, per-image cap 128 MiB, unknown dims reserving the
128 MiB worst case (`ente_store::File` carries dims only when sync filled them).
Admission reserves before work; only one fetch or decode flies at a time. Before
issuing a decode, the machine reserves the file's estimated bytes — the full
128 MiB cap only when dimensions are unknown or the fetch was promoted after a
`CapLimited` refusal — evicting only what the reservation needs. The 144 MiB
budget therefore includes the live decode buffer and all retained reservations,
not just the settled cache. When the current slide is present, a decoded image that does not
fit beside it parks immediately with its measured bytes as `BudgetSkipped` (zero
bytes, re-admitted only when it fits) without evicting cached neighbours first —
eviction could not make room anyway. Otherwise the current slide evicts
farthest-first (its bytes are why the viewer is open), and an evicted decoded
neighbour likewise parks with its measured bytes instead of leaving and
refetching into a loop. Admission and decode caps keep the totals bounded:
every neighbour's `DecodeFull.max_bytes` is the lesser of 128 MiB and the bytes
left after every other retained reservation, and PR-2 refuses images larger
than `max_bytes` (`TooLarge`) instead of downsampling: pixels are full native
resolution or absent. A slide refused under a reduced cap fails `CapLimited`
and retries at the full cap — at once when current, on selection as a neighbour
(preempting the serial neighbour); only a refusal issued at the full cap is
terminal. Handle lifetime: the machine drops its own pixel handle on every
park or eviction of a decoded slot and emits `Rebuild` with it; the view (PR-3)
must drop its `Pixels` clone for every slot that is not `Ready` on each
rebuild, or decoded bytes stay alive past the machine's accounting. `PaintFull`
is the only handle the view ever acquires; closing clears all slots with a
`Rebuild`, and the view drops everything.

## Prefetch

Symmetric `[previous image, current, next image]`: PhotoSwipe's default is the
directional, slide-counted `preload: [1, 2]`; S4 keeps one image each way, looking
past videos (which need no pixels in S4) and wrapping around the list ends like
the wrapped navigation (PhotoSwipe's `getLoopedIndex` preloading). Serial,
current-first: the engine serves one full-size download at a time, so one request
flies at a time, the visible slide always goes first, and a neighbour is fetched
only when nothing is in flight and the current slide is not backing off. No
second-ahead slide: it doubles fetch churn on fast swipes for a slide rarely
landed on, and costs another 48 MiB of budget. A running neighbour decode is
never retired for the newly selected slide: the serial lane defers the new
fetch until the decode answers, so finished pixels still paint. An in-flight
neighbour fetch still yields to the selected slide at once.

## Keys (S4 subset)

Esc close, Left/Right (plain or Alt) nav, Up/Down + WASD pan (80 pt, zoomed
stills only; upstream Up/Down pan comes from PhotoSwipe's native keyboard), Z
preset, H controls, I info, F fullscreen, ? shortcuts — each mapping the official
rows. Deferred to P1/video scope: Space/M/volume/seek (video), L/K/Delete/X/Ctrl+C
(mutations/copy), focus-visible blur and text-input gating (no editable fields
until PR-3).

## Retry

One path, per file, bounded: transient failures back off 50 ms * 2^n (cap 2 s) to
`Failed{retryable}` after 5, and every decode failure counts — including
saturation (`Rejected`), which has no retry-free input. Permanent failures
(gone, corrupt, refused at the full 128 MiB cap) are terminal. A slide refused
under a reduced cap fails `CapLimited` (Retry shown): a current slide retries
at the full cap at once, a neighbour on selection. Manual `Retry` only re-enters
a retryable or capped current file.

`clear_failed` contract (app wiring): send `clear_failed: true` only on a
real resync (as the gallery does with `Purpose::Synced`), never on routine
timeline updates — every `true` drops all restored `Failed` slots back to
attempt 0, restarting the full 5 attempts for permanently dead files.

## Engine extension contract

Implemented by the [S4 PR-2b engine runner](viewer-runner.md). The feature
adapter and Rune view remain follow-up slices; the legacy API below is retained.

Today `Command::RequestFullFile { id }` carries no attempt/generation, emits no
progress, has no cancel, and answers `FullFileReady { id, path }` with no attempt;
an aborted full surfaces only as generic `Error{Media}`. PR-2 needs: fetch by id
with progress (`Preparing | Downloading { loaded, total } | Decrypting`, cf.
`download-progress.ts`), a cancel/supersede for the non-current download, a
per-file failure carrying the attempt so the machine can count retries, and a
timer round-trip — PR-2 holds exactly one pending timer: it schedules the
`WakeAt { deadline, timer }` it is given, answers with that `timer` in `Wake`,
replaces the pending timer on every new `WakeAt`, and drops it on
`CancelWake { timer }` (id-checked; unknown ids are no-ops). `Wake` runs on the
same clock as the machine's deadlines, and PR-2 delivers it with `now >=
deadline`. The machine emits
`CancelWake` when a step leaves nothing armed — hiding the controls with the
auto-hide pending, or admitting the last due — so no stale callback survives:
an unchanged deadline emits nothing and the pending timer stands. A fired past
wake handles only work due now: it may hide controls and arm a later retry
deadline, admit due work, or leave no timer. It never re-arms an unactionable
past deadline in a loop.

## PR-2 / PR-3

### Runner deadlines and terminal answers (PR-2 contract)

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

### Wiring and views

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

### Full-image lane (S4 PR-2a, media slice)

`ente_media::full` provides a dedicated bounded lane, separate from the gallery's
64 MiB thumbnail pool. It owns one named thread, one queued/running/result permit,
and at most the issued `max_bytes` (clamped to 128 MiB) of output and codec pixel-plane
storage. `FullTicket { generation, attempt, file_id }` follows every handoff.
`LaneState` / `LaneEvent` / `LaneEffect` and the total `step` arbitrate admission,
begin, retirement, completion, release and close. The caller's admission closure
rechecks the absolute deadline on the worker, before decoding; retiring during
that check prevents the decoder from starting. No lock crosses decode or I/O.

A `FullImage` retains the permit through the result queue. Dropping it frees its
buffer **before** releasing the lane; `into_rgba` transfers ownership into the
consumer's already-reserved cache. Never clone/unaccount those pixels in the
adapter. A stale completion cannot release another ticket's reservation.

Hard timeout policy for #31 item 3: the supervisor retires the ticket and answers
its owning machine with a tagged terminal rejection. `Running -> Wedged` keeps
both the permit and issued bytes reserved. New submissions receive typed
`FullBusy::Wedged` immediately until that worker exits, drops its result, and
transitions back to `Ready`. There is **no replacement thread** while wedged.
Ordinary `Handoff` saturation is `Busy`: the runner may wait under its original
absolute deadline. Close enters `Closing { ticket, bytes }` while storage is
live; the worker/lease's eventual release enters `Closed`, without publishing. Completion linearizes in `Complete`: if it wins before
retirement/close, its tagged callback may already be in flight. The owning runner
must retire its consumer fence before closing, so that earlier handoff cannot
publish into a reopened viewer. `Handoff` retirement alone never frees pixels.

The runner must share the lane across engine generations, including restarts;
creating another lane beside a hung one would invalidate this bound. A permanent
hang therefore disables full-size decoding for this desktop process (gallery
thumbnails and network dispatch remain separate). Retry may fetch again but
cannot repair that decoder until it exits; process restart is the recovery for a
truly permanent hang. Process isolation is deferred to [#40](https://github.com/Wraient/ente-rune/issues/40),
only if observed hangs justify three-platform packaging, IPC/security and large
pixel-transfer costs. This media slice does not implement the timeout supervisor,
engine fetch, consumer adapter, or UI; those follow after it lands.

The codec preserves native resolution for JPEG, PNG and **static** WebP, with
EXIF orientation. RGB/greyscale conversion expands in place; orientation uses a
visited bitset (at most 4 MiB). A 16-bit native buffer larger than RGBA also
reserves its exact-capacity handoff. Output capacity matches length.

WebP's pinned `image-webp =0.2.4` decoder is the authority for admission.
After constructing it on the immutable, bounded RIFF slice, the lane rejects
`is_animated() || num_frames() != 0`: ANMF chunks are refused even if the VP8X
animation flag is clear. The codec itself rejects ambiguous VP8 + VP8L coding.
A narrow header check validates VP8 dimensions against the codec's canvas before
YUV allocation; it never selects coding or estimates storage. No parallel chunk
scanner determines memory reservations. The declared RIFF slice also prevents
trailing chunks from changing the codec's parsed state.

The public API does not expose alpha compression or selected chunk ranges.
Admission therefore conservatively reserves from `dimensions`, `has_alpha` and
`is_lossy`, including the worst alpha path for every alpha image. Let
`N = width * height`, and `Y = ceil(width/16) * ceil(height/16) * 384`:

| Static WebP API state | Reserved pixel bytes |
|---|---|
| Any alpha | `9*N + Y` (output RGBA, possible ALPH RGBA + green, padded YUV) |
| Lossy opaque | `4*N + Y` |
| Lossless opaque | `8*N` (output RGBA + codec RGBA) |

This intentionally over-reserves lossless/raw alpha and can refuse an image
whose actual peak would fit. A peak above the issued cap is `TooLarge`; the
existing full-cap promotion remains available. The pinned codec misreports a
simple lossless 16,384-axis image as zero-sized; that case currently returns a
typed malformed-image error (ledger records the upstream bug). No codec fork is
maintained here. Updating the pin requires another allocation/parser audit.

Encoded input is capped at **128 MiB independently of the issued pixel cap**;
that encoded storage sits **outside the viewer's RGBA budget**, even for a tiny
image. Preflight rejects oversized files before codec reads. The reader bounds
actual reads/seeks and reports overflow when a read crosses the limit; bytes the
codec does not read are outside that live bound. PNG stops after final image
data and may never read trailing/appended bytes. No silently truncated image is
handed to the codec. These limits are not a process-RSS bound: encoded buffers,
parser/transform metadata, thread stacks, the orientation bitset and GPU textures
are separate. In particular VP8 partition decoding copies encoded data into
partition buffers and temporarily holds both the remaining input Vec and padded
four-byte chunks (`image-webp` 0.2.4 `vp8.rs:1031-1052`). PNG's backend receives
`image::Limits.max_alloc` as a best-effort scratch limit. JPEG does not use
`max_alloc` for scratch; its lane output cap remains enforced. WebP metadata has
`set_memory_limit`, which does not bound every codec allocation.

Admission, decoder, answer and wake panics are caught outside the state lock.
Unused callbacks and retired results are disposed inside separate panic boundaries
**before** releasing capacity, including captures whose destructors panic.
Admission/decoder panics produce one `FullError::Worker` while live, or are silent
if already retired. Answer panic is a delivery failure (the owning runner must
handle receiver disconnect); unwinding drops its image before releasing the
permit. If the callback retained an image before panicking, that lease still
holds the reservation until the consumer drops it: it must never be released
early. Wake panic is swallowed after the capacity transition; the host may need
to poll or repair its failed wake callback. All callbacks must remain nonblocking.

Every admitted operation ends as follows (offline tests use gates, no sleeps):

| Exit | Result ownership |
|---|---|
| Success | One `FullImage`; permit stays with it through handoff |
| Codec/I/O error or panic | One typed error (I/O remains distinct from corrupt bytes); permit released before callback |
| Deadline before start | Admission denies allocation; caller owns the timeout answer |
| Retire/timeout during decode | No late callback; buffer and reservation held until worker exit |
| Close/shutdown before completion | No callback; Closing retains reservation until worker/lease exits |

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
the sole auto-hide path. I/? retain their existing machine mappings; Info and
Shortcuts UI and overlay focus wait for PR-3b. No editable fields are introduced.

Snapshot coverage merges presentations that are visually identical: Backoff and
Preparing (including BudgetSkipped); decrypting fetch and Decoding; auto-hidden and locked-hidden
fullscreen controls; video, live-photo and unknown-kind unsupported messages.
Reduced-cap failures share the retryable presentation. Tests retain separate
machine/input probes where the behaviours differ.
I/? keep their machine mappings but the view holds them inactive until PR-3b
renders the panels, so they can never open an invisible overlay that swallows keys.

Ready pixels fit the texture limit by contract; oversize is the decode lane's
job (display-resolution decode for Fit, higher-res/region decode for zoom —
see issue #57). Until that lane lands, an over-limit decode emits a Resample
effect instead of painting: the slot stays Decoding under its live attempt,
the host downscales on a blocking worker (box filter, aspect preserved) and
answers through the normal Decoded path, and a stale answer dies silent. If
the per-GPU texture limit ever drops below an admitted image, the view shows
the thumbnail placeholder, never a terminal error; a paint-time placement
refusal must route back for a smaller decode, never fail the slide.
