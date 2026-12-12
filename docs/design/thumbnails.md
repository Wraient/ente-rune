# Gallery thumbnail loading

Design for `features/ente-feature-gallery` thumbnail loading and `crates/ente-media` decode
admission. It replaces the earlier set-and-flag design, whose overlapping `wanted`/protected/evicted
sets, soft budgets and global retry timer kept producing review findings (PR #4 design review,
2026-12-01).

## Product rule

- Visible tiles always decode at the size the window displays. `budget::target_px` takes
  `ceil(tile pt × scale)` (the smallest whole device pixel covering the display), rounds it up to a
  16 px reuse step, and caps it at the official app's 720 px stored-thumbnail edge
  (`web/packages/gallery/services/upload/thumbnail.ts:14`, `maxThumbnailDimension`). The official
  tile draws that stored thumbnail at its CSS size with `object-fit: cover`
  (`web/apps/photos/src/components/FileList.tsx:1289-1305`) and requests no DPR-scaled variant
  (`web/packages/gallery/services/download-core.ts:129-172`).
- `ACTIVE = 48 MiB` is the active budget when the visible tiles fit (`visible_bytes ≤ 48 MiB`): it
  covers visible + prefetch ring while scrolling. If visible tiles alone exceed `48 MiB`, the
  budget scales to exactly `visible_bytes` and no ring tiles are admitted (`ring = 0`), so every
  on-screen tile stays sharp and present. At rest the ring is dropped and only visible tiles stay
  (`budget = visible_bytes`), whether that is below or above `48 MiB` or `PLAN D6`'s initial
  `24 MiB` idle sketch (which this rule supersedes so visible tiles never drop below sharp
  resolution). The Electron app keeps every thumbnail as a session-long `blob:` URL; we keep only
  what is on screen.
- **High-DPI and large windows (#10).** A full 5K (5120×2880 at 2×) viewport with the title and
  date rows scrolled away shows 104 tiles; at the displayed 368 px edge they need 53.7 MiB. That
  exceeds `ACTIVE` but is below one window framebuffer (56.25 MiB). Downscaling to 347 px to fit
  48 MiB would be blurrier than Electron's 720 px source for the same tile, and dropping visible
  tiles would make them vanish, so the visible set is the cap: the budget is `max(ACTIVE,
  visible_bytes)` and the ring is the only prefetch. A dense 5K grid at the top of the timeline
  (91 tiles, before the date rows scroll out) needs 47.0 MiB at 368 px and fits `ACTIVE` with one
  ring tile. The 16 px step is the resize-reuse grain: Rune re-fires `on_layout_tx` on moves or
  resizes past half a point (`crates/rune/src/el/layout_watch.rs:109` at rev `45e2375`), so an exact
  per-pixel target would re-decode every visible tile on each such event; the step never decodes
  below the displayed edge (up to the 720 px source cap) and never overshoots it by more than 15 px,
  and the cap keeps a tile above the official source edge from decoding detail Electron cannot show.

## Model

`GridState::Timeline` takes its viewport from Photos. In `GridState::Section`, Hidden,
Trash and Archive supply visible file IDs through `GridThumbnails`. They borrow the
same live pixel handles with no prefetch ring. A timeline refresh can still replace
Photos metadata, but only a new grid viewport or session reset retires section tiles.
An empty viewport cancels work on exit. Photos resumes on its next visible-row event.

`enum Activity { Active, Resting }` — explicit; never inferred from the cache budget.

Timeline tombstones (removed entries kept for a `FilesRestored`) are metadata outside these
pixel budgets: at most `TOMBSTONE_BUDGET = 4096` `Item`s (~96 KiB) per tile generation, reserving
no pixels and admitting no tiles (`machine.rs`). They are cleared on `SyncDone`, a completed
reload, a generation change or sign-out.

Per layout, before any request (`budget::ActiveBudget::plan` is the only arithmetic; the layout and
tile machines call it rather than repeating the formula):

- `cost = target_px² × 4` (decoder output is square at `target_px`, so exact at submit).
- `V` = visible tiles, `visible_bytes = V × cost`.
- `cap = max(ACTIVE, visible_bytes)` while `Active`, exactly `visible_bytes` while `Resting`.
- `ring = min((cap − visible_bytes) / cost, ENTRY_BUDGET − V)` tiles (≥ 0), ordered by row
  distance, scroll direction first. `Resting` ⇒ ring = 0. When `visible_bytes > ACTIVE`, the first
  term is zero, so the ring closes and every visible tile fits the cap.
- `window = visible ∪ ring`.

Per-tile state (no entry = **Absent** = not requested in this window, nothing else):

| State | Reserves bytes | Meaning |
|---|---|---|
| `Requested { gen, token, attempt }` | yes | fetch in flight at the engine, keyed by attempt token |
| `DecodeHeld { gen, token, attempt, source }` | yes | fetched payload held after pool `Full`, waiting for capacity |
| `Decoding { gen, token, attempt, source }` | yes | job in the decode pool, keyed by attempt token |
| `Deferred { attempt }` | no | wanted, but no fetch started while the retained budget has no headroom |
| `Backoff { attempt, due }` | no | waiting to retry |
| `Ready` | yes | pixels painted |
| `Failed` | no | terminal while the tile stays in the window |

`source` is the decode payload (`JobSource`). Fetched bytes are shared with the submitted pool
job through a shared `Arc` (`JobSource::Encoded(Arc<Vec<u8>>)`), so keeping them for a
`DecodeFull` costs no second allocation.

Transitions (`step(model, now, event) -> Vec<Effect>`; `now` is passed in):

- Every admission mints a fresh per-attempt token (`Tiles::next_token`, never reused): the
  fetch, the decode job and every answer for that attempt carry it. An answer whose
  generation or token does not match the tile's current attempt is a no-op — so a drop →
  re-admit at the same generation can never mistake the old request's answer for the new one.
- `ThumbReady{id,gen,token}`: Requested(token) → Decoding(token), emit `Decode` (same token).
  `Decoded Ok` → Ready, emit `Paint`. `Decoded Err` or `ThumbFailed` (same token) → Failed
  (deterministic, no retry); a stale token's failure changes nothing, never `Backoff`/`Failed`.
  Total answer table — every other state × event pair is ignored, including a duplicate
  `ThumbReady` arriving while already `Decoding`:
  - `ThumbReady{id,gen,token}`: only `Requested{gen,token}` → `Decoding{gen,token}` + `Decode`.
    A payload over the 4 MiB per-thumbnail cap → `Failed` (the pool's `TooLarge` outcome); one
    that would exceed the 32 MiB retained budget → `Deferred{attempt}`, dropping the bytes
    without a timer and without spending an attempt (local memory backpressure is not a
    fetch/decode rejection; the admission gate below keeps it from looping).
    Any other state, or any generation/token mismatch, is ignored.
  - `ThumbFailed{id,gen,token}`: only `Requested{gen,token}` → `Failed`. Anything else is
    ignored — a stale token's failure never touches the replacement attempt.
  - `Decoded{id,gen,token,Ok}`: only `Decoding{gen,token}` → `Ready` + `Paint`. Otherwise ignored.
  - `Decoded{id,gen,token,Err}`: only `Decoding{gen,token}` → `Failed`. Otherwise ignored.
  - `DecodeFull{id,gen,token}`: only `Decoding{gen,token}` → `DecodeHeld{gen,token}`, keeping the
    payload; the bytes already count against the retained budget, so no further cap applies.
    Any other state, mismatch or duplicate notice is ignored. A `TooLarge` answer from the pool
    (for example an injected executor whose encoded budget can never fit this job) follows
    `Decoded Err` to `Failed` instead of holding forever.
  - `Dropped{id,gen,token,reason}`: only `Decoding{gen,token}` → `Deferred{attempt}`, releasing
    its payload and decoded-pixel reservation. A reason is a token-scoped terminal outcome from
    the executor; the retry is uncharged and a fresh fetch resumes on admission. A `Budget` drop
    also increments the tile's budget-drop count; after `MAX_BUDGET_DROPS` (3) the tile
    becomes `Failed` instead of refetching forever, and a successful decode resets the count
    (a re-mounted tile starts at zero). A stale or superseded token changes no tile. Every
    `Decoded` or `Dropped` outcome also retries one held payload (capacity is never anonymous).
  - Truncated `Overloaded{overflowed:true, watermark}`: listed attempts are charged as below;
    an unlisted current-generation `Requested` attempt defers (`Backoff{attempt}`, no charge)
    only when its token is within the notice's covered range (`token ≤ watermark`); a newer
    attempt (`token > watermark`, minted by a re-admission after the notice) is ignored, so a
    stale truncated notice can never defer its own replacement.
- `ThumbnailsOverloaded{requests}`, engine send failure, `DecodeRejected` (e.g. decoder unavailable): →
  `Backoff{attempt+1, due = now + 50 ms·2^attempt (cap 2 s)}`; after 5 attempts → Failed.
  Batches name `(id, token)` pairs, so only the matching attempt backs off.
  `overflowed = true` ⇒ the notice list was truncated: the named attempts are charged as above,
  every other covered current-generation `Requested` attempt (`token ≤ watermark`) only defers
  (`Backoff{attempt}`, no count) — it may hold a healthy in-flight fetch — so an overload storm
  never marches healthy tiles to `Failed`, the same rule as pool `Full` backpressure. A newer
  attempt (`token > watermark`) is ignored. Only truncated batches grow the covered range,
  and a complete batch grows it only for tokens the merge cap itself drops (rejected but
  unlisted); a complete batch that fits the cap never extends it.
- Pool `Full` (`SubmitError::Full`): the tile keeps its fetched payload in `DecodeHeld` with the
  same generation, token and attempt, and releases no bytes. The payload is retried by decode
  outcomes: one held payload per `Decoded` answer or token-scoped `Dropped` outcome. A retry never
  re-requests the engine and never spends an attempt; a submit that is still `Full` returns the
  tile to `DecodeHeld` unchanged.
  Every payload retained by a tile (`Decoding` or `DecodeHeld`, from fetch answer to applied
  decode answer) counts against `MAX_RETAINED_ENCODED_BYTES`, 32 MiB, the same total the pool
  uses for queued+running bytes. Submitted payloads are shared with the pool through an `Arc`,
  so the two 32 MiB budgets overlap: the union of encoded allocations is at most 64 MiB, with
  no payload counted twice inside one budget. Admission leaves one worst-case payload of
  headroom (and starts no new Engine fetch while any `DecodeHeld` payload waits for capacity);
  a fetch started before the headroom closed that still overflows drops to `Deferred`, which
  waits without a timer and without spending an attempt.
- Pool `Stale` is ignored because a newer generation already superseded that job. Executor
  drops still carry their token (`Dropped`), so a stale one changes no tile while it frees one
  slot for a held payload.
- `Viewport` / `Rest`: recompute the window; every tile outside it → Absent (free pixels, drop a
  `DecodeHeld` payload immediately, release reservation, late answers ignored by `gen` + token);
  emit `CancelThumbnails{requests}` for dropped `Requested` tiles and `CancelDecodes{requests}` for
  dropped `Decoding` tiles, with **no generation bump**: retained in-window tiles keep their
  `Requested`/`DecodeHeld`/`Decoding` state, generation, token and attempt, so a `Rest` that drops
  the prefetch ring — or a scroll reversal — never restarts visible tiles' in-flight fetches
  (issue #18). Cancels and answers are keyed by attempt token, so a dropped cancel (full
  command queue) is only wasted bandwidth: the re-admission's new token supersedes the orphan
  at the engine and the orphan's late answer matches no current attempt. A `Viewport`/`Rest`
  that drops no in-flight tile emits no cancel at all.
  Every `Clear` bumps the generation (`gen+1`) and always fences it with
  `CancelThumbnails{requests, gen+1}` (possibly empty) + `DecodeGeneration(gen+1)`, even with
  no live entries: a dropped same-generation cancel can leave queued/running engine work the
  gallery no longer names, and only the newer generation aborts it at the scheduler (its late
  answers are dropped at drain) and retires its pool jobs. Every entry is dropped on that path
  so nothing is retained or re-requested under the new generation. Window changes other than
  `Clear` never bump the generation.
- A `target_px` change (same window, new resolution): fetched bytes are resolution-independent
  (`media::thumbnail` takes no size; only `decode_cover` sees `target_px`), so in-flight fetches
  are kept at the same token and `DecodeHeld` payloads are kept and re-costed at the new decoded
  size — zero fetch cancels — while wrong-resolution decodes and pixels are dropped and re-admitted
  with fresh tokens (`CancelDecodes` + `RequestThumbnails`, no generation change, no
  `DecodeGeneration`).
- `TimelineViewport{visible, ring, target_px, clear_failed}` (live prune path on a measured layout):
  reconcile removed items and stale out-of-window entries against the updated timeline window
  **before** admitting new requests, preserving `Resting` activity (so an idle gallery at rest
  admits only visible tiles and never restarts ring prefetch) and clearing only still-**visible**
  `Failed` entries when `clear_failed` is set (ring `Failed` entries stay `Failed`), so failed
  tiles that leave the window are never re-requested and healthy requests are not churned; removed
  in-flight tiles cancel by (id, token) through `CancelThumbnails`/`CancelDecodes` with no generation bump,
  so retained tiles keep their fetches. `Retain{present, clear_failed}` only runs as the unmeasured-layout
  fallback when no measured viewport rows exist yet (before any tile entries are created).
- `Wake`: clear the armed timer and admit `Backoff` tiles whose `due` time has passed, without
  recomputing the window or needing a scroll.
- An `Absent` tile in the window waiting for capacity (because `MAX_PENDING` was full) is admitted
  automatically as completions free capacity, without needing to leave the viewport.
- A `Failed` tile in a static view is terminal while it stays in the window and is not polled again
  until a later scroll moves it out and back into the window (the web app drops the failed promise
  the same way), or a synced timeline reload (`clear_failed: true`) clears still-visible `Failed`
  entries (leaving ring `Failed` entries failed) so they retry at attempt 0 without a scroll.

**Admission** — one pass at the end of every `step`: walk the window in priority order (visible
first) and admit tiles that are Absent, `Deferred`, or Backoff with `due ≤ now`, while
`reserved + cost ≤ budget(activity)` and `#Requested < MAX_PENDING (256)` on `Engine`. On
`Source::Engine` the pass checks one worst-case 4 MiB payload of headroom once, then admits
every eligible tile until `MAX_PENDING`; it starts no gated fetch when
`retained_encoded + 4 MiB` would exceed `MAX_RETAINED_ENCODED_BYTES`, or while any `DecodeHeld`
payload waits for decoder capacity. That headroom can therefore seed several fetches in the
same pass: the check is pass-wide, not a per-fetch reservation. A `Deferred` tile is admitted as
soon as the gate opens. An initial fetch alone does not reserve encoded bytes (the payload size
arrives with `ThumbReady`), so a payload can still overflow; that overflow is the uncharged
`Deferred` above. Due `Backoff` refetches are not gated. Admission
reserves `cost` and emits one batched `RequestThumbnails` (or `Decode` on `Fixture`); tiles that do
not fit stay unadmitted and are admitted as completions free capacity. `DecodeHeld` tiles are
never admitted by this pass — only a decode outcome retries them. Within the same `Tiles::step`,
`ThumbFailed`, `Decoded Err`, overload/reject backoff (`Overloaded`, `RequestFailed`,
`DecodeRejected`) release their tile's byte reservation without changing the window, so `admit`
may start waiting work afterward; `DecodeFull` keeps its reservation in `DecodeHeld`; **admission
never evicts** existing entries—only a window change or timeline prune drops entries to free
space.

**Timer** — one tracker (`wake_armed`), emitting at most one `WakeAt(min due over Backoff tiles)`
carrying the deadline; none when no tile is in Backoff.

**Decode pool** — shares `ACTIVE_BYTES` (48 MiB) with the gallery and enforces a result limit ≥
`ACTIVE_BYTES` + headroom (`64 MiB`). This bounds queued/running/undrained work, not the painted
set: a viewport whose visible bytes exceed it (a very large or high-DPI window, #10) stages its
remaining decodes through `DecodeHeld` as results drain, so a visible tile is never dropped for
pool capacity. `submit` reserves `target_px² × 4` result bytes; `drain`,
dropping a stale generation, or `cancel((id, token))` for attempts whose tile left the window
releases them. A decode already running when `cancel` lands is discarded at completion — keyed
by its full `(id, generation, token)`, so a late decode can never paint a re-admitted tile
while the re-admission's own decode always delivers. Results can never exceed the pool's byte
limit. Every accepted job the gallery has not cancelled or superseded ends in exactly one
token-scoped outcome: `drain`'s `Decoded`, or `take_dropped`'s `Dropped{id, generation, token,
reason}`. Queued cancellations and undelivered results also report a `Dropped` so a held payload
can use the freed slot. The matching tile retires on its own token; a stale token changes no tile.
There is no anonymous freed counter. Each accepted job reserves one terminal-outcome slot at
admission, released only when the consumer takes its `Decoded`/`Dropped` (or a generation bump
supersedes it); queued + running + undelivered outcomes ≤ capacity, and outcomes are never
discarded just to admit more work. Repeated submit/cancel cycles therefore stop at `Full`
instead of growing the dropped list without bound. Direct users of the pool APIs must consume
both `drain` and `take_dropped`; `Services` is the only in-tree caller and collects both
streams. A caller that only drains results keeps cancelled/dropped slots reserved.
`submit` reports `TooLarge` for a job that can never fit the pool (encoded bytes above the
per-thumbnail limit or above the pool's whole encoded budget, or a result estimate above the
result budget), even on an empty queue; that is a permanent per-job rejection, not backpressure.

## Invariants (property-tested over random event sequences)

1. `reserved ≤ max(ACTIVE, visible_bytes)` always; after `Rest`, `reserved ≤ visible_bytes`. Tiles ≤
   `ENTRY_BUDGET`.
2. `#Requested ≤ MAX_PENDING`.
3. Every non-Absent tile is in the window.
4. No request for a tile already Requested or Decoding.
5. Between explicit resets (leaving the window, a target-size change redoing decodes, or a synced
   reload clearing a visible `Failed` entry with `clear_failed: true` to restart at attempt 0
   without leaving the window), a tile uses at most `MAX_ATTEMPTS` overload/reject retries; window
   changes never bump the generation, so retained tiles keep `attempt` unchanged and are never
   moved to `Failed` by a cancel; pool `Full` backpressure, retained-budget `Deferred` and
   truncation-deferred overloads also keep `attempt` unchanged. A job the pool can never fit
   (its encoded budget is below the payload even when empty) is a real `TooLarge` rejection and
   reaches `Failed`. A
   re-admission mints a fresh token and supersedes the orphaned attempt at the engine, so the
   orphan's late answer is ignored.
6. An answer with a stale `gen` (both older-than-current after a cancel and future) changes nothing.
   An answer with a stale attempt token leaves its tile unchanged, but the step still runs
   end-of-step admission, which can request a due `Backoff` tile.
7. A repeated identical active `Viewport` (with no `Backoff` tile whose `due` time has arrived
   and no `Deferred` tile) emits no Request or Decode; a `Deferred` tile legitimately starts its
   first fetch when the gate is open.
8. Quiescence: once all answers have arrived and no events come, every visible tile is Ready or
   Failed, no tile is in Backoff, `DecodeHeld` or `Deferred`, and `Wake` emits nothing (idle =
   zero work, zero frames). A held payload always has a pending pool slot or a queued capacity
   signal; its retry costs no engine fetch. A `Deferred` tile is promoted on the next admission
   with headroom; it arms no timer.
9. `retained_encoded_bytes ≤ MAX_RETAINED_ENCODED_BYTES` (32 MiB), counting every `Decoding`
   and `DecodeHeld` payload until its answer is applied. Retained bytes drop immediately when
   their tile leaves the window, is cleared, or is resized out; `reserved` counts held tiles
   exactly as `Decoding` tiles. `Deferred` reserves nothing.
