//! Explicit thumbnail working-set state machine (docs/design/thumbnails.md).
//!
//! No entry in `entries` means Absent (not requested in this window). Admission never evicts:
//! only a window change (`Viewport`, `TimelineViewport`, `Rest`, `Retain` fallback, or `Clear`) frees space.

use std::collections::{HashMap, HashSet};

use ente_media::{DecodeError, Job, JobSource, MAX_ENCODED_BYTES, Rgba};
use rune::Pixels;

pub use crate::tile_events::{TileEffect, TileEvent, TileToken};

#[path = "tile_state.rs"]
mod state;
pub use state::{MAX_ATTEMPTS, MAX_BUDGET_DROPS, Tile, TileState};
use state::{MAX_RETAINED_ENCODED_BYTES, backoff_defer, backoff_or_fail, ids_to_drop, pixel_cost};

pub use ente_media::ACTIVE_BYTES;
pub const ENTRY_BUDGET: usize = 4096;
pub const MAX_PENDING: usize = 256;

#[path = "tiles_hold.rs"]
mod hold;

#[path = "tiles_reject.rs"]
mod reject;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// `--fixture N`: synthetic items and thumbnails, decoded locally.
    Fixture,
    /// The real library through `ente_sync::Engine`.
    Engine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Active,
    Resting,
}

#[derive(Clone, Copy)]
enum ViewportUpdate {
    Scroll,
    Timeline { clear_failed: bool },
}

pub struct Tiles {
    pub source: Source,
    pub activity: Activity,
    generation: u64,
    pub target_px: u32,
    pub cost: usize,
    pub visible_count: usize,
    pub visible_bytes: usize,
    pub window: Vec<i64>,
    pub visible: HashSet<i64>,
    entries: HashMap<i64, Tile>,
    reserved: usize,
    /// Encoded bytes retained by `Decoding` and `DecodeHeld` states. Kept separate from
    /// `reserved` (decoded-pixel cost) and bounded by [`MAX_RETAINED_ENCODED_BYTES`] (issue #17).
    retained_encoded: usize,
    pub peak_bytes: usize,
    wake_armed: Option<f64>,
    /// Next per-attempt token minted by `admit`; never reused while these tiles live, so a
    /// drop → re-admit can never share an identity with the dropped attempt.
    next_token: u64,
}

impl Tiles {
    pub fn new(source: Source) -> Self {
        Self {
            source,
            activity: Activity::Active,
            generation: 0,
            target_px: 0,
            cost: 0,
            visible_count: 0,
            visible_bytes: 0,
            window: Vec::new(),
            visible: HashSet::new(),
            entries: HashMap::new(),
            reserved: 0,
            retained_encoded: 0,
            peak_bytes: 0,
            wake_armed: None,
            next_token: 0,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn reserved(&self) -> usize {
        self.reserved
    }

    pub fn retained_encoded_bytes(&self) -> usize {
        self.retained_encoded
    }

    pub fn held_count(&self) -> usize {
        self.entries
            .values()
            .filter(|t| matches!(t.state, TileState::DecodeHeld { .. }))
            .count()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn get(&self, id: &i64) -> Option<&Tile> {
        self.entries.get(id)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&i64, &Tile)> {
        self.entries.iter()
    }

    pub fn ready_count(&self) -> usize {
        self.entries
            .values()
            .filter(|t| matches!(t.state, TileState::Ready { .. }))
            .count()
    }

    pub fn pending(&self) -> usize {
        self.window
            .iter()
            .filter(|id| {
                !matches!(
                    self.entries.get(id).map(|t| &t.state),
                    Some(TileState::Ready { .. } | TileState::Failed)
                )
            })
            .count()
    }

    pub fn next_wake(&self) -> Option<f64> {
        self.entries
            .values()
            .filter_map(|t| match &t.state {
                TileState::Backoff { due, .. } => Some(*due),
                _ => None,
            })
            .reduce(f64::min)
    }

    pub(crate) fn pending_wake(&mut self, now: f64) -> Option<f64> {
        let Some(due) = self.next_wake() else {
            self.wake_armed = None;
            return None;
        };
        let in_flight = match self.source {
            Source::Engine => self
                .entries
                .values()
                .any(|t| matches!(t.state, TileState::Requested { .. })),
            Source::Fixture => self
                .entries
                .values()
                .any(|t| matches!(t.state, TileState::Decoding { .. })),
        };
        if (due > now || !in_flight) && self.wake_armed != Some(due) {
            self.wake_armed = Some(due);
            Some(due)
        } else {
            None
        }
    }

    pub(crate) fn disarm_wake(&mut self) {
        self.wake_armed = None;
    }
    fn budget(&self) -> usize {
        match self.activity {
            Activity::Active => ACTIVE_BYTES.max(self.visible_bytes),
            Activity::Resting => self.visible_bytes,
        }
    }

    // New State/Event variants must be answered here explicitly, never by a wildcard.
    #[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
    pub fn step(&mut self, now: f64, event: TileEvent) -> Vec<TileEffect> {
        let mut fx = Vec::new();
        match event {
            TileEvent::Viewport {
                visible,
                ring,
                target_px,
            } => self.viewport(visible, ring, target_px, ViewportUpdate::Scroll, &mut fx),
            TileEvent::TimelineViewport {
                visible,
                ring,
                target_px,
                clear_failed,
            } => self.viewport(
                visible,
                ring,
                target_px,
                ViewportUpdate::Timeline { clear_failed },
                &mut fx,
            ),
            TileEvent::Rest => self.rest(&mut fx),
            TileEvent::Retain { present, clear_failed } => self.retain(&present, clear_failed, &mut fx),
            TileEvent::Wake => self.wake_armed = None,
            TileEvent::ThumbReady {
                id,
                generation,
                token,
                jpeg,
            } => {
                if generation != self.generation {
                    return fx;
                }
                self.thumb_ready(id, generation, token, jpeg, &mut fx);
            }
            TileEvent::ThumbFailed { id, generation, token } => {
                if generation != self.generation {
                    return fx;
                }
                self.thumb_failed(id, generation, token);
            }
            TileEvent::Decoded {
                id,
                generation,
                token,
                result,
            } => {
                if generation != self.generation {
                    return fx;
                }
                self.decoded(id, generation, token, result, &mut fx);
                // The answer freed one decode slot; give it to a payload held after `Full`
                // instead of letting a re-admission fetch it again (issue #17).
                self.retry_held(1, &mut fx);
            }
            TileEvent::Overloaded {
                generation,
                requests,
                overflowed,
                watermark,
            } => {
                if generation != self.generation {
                    return fx;
                }
                self.overloaded(generation, &requests, overflowed, watermark, now);
            }
            TileEvent::RequestFailed { generation, requests } => {
                if generation != self.generation {
                    return fx;
                }
                self.reject(generation, &requests, true, true, now);
            }
            TileEvent::DecodeRejected { generation, requests } => {
                if generation != self.generation {
                    return fx;
                }
                self.reject(generation, &requests, false, true, now);
            }
            TileEvent::DecodeFull { generation, requests } => {
                if generation != self.generation {
                    return fx;
                }
                self.decode_full(generation, &requests);
            }
            TileEvent::Dropped {
                id,
                generation,
                token,
                reason,
            } => self.dropped(id, generation, token, reason, &mut fx),
            TileEvent::Clear => {
                self.clear_all(&mut fx);
                return fx;
            }
        };
        self.admit(now, &mut fx);
        self.emit_timer(now, &mut fx);
        fx
    }

    fn viewport(
        &mut self,
        visible: Vec<i64>,
        ring: Vec<i64>,
        target_px: u32,
        update: ViewportUpdate,
        fx: &mut Vec<TileEffect>,
    ) {
        // Only user/layout Viewport wakes an idle gallery back into ring prefetch.
        if matches!(update, ViewportUpdate::Scroll) {
            self.activity = Activity::Active;
        }
        let clear_failed = matches!(update, ViewportUpdate::Timeline { clear_failed: true });
        let cost = pixel_cost(target_px);
        let mut seen = HashSet::new();
        let mut new_window = Vec::new();
        for id in visible {
            if new_window.len() >= ENTRY_BUDGET {
                break;
            }
            if seen.insert(id) {
                new_window.push(id);
            }
        }
        let visible_count = new_window.len();
        let visible_set = seen.clone();
        let visible_bytes = visible_count.saturating_mul(cost);
        let ring_cap = match self.activity {
            Activity::Active => {
                (ACTIVE_BYTES.saturating_sub(visible_bytes) / cost).min(ENTRY_BUDGET.saturating_sub(visible_count))
            }
            Activity::Resting => 0,
        };
        let mut ring_added = 0;
        for id in ring {
            if ring_added >= ring_cap {
                break;
            }
            if seen.insert(id) {
                new_window.push(id);
                ring_added += 1;
            }
        }

        let size_changed = self.target_px > 0 && target_px != self.target_px;
        if size_changed {
            // Fetched bytes are resolution-independent (`media::thumbnail` takes no size;
            // only `decode_cover` sees `target_px`), so in-flight fetches are kept and only
            // wrong-resolution decodes and pixels are redone — never a generation bump.
            self.resize_for_target_px(&seen, &visible_set, clear_failed, cost, fx);
        } else {
            let drop = ids_to_drop(&self.entries, &seen, &visible_set, clear_failed);
            self.remove_dropped(fx, &drop);
        }
        self.window = new_window;
        self.visible_count = visible_count;
        self.visible = visible_set;
        self.target_px = target_px;
        self.cost = cost;
        self.visible_bytes = visible_bytes;
    }

    fn rest(&mut self, fx: &mut Vec<TileEffect>) {
        self.activity = Activity::Resting;
        self.window.truncate(self.visible_count);
        let visible = &self.visible;
        let drop = ids_to_drop(&self.entries, visible, visible, false);
        self.remove_dropped(fx, &drop);
    }

    /// Prunes entries after a timeline update when layout is unmeasured (no measured viewport yet).
    fn retain(&mut self, present: &HashSet<i64>, clear_failed: bool, fx: &mut Vec<TileEffect>) {
        self.window.retain(|id| present.contains(id));
        self.visible.retain(|id| present.contains(id));
        self.visible_count = self.visible.len();
        self.visible_bytes = self.visible_count.saturating_mul(self.cost);
        let visible = &self.visible;
        let drop = ids_to_drop(&self.entries, present, visible, clear_failed);
        self.remove_dropped(fx, &drop);
    }

    /// Removes `drop` entries: frees bytes and cancels in-flight drops by per-attempt token.
    /// The generation is untouched so retained tiles keep fetch and attempt (issue #18);
    /// window cancellations are never counted as failures, and a stale token's late answer
    /// for a re-admitted tile is ignored by [`Tiles::thumb_ready`] and friends.
    fn remove_dropped(&mut self, fx: &mut Vec<TileEffect>, drop: &[i64]) {
        let generation = self.generation;
        let source = self.source;
        let mut engine = Vec::new();
        let mut decodes = Vec::new();
        let mut freed = 0usize;
        for id in drop {
            if let Some(tile) = self.entries.remove(id) {
                freed += tile.state.reserved_bytes();
                match tile.state {
                    TileState::Requested { token, .. } => engine.push(TileToken { id: *id, token }),
                    TileState::Decoding { token, source, .. } => {
                        self.retained_encoded -= source.encoded_bytes();
                        decodes.push(TileToken { id: *id, token });
                    }
                    TileState::DecodeHeld { source, .. } => self.retained_encoded -= source.encoded_bytes(),
                    TileState::Ready { .. }
                    | TileState::Deferred { .. }
                    | TileState::Backoff { .. }
                    | TileState::Failed => {}
                }
            }
        }
        self.reserved -= freed;
        if !engine.is_empty() && source == Source::Engine {
            fx.push(TileEffect::CancelThumbnails {
                requests: engine,
                generation,
            });
        }
        if !decodes.is_empty() {
            fx.push(TileEffect::CancelDecodes { requests: decodes });
        }
    }

    /// Resolution changed: keep in-flight fetches (their bytes are resolution-independent),
    /// keep `DecodeHeld` payloads and re-cost them (only the decode target changes), drop
    /// wrong-resolution decodes and pixels for re-admission, keep `Backoff`, and drop entries
    /// outside the new window with their cancels. A synced reload that also changes size
    /// (`clear_failed`) retries still-visible `Failed` tiles like the same-size path; ring
    /// `Failed` entries stay `Failed`. No generation bump: every answer stays keyed by its
    /// attempt token. Dropped `Decoding`/`Ready` tiles come back through `admit` in the same
    /// step with fresh tokens; kept `Requested` and `DecodeHeld` tiles are never re-requested,
    /// so a resize cancels no fetch for them.
    fn resize_for_target_px(
        &mut self,
        keep: &HashSet<i64>,
        visible: &HashSet<i64>,
        clear_failed: bool,
        cost: usize,
        fx: &mut Vec<TileEffect>,
    ) {
        let generation = self.generation;
        let source = self.source;
        let mut engine = Vec::new();
        let mut decodes = Vec::new();
        let mut held_dropped = 0usize;
        self.entries.retain(|id, tile| {
            if !keep.contains(id) {
                match &tile.state {
                    TileState::Requested { token, .. } => engine.push(TileToken { id: *id, token: *token }),
                    TileState::Decoding { token, source, .. } => {
                        held_dropped += source.encoded_bytes();
                        decodes.push(TileToken { id: *id, token: *token });
                    }
                    TileState::DecodeHeld { source, .. } => held_dropped += source.encoded_bytes(),
                    TileState::Ready { .. }
                    | TileState::Deferred { .. }
                    | TileState::Backoff { .. }
                    | TileState::Failed => {}
                }
                return false;
            }
            match &tile.state {
                TileState::Requested { token, attempt, .. } => {
                    tile.state = TileState::Requested {
                        generation,
                        token: *token,
                        attempt: *attempt,
                        bytes: cost,
                    };
                    true
                }
                TileState::Decoding { token, source, .. } => {
                    held_dropped += source.encoded_bytes();
                    decodes.push(TileToken { id: *id, token: *token });
                    false
                }
                TileState::DecodeHeld {
                    generation: held_generation,
                    token,
                    attempt,
                    source,
                    ..
                } => {
                    // The payload is resolution-independent; only the decode target changed.
                    tile.state = TileState::DecodeHeld {
                        generation: *held_generation,
                        token: *token,
                        attempt: *attempt,
                        bytes: cost,
                        source: source.clone(),
                    };
                    true
                }
                TileState::Ready { .. } => false,
                TileState::Failed if clear_failed && visible.contains(id) => false,
                TileState::Deferred { .. } | TileState::Backoff { .. } | TileState::Failed => true,
            }
        });
        self.retained_encoded -= held_dropped;
        self.reserved = self.entries.values().map(|t| t.state.reserved_bytes()).sum();
        // Re-costing retained fetches can raise the total without admitting anything, so the
        // high-water mark moves here too (never down: a smaller target keeps the old peak).
        self.peak_bytes = self.peak_bytes.max(self.reserved);
        if !engine.is_empty() && source == Source::Engine {
            fx.push(TileEffect::CancelThumbnails {
                requests: engine,
                generation,
            });
        }
        if !decodes.is_empty() {
            fx.push(TileEffect::CancelDecodes { requests: decodes });
        }
    }

    fn clear_all(&mut self, fx: &mut Vec<TileEffect>) {
        self.window.clear();
        self.visible.clear();
        self.visible_count = 0;
        self.visible_bytes = 0;
        self.wake_armed = None;
        self.reset_for_bump(fx);
    }

    /// Everything cleared: every entry is dropped, the generation always bumps, and the
    /// new generation is always fenced at the engine and the pool — even with no live
    /// entries. A dropped same-generation cancel can leave queued/running engine work the
    /// gallery no longer names, and only a newer generation aborts it at the scheduler
    /// (its late answers are dropped at drain) and retires its pool jobs.
    fn reset_for_bump(&mut self, fx: &mut Vec<TileEffect>) {
        let mut dropped = Vec::new();
        for (id, tile) in self.entries.drain() {
            if let TileState::Requested { token, .. } = tile.state {
                dropped.push(TileToken { id, token });
            }
        }
        self.reserved = 0;
        self.retained_encoded = 0;
        self.generation += 1;
        if self.source == Source::Engine {
            // Possibly empty: an empty cancel at the new generation still aborts
            // stale-generation orphans at the scheduler and fences their answers.
            fx.push(TileEffect::CancelThumbnails {
                requests: dropped,
                generation: self.generation,
            });
        }
        fx.push(TileEffect::DecodeGeneration(self.generation));
    }

    /// A fetch answer is accepted only for the attempt that is still `Requested`: same
    /// generation *and* same token. A stale token's answer (drop → re-admit, or an
    /// overload-moved tile) changes nothing instead of failing the new attempt.
    fn thumb_ready(&mut self, id: i64, generation: u64, token: u64, jpeg: Vec<u8>, fx: &mut Vec<TileEffect>) {
        let Some(tile) = self.entries.get_mut(&id) else { return };
        let Some((attempt, bytes)) = (match &tile.state {
            TileState::Requested {
                generation: g,
                token: t,
                attempt,
                bytes,
            } if *g == generation && *t == token => Some((*attempt, *bytes)),
            TileState::Requested { .. }
            | TileState::DecodeHeld { .. }
            | TileState::Decoding { .. }
            | TileState::Deferred { .. }
            | TileState::Backoff { .. }
            | TileState::Ready { .. }
            | TileState::Failed => None,
        }) else {
            return;
        };
        if jpeg.len() > MAX_ENCODED_BYTES {
            // The pool refuses this as `TooLarge` and the tile fails; failing it here avoids
            // retaining bytes past the per-thumbnail cap.
            self.reserved -= bytes;
            tile.state = TileState::Failed;
            return;
        }
        if self.retained_encoded + jpeg.len() > MAX_RETAINED_ENCODED_BYTES {
            // The admission gate starts no new fetch without a worst-case payload of headroom,
            // so this only happens for a fetch admitted before the headroom closed. Memory
            // backpressure is not a fetch/decode rejection: drop the bytes and wait for the
            // gate to reopen, without a timer and without spending an attempt.
            self.reserved -= bytes;
            tile.state = TileState::Deferred { attempt };
            return;
        }
        self.retained_encoded += jpeg.len();
        let source = JobSource::from(jpeg);
        tile.state = TileState::Decoding {
            generation,
            token,
            attempt,
            bytes,
            source: source.clone(),
        };
        fx.push(TileEffect::Decode(Job {
            id,
            generation,
            token,
            target_px: self.target_px.max(1),
            source,
        }));
    }

    fn thumb_failed(&mut self, id: i64, generation: u64, token: u64) {
        let Some(tile) = self.entries.get_mut(&id) else { return };
        let Some(bytes) = (match &tile.state {
            TileState::Requested {
                generation: g,
                token: t,
                bytes,
                ..
            } if *g == generation && *t == token => Some(*bytes),
            TileState::Requested { .. }
            | TileState::DecodeHeld { .. }
            | TileState::Decoding { .. }
            | TileState::Deferred { .. }
            | TileState::Backoff { .. }
            | TileState::Ready { .. }
            | TileState::Failed => None,
        }) else {
            return;
        };
        self.reserved -= bytes;
        tile.state = TileState::Failed;
    }

    fn decoded(
        &mut self,
        id: i64,
        generation: u64,
        token: u64,
        result: Result<Rgba, DecodeError>,
        fx: &mut Vec<TileEffect>,
    ) {
        let Some(tile) = self.entries.get_mut(&id) else { return };
        let Some((bytes, encoded)) = (match &tile.state {
            TileState::Decoding {
                generation: g,
                token: t,
                bytes,
                source,
                ..
            } if *g == generation && *t == token => Some((*bytes, source.encoded_bytes())),
            TileState::Requested { .. }
            | TileState::DecodeHeld { .. }
            | TileState::Decoding { .. }
            | TileState::Deferred { .. }
            | TileState::Backoff { .. }
            | TileState::Ready { .. }
            | TileState::Failed => None,
        }) else {
            return;
        };
        self.retained_encoded -= encoded;
        match result {
            Ok(image) => {
                tile.budget_drops = 0;
                tile.state = TileState::Ready { bytes };
                fx.push(TileEffect::Paint {
                    pixels: tile.pixels.clone(),
                    image,
                });
            }
            Err(_) => {
                self.reserved -= bytes;
                tile.state = TileState::Failed;
            }
        }
    }

    /// True while no new Engine fetch may start: the next worst-case payload would exceed the
    /// retained budget, or a held payload is waiting for decoder capacity (its no-fetch retry
    /// must win over new upstream work). Due `Backoff` refetches are not gated; an answer that
    /// still does not fit becomes an uncharged `Deferred`.
    fn fetch_gate_closed(&self) -> bool {
        self.retained_encoded + MAX_ENCODED_BYTES > MAX_RETAINED_ENCODED_BYTES
            || self
                .entries
                .values()
                .any(|t| matches!(t.state, TileState::DecodeHeld { .. }))
    }

    fn admit(&mut self, now: f64, fx: &mut Vec<TileEffect>) {
        if self.cost == 0 || self.window.is_empty() {
            return;
        }
        let budget = self.budget();
        let mut pending_engine = self
            .entries
            .values()
            .filter(|t| matches!(t.state, TileState::Requested { .. }))
            .count();
        let mut fetch_ids = Vec::new();
        let mut created = false;
        // One pass can start several fetches on the same headroom (up to `MAX_PENDING`):
        // this is a pass-wide memory check, not a per-fetch reservation; overflow is Deferred.
        let gate_closed = self.source == Source::Engine && self.fetch_gate_closed();
        // Retained in-flight tiles keep state, generation, token and attempt; Absent, Deferred
        // and due Backoff tiles are admitted with a fresh token, and tiles that do not fit
        // stay unadmitted until completions free capacity (issue #18). `DecodeHeld` payloads
        // are not re-admitted here: only a decode outcome retries them (issue #17).
        for &id in &self.window {
            let (attempt, gated) = match self.entries.get(&id).map(|t| &t.state) {
                None => (0, true),
                Some(TileState::Deferred { attempt }) => (*attempt, true),
                Some(TileState::Backoff { attempt, due }) if now >= *due => (*attempt, false),
                Some(
                    TileState::Requested { .. }
                    | TileState::DecodeHeld { .. }
                    | TileState::Decoding { .. }
                    | TileState::Backoff { .. }
                    | TileState::Ready { .. }
                    | TileState::Failed,
                ) => continue,
            };
            if gated && gate_closed {
                continue;
            }
            if self.reserved + self.cost > budget {
                continue;
            }
            if self.source == Source::Engine && pending_engine >= MAX_PENDING {
                break;
            }
            let token = self.next_token;
            self.next_token += 1;
            let state = match self.source {
                Source::Engine => {
                    pending_engine += 1;
                    fetch_ids.push(TileToken { id, token });
                    TileState::Requested {
                        generation: self.generation,
                        token,
                        attempt,
                        bytes: self.cost,
                    }
                }
                Source::Fixture => {
                    let source = JobSource::Synthetic { seed: id as u64 };
                    fx.push(TileEffect::Decode(Job {
                        id,
                        generation: self.generation,
                        token,
                        target_px: self.target_px,
                        source: source.clone(),
                    }));
                    TileState::Decoding {
                        generation: self.generation,
                        token,
                        attempt,
                        bytes: self.cost,
                        source,
                    }
                }
            };
            self.reserved += self.cost;
            self.peak_bytes = self.peak_bytes.max(self.reserved);
            if let Some(tile) = self.entries.get_mut(&id) {
                tile.state = state;
            } else {
                self.entries.insert(
                    id,
                    Tile {
                        pixels: Pixels::new(),
                        state,
                        budget_drops: 0,
                    },
                );
                created = true;
            }
        }
        if !fetch_ids.is_empty() {
            fx.push(TileEffect::RequestThumbnails {
                requests: fetch_ids,
                generation: self.generation,
            });
        }
        if created {
            fx.push(TileEffect::Rebuild);
        }
    }

    fn emit_timer(&mut self, now: f64, fx: &mut Vec<TileEffect>) {
        if let Some(due) = self.pending_wake(now) {
            fx.push(TileEffect::WakeAt(due));
        }
    }
}

#[cfg(test)]
#[path = "tiles_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tiles_cancel_tests.rs"]
mod cancel_tests;

#[cfg(test)]
#[path = "tiles_token_tests.rs"]
mod token_tests;

#[cfg(test)]
#[path = "tiles_hold_tests.rs"]
mod hold_tests;

#[cfg(test)]
#[path = "tiles_drop_tests.rs"]
mod drop_tests;

#[cfg(test)]
#[path = "tiles_overload_tests.rs"]
mod overload_tests;
