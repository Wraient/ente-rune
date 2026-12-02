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

Per layout, before any request:

- `cost = target_px² × 4` (decoder output is square at `target_px`, so exact at submit).
- `V` = visible tiles, `visible_bytes = V × cost`.
- `ring = min((ACTIVE − visible_bytes) / cost, ENTRY_BUDGET − V)` tiles (≥ 0), ordered by row
  distance, scroll direction first. `Resting` ⇒ ring = 0.
- `window = visible ∪ ring`.

Per-tile state (no entry = **Absent** = not requested in this window, nothing else):

| State | Reserves bytes | Meaning |
|---|---|---|
| `Requested { gen, attempt }` | yes | fetch in flight at the engine |
| `Decoding { gen, attempt }` | yes | job in the decode pool |
| `Backoff { attempt, due }` | no | waiting to retry |
| `Ready` | yes | pixels painted |
| `Failed` | no | terminal while the tile stays in the window |

Transitions (`step(model, now, event) -> Vec<Effect>`; `now` is passed in):

- `ThumbReady{id,gen}`: Requested → Decoding, emit `Decode`.
- `Decoded Ok` → Ready, emit `Paint`. `Decoded Err` or `ThumbFailed` → Failed (deterministic, no retry).
- `ThumbnailsOverloaded{ids}`, engine send failure, `DecodeRejected` (e.g. decoder unavailable): →
  `Backoff{attempt+1, due = now + 50 ms·2^attempt (cap 2 s)}`; after 5 attempts → Failed.
  `overflowed = true` ⇒ every `Requested` tile → Backoff.
- Pool `Full` (`SubmitError::Full`): → `Backoff{attempt, due = now + 50 ms·2^attempt (cap 2 s)}`
  without incrementing `attempt`, so transient decode-pool backpressure never moves a visible tile
  toward `Failed`. Pool `Stale` is ignored because a newer generation already superseded that job.
- `Viewport` / `Rest`: recompute the window; every tile outside it → Absent (free pixels,
  release reservation, late answers ignored by `gen`); emit `CancelThumbnails{ids}` for dropped
  `Requested` tiles and `CancelDecodes{ids}` for dropped `Decoding` tiles, with **no generation
  bump**: retained in-window tiles keep their `Requested`/`Decoding` state, generation and
  attempt, so a `Rest` that drops the prefetch ring — or a scroll reversal — never restarts
  visible tiles' in-flight fetches (issue #18). A `Viewport`/`Rest` that drops no in-flight
  tile emits no cancel at all.
  Only a `target_px` change (wrong-resolution bytes) or `Clear` bumps the generation (`gen+1`)
  with `CancelThumbnails{ids, gen+1}` + `DecodeGeneration(gen+1)`; every entry is dropped on
  that path so nothing is retained or re-requested under the new generation.
- `TimelineViewport{visible, ring, target_px, clear_failed}` (live prune path on a measured layout):
  reconcile removed items and stale out-of-window entries against the updated timeline window
  **before** admitting new requests, preserving `Resting` activity (so an idle gallery at rest
  admits only visible tiles and never restarts ring prefetch) and clearing only still-**visible**
  `Failed` entries when `clear_failed` is set (ring `Failed` entries stay `Failed`), so failed
  tiles that leave the window are never re-requested and healthy requests are not churned; removed
  in-flight tiles cancel by id through `CancelThumbnails`/`CancelDecodes` with no generation bump,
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
dropping a stale generation, or `cancel(ids)` for tiles that left the window releases them.
A decode already running when `cancel` lands is discarded at completion, so a late decode
can never paint a re-admitted tile. Results can never exceed the pool's byte limit.

## Invariants (property-tested over random event sequences)

1. `reserved ≤ max(ACTIVE, visible_bytes)` always; after `Rest`, `reserved ≤ visible_bytes`. Tiles ≤
   `ENTRY_BUDGET`.
2. `#Requested ≤ MAX_PENDING`.
3. Every non-Absent tile is in the window.
4. No request for a tile already Requested or Decoding.
5. Between explicit resets (leaving the window, a target-size change, or a synced reload clearing a
   visible `Failed` entry with `clear_failed: true` to restart at attempt 0 without leaving the
   window), a tile uses at most `MAX_ATTEMPTS` overload/reject retries; window changes never bump
   the generation, so retained tiles keep `attempt` unchanged and are never moved to `Failed` by a
   cancel; pool `Full` backpressure also keeps `attempt` unchanged.
6. An answer with a stale `gen` (both older-than-current after a cancel and future) changes nothing.
7. A repeated identical active `Viewport` (with no `Backoff` tile whose `due` time has arrived) emits
   no Request or Decode.
8. Quiescence: once all answers have arrived and no events come, every visible tile is Ready or
   Failed, no tile is in Backoff, and `Wake` emits nothing (idle = zero work, zero frames).
