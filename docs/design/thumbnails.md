# Gallery thumbnail loading

Design for `features/ente-feature-gallery` thumbnail loading and `crates/ente-media` decode
admission. It replaces the earlier set-and-flag design, whose overlapping `wanted`/protected/evicted
sets, soft budgets and global retry timer kept producing review findings (PR #4 design review,
2026-12-01).

## Product rule

- Visible tiles always decode at the sharp size (tile pt × scale, rounded up to 64 px). Their memory
  is bounded by the window's pixel area, not by a constant.
- `ACTIVE = 48 MiB` covers visible + prefetch ring while scrolling. At rest the ring is dropped and
  only visible tiles stay (`IDLE` = visible cost). The Electron app keeps every thumbnail as a
  session-long `blob:` URL; we keep only what is on screen.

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
- `ThumbnailsOverloaded{ids}`, engine send failure, pool `Full`/`Stale`: → `Backoff{attempt+1,
  due = now + 50 ms·2^attempt (cap 2 s)}`; after 5 attempts → Failed. `overflowed = true` ⇒ every
  `Requested` tile → Backoff.
- `Viewport` / `Rest` / `Wake`: recompute the window; every tile outside it → Absent (free pixels,
  release reservation, late answers ignored by `gen`); emit `CancelThumbnails(gen+1)` if in-flight
  tiles left.
- A Failed or Absent tile is retried only when a later scroll brings it back into the window (the
  web app drops the failed promise the same way).

**Admission** — one pass at the end of every `step`: walk the window in priority order (visible
first) and admit tiles that are Absent, or Backoff with `due ≤ now`, while
`reserved + cost ≤ budget(activity)` and `#Requested < MAX_PENDING (256)`. Admission reserves `cost`
and emits one batched `RequestThumbnails`. **Admission never evicts**; only a window change frees
space.

**Timer** — at most one `WakeAt(min due over Backoff tiles)`; none when no tile is in Backoff.

**Decode pool** — `submit` reserves `target_px² × 4` result bytes; `drain` or dropping a stale
generation releases them. Results can never exceed the pool's byte limit.

## Invariants (property-tested over random event sequences)

1. `reserved ≤ ACTIVE` always; after `Rest`, `reserved ≤ visible_bytes`. Tiles ≤ `ENTRY_BUDGET`.
2. `#Requested ≤ MAX_PENDING`.
3. Every non-Absent tile is in the window.
4. No request for a tile already Requested or Decoding.
5. A tile is requested at most `MAX_ATTEMPTS + 1` times per stay in the window.
6. An answer with a stale `gen` changes nothing.
7. A repeated identical `Viewport` emits no Request or Decode.
8. Quiescence: once all answers have arrived and no events come, every visible tile is Ready or
   Failed, no tile is in Backoff, and `Wake` emits nothing (idle = zero work, zero frames).
