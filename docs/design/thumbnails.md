# Gallery thumbnail loading

Design for `features/ente-feature-gallery` thumbnail loading and `crates/ente-media` decode
admission. It replaces the earlier set-and-flag design, whose overlapping `wanted`/protected/evicted
sets, soft budgets and global retry timer kept producing review findings (PR #4 design review,
2026-12-01).

## Product rule

- Visible tiles always decode at the sharp size (tile pt × scale, rounded up to 64 px). Their memory
  is bounded by the window's pixel area, not by a constant.
- `ACTIVE = 48 MiB` is the active budget when the visible tiles fit (`visible_bytes ≤ 48 MiB`): it
  covers visible + prefetch ring while scrolling. If visible tiles alone exceed `48 MiB`, the
  budget grows to `visible_bytes` and no ring tiles are admitted (`ring = 0`). At rest the ring is
  dropped and only visible tiles stay (`budget = visible_bytes`), whether that is below or above
  `48 MiB` or `PLAN D6`'s initial `24 MiB` idle sketch (which this rule supersedes so visible tiles
  never drop below sharp resolution). The Electron app keeps every thumbnail as a session-long
  `blob:` URL; we keep only what is on screen.

## Model

`enum Activity { Active, Resting }` — explicit; never inferred from the cache budget.

Timeline tombstones (removed entries kept for a `FilesRestored`) are metadata outside these
pixel budgets: at most `TOMBSTONE_BUDGET = 4096` `Item`s (~96 KiB) per tile generation, reserving
no pixels and admitting no tiles (`machine.rs`). They are cleared on `SyncDone`, a completed
reload, a generation change or sign-out.

Per layout, before any request:

- `cost = target_px² × 4` (decoder output is square at `target_px`, so exact at submit).
- `V` = visible tiles, `visible_bytes = V × cost`.
- `ring = min((ACTIVE − visible_bytes) / cost, ENTRY_BUDGET − V)` tiles (≥ 0), ordered by row
  distance, scroll direction first. `Resting` ⇒ ring = 0.
- `window = visible ∪ ring`.

Per-tile state (no entry = **Absent** = not requested in this window, nothing else):

| State | Reserves bytes | Meaning |
|---|---|---|
| `Requested { gen, token, attempt }` | yes | fetch in flight at the engine, keyed by attempt token |
| `Decoding { gen, token, attempt }` | yes | job in the decode pool, keyed by attempt token |
| `Backoff { attempt, due }` | no | waiting to retry |
| `Ready` | yes | pixels painted |
| `Failed` | no | terminal while the tile stays in the window |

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
    Any other state, or any generation/token mismatch, is ignored.
  - `ThumbFailed{id,gen,token}`: only `Requested{gen,token}` → `Failed`. Anything else is
    ignored — a stale token's failure never touches the replacement attempt.
  - `Decoded{id,gen,token,Ok}`: only `Decoding{gen,token}` → `Ready` + `Paint`. Otherwise ignored.
  - `Decoded{id,gen,token,Err}`: only `Decoding{gen,token}` → `Failed`. Otherwise ignored.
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
- Pool `Full` (`SubmitError::Full`): → `Backoff{attempt, due = now + 50 ms·2^attempt (cap 2 s)}`
  without incrementing `attempt`, so transient decode-pool backpressure never moves a visible tile
  toward `Failed`. Pool `Stale` is ignored because a newer generation already superseded that job.
- `Viewport` / `Rest`: recompute the window; every tile outside it → Absent (free pixels,
  release reservation, late answers ignored by `gen` + token); emit
  `CancelThumbnails{requests}` for dropped `Requested` tiles and `CancelDecodes{requests}` for
  dropped `Decoding` tiles, with **no generation bump**: retained in-window tiles keep their
  `Requested`/`Decoding` state, generation, token and attempt, so a `Rest` that drops the
  prefetch ring — or a scroll reversal — never restarts visible tiles' in-flight fetches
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
  are kept at the same token — zero fetch cancels — while wrong-resolution decodes and pixels are
  dropped and re-admitted with fresh tokens (`CancelDecodes` + `RequestThumbnails`, no generation
  change, no `DecodeGeneration`).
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
first) and admit tiles that are Absent, or Backoff with `due ≤ now`, while
`reserved + cost ≤ budget(activity)` and `#Requested < MAX_PENDING (256)` on `Engine`. Admission
reserves `cost` and emits one batched `RequestThumbnails` (or `Decode` on `Fixture`); tiles that do
not fit stay Absent and are admitted as completions free capacity. Within the same `Tiles::step`,
`ThumbFailed`, `Decoded Err`, overload/reject backoff (`Overloaded`, `RequestFailed`,
`DecodeRejected`), and `DecodeFull` release their tile's byte reservation without changing the
window, so `admit` may start waiting work afterward; **admission never evicts** existing entries—only
a window change or timeline prune drops entries to free space.

**Timer** — one tracker (`wake_armed`), emitting at most one `WakeAt(min due over Backoff tiles)`
carrying the deadline; none when no tile is in Backoff.

**Decode pool** — shares `ACTIVE_BYTES` (48 MiB) with the gallery and enforces a result limit ≥
`ACTIVE_BYTES` + headroom (`64 MiB`). `submit` reserves `target_px² × 4` result bytes; `drain`,
dropping a stale generation, or `cancel((id, token))` for attempts whose tile left the window
releases them. A decode already running when `cancel` lands is discarded at completion — keyed
by its full `(id, generation, token)`, so a late decode can never paint a re-admitted tile
while the re-admission's own decode always delivers. Results can never exceed the pool's byte
limit.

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
   moved to `Failed` by a cancel; pool `Full` backpressure and truncation-deferred overloads also
   keep `attempt` unchanged. A
   re-admission mints a fresh token and supersedes the orphaned attempt at the engine, so the
   orphan's late answer is ignored.
6. An answer with a stale `gen` (both older-than-current after a cancel and future) changes nothing.
   An answer with a stale attempt token leaves its tile unchanged, but the step still runs
   end-of-step admission, which can request a due `Backoff` tile.
7. A repeated identical active `Viewport` (with no `Backoff` tile whose `due` time has arrived) emits
   no Request or Decode.
8. Quiescence: once all answers have arrived and no events come, every visible tile is Ready or
   Failed, no tile is in Backoff, and `Wake` emits nothing (idle = zero work, zero frames).
