//! Explicit thumbnail working-set state machine (docs/design/thumbnails.md).
//!
//! No entry in `entries` means Absent (not requested in this window). Admission never evicts:
//! only a window change (`Viewport`, `Rest`, `Retain`, or `Clear`) frees space.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use ente_media::{DecodeError, Job, JobSource, Rgba};
use rune::Pixels;

use crate::Item;
use crate::layout::Row;

pub const ACTIVE_BYTES: usize = 48 * 1024 * 1024;
pub const ENTRY_BUDGET: usize = 4096;
pub const MAX_PENDING: usize = 256;
pub const MAX_ATTEMPTS: u8 = 5;
/// Admission headroom below `DecodePool`'s 24 MiB result limit so up to two in-flight
/// cancelled jobs cannot trigger spurious `SubmitError::Full` rejections on a generation jump.
const POOL_RESULT_BYTES: usize = 16 * 1024 * 1024;
const BACKOFF_BASE_SECS: f64 = 0.050;
const BACKOFF_CAP_SECS: f64 = 2.0;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollDir {
    Down,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TileState {
    Requested { generation: u64, attempt: u8, bytes: usize },
    Decoding { generation: u64, attempt: u8, bytes: usize },
    Backoff { attempt: u8, due: f64 },
    Ready { bytes: usize },
    Failed,
}

impl TileState {
    pub fn reserved_bytes(self) -> usize {
        match self {
            TileState::Requested { bytes, .. } | TileState::Decoding { bytes, .. } | TileState::Ready { bytes } => {
                bytes
            }
            TileState::Backoff { .. } | TileState::Failed => 0,
        }
    }

    fn in_flight(self) -> bool {
        matches!(self, TileState::Requested { .. } | TileState::Decoding { .. })
    }
}

pub struct Tile {
    pub pixels: Pixels,
    pub state: TileState,
}

#[derive(Debug)]
pub enum TileEvent {
    Viewport {
        visible: Vec<i64>,
        ring: Vec<i64>,
        target_px: u32,
    },
    Rest,
    Wake,
    ThumbReady {
        id: i64,
        generation: u64,
        jpeg: Vec<u8>,
    },
    ThumbFailed {
        id: i64,
        generation: u64,
    },
    Decoded {
        id: i64,
        generation: u64,
        result: Result<Rgba, DecodeError>,
    },
    Overloaded {
        generation: u64,
        ids: Vec<i64>,
        overflowed: bool,
    },
    RequestFailed {
        generation: u64,
        ids: Vec<i64>,
    },
    DecodeRejected {
        generation: u64,
        ids: Vec<i64>,
    },
    Retain {
        present: HashSet<i64>,
        clear_failed: bool,
    },
    Clear,
}

#[derive(Debug)]
pub enum TileEffect {
    RequestThumbnails { ids: Vec<i64>, generation: u64 },
    CancelThumbnails { generation: u64 },
    Decode(Job),
    DecodeGeneration(u64),
    Paint { pixels: Pixels, image: Rgba },
    WakeAt(f64),
    Rebuild,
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
    pub peak_bytes: usize,
    wake_armed: Option<f64>,
}

/// Ordered `(visible, ring)` item id lists from layout rows: visible top-to-bottom, then
/// outside rows by row distance with `dir` first at each step, stopping once the active byte
/// and entry budgets for `target_px` are filled.
pub fn candidates(
    rows: &[Row],
    items: &[Item],
    visible: &Range<usize>,
    dir: ScrollDir,
    target_px: u32,
) -> (Vec<i64>, Vec<i64>) {
    let vis = visible.start.min(rows.len())..visible.end.min(rows.len());
    let vis_ids: Vec<i64> = vis.clone().flat_map(|r| rows[r].items()).map(|i| items[i].id).collect();
    let cost = pixel_cost(target_px);
    let visible_count = vis_ids.len().min(ENTRY_BUDGET);
    let visible_bytes = visible_count.saturating_mul(cost);
    let ring_cap = (ACTIVE_BYTES.saturating_sub(visible_bytes) / cost).min(ENTRY_BUDGET.saturating_sub(visible_count));
    let mut ring = Vec::with_capacity(ring_cap);
    for d in 1..=rows.len() {
        if ring.len() >= ring_cap {
            break;
        }
        let above = vis.start.checked_sub(d);
        let below = vis.end.checked_add(d - 1).filter(|&r| r < rows.len());
        if above.is_none() && below.is_none() {
            break;
        }
        let pair = match dir {
            ScrollDir::Down => [below, above],
            ScrollDir::Up => [above, below],
        };
        for row in pair.into_iter().flatten() {
            ring.extend(rows[row].items().map(|i| items[i].id));
        }
    }
    (vis_ids, ring)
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
            peak_bytes: 0,
            wake_armed: None,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn reserved(&self) -> usize {
        self.reserved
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
                    self.entries.get(id).map(|t| t.state),
                    Some(TileState::Ready { .. } | TileState::Failed)
                )
            })
            .count()
    }

    pub fn next_wake(&self) -> Option<f64> {
        self.entries
            .values()
            .filter_map(|t| match t.state {
                TileState::Backoff { due, .. } => Some(due),
                _ => None,
            })
            .reduce(f64::min)
    }

    fn budget(&self) -> usize {
        match self.activity {
            Activity::Active => ACTIVE_BYTES.max(self.visible_bytes),
            Activity::Resting => self.visible_bytes,
        }
    }

    pub fn step(&mut self, now: f64, event: TileEvent) -> Vec<TileEffect> {
        let mut fx = Vec::new();
        let mut requeue = match event {
            TileEvent::Viewport {
                visible,
                ring,
                target_px,
            } => self.viewport(visible, ring, target_px, &mut fx),
            TileEvent::Rest => self.rest(&mut fx),
            TileEvent::Retain { present, clear_failed } => self.retain(&present, clear_failed, &mut fx),
            TileEvent::Wake => {
                self.wake_armed = None;
                HashMap::new()
            }
            TileEvent::ThumbReady { id, generation, jpeg } => {
                if generation != self.generation {
                    return fx;
                }
                self.thumb_ready(id, generation, jpeg, &mut fx);
                HashMap::new()
            }
            TileEvent::ThumbFailed { id, generation } => {
                if generation != self.generation {
                    return fx;
                }
                self.thumb_failed(id, generation);
                HashMap::new()
            }
            TileEvent::Decoded { id, generation, result } => {
                if generation != self.generation {
                    return fx;
                }
                self.decoded(id, generation, result, &mut fx);
                HashMap::new()
            }
            TileEvent::Overloaded {
                generation,
                ids,
                overflowed,
            } => {
                if generation != self.generation {
                    return fx;
                }
                self.overloaded(generation, &ids, overflowed, now);
                HashMap::new()
            }
            TileEvent::RequestFailed { generation, ids } => {
                if generation != self.generation {
                    return fx;
                }
                self.reject(generation, &ids, true, now);
                HashMap::new()
            }
            TileEvent::DecodeRejected { generation, ids } => {
                if generation != self.generation {
                    return fx;
                }
                self.reject(generation, &ids, false, now);
                HashMap::new()
            }
            TileEvent::Clear => {
                self.clear_all(&mut fx);
                return fx;
            }
        };
        self.admit(now, &mut requeue, &mut fx);
        self.emit_timer(now, &mut fx);
        fx
    }

    fn viewport(
        &mut self,
        visible: Vec<i64>,
        ring: Vec<i64>,
        target_px: u32,
        fx: &mut Vec<TileEffect>,
    ) -> HashMap<i64, Tile> {
        self.activity = Activity::Active;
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
        let ring_cap =
            (ACTIVE_BYTES.saturating_sub(visible_bytes) / cost).min(ENTRY_BUDGET.saturating_sub(visible_count));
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

        let mut in_flight_left = false;
        if self.target_px > 0 && target_px != self.target_px {
            for tile in self.entries.drain().map(|(_, t)| t) {
                in_flight_left |= tile.state.in_flight();
            }
            self.reserved = 0;
        } else {
            self.entries.retain(|id, tile| {
                let keep = seen.contains(id);
                if !keep {
                    self.reserved -= tile.state.reserved_bytes();
                    in_flight_left |= tile.state.in_flight();
                }
                keep
            });
        }
        self.window = new_window;
        self.visible_count = visible_count;
        self.visible = visible_set;
        self.target_px = target_px;
        self.cost = cost;
        self.visible_bytes = visible_bytes;
        if in_flight_left {
            self.cancel_in_flight(fx)
        } else {
            HashMap::new()
        }
    }

    fn rest(&mut self, fx: &mut Vec<TileEffect>) -> HashMap<i64, Tile> {
        self.activity = Activity::Resting;
        self.window.truncate(self.visible_count);
        let mut in_flight_left = false;
        let visible = &self.visible;
        self.entries.retain(|id, tile| {
            let keep = visible.contains(id);
            if !keep {
                self.reserved -= tile.state.reserved_bytes();
                in_flight_left |= tile.state.in_flight();
            }
            keep
        });
        if in_flight_left {
            self.cancel_in_flight(fx)
        } else {
            HashMap::new()
        }
    }

    fn retain(&mut self, present: &HashSet<i64>, clear_failed: bool, fx: &mut Vec<TileEffect>) -> HashMap<i64, Tile> {
        self.window.retain(|id| present.contains(id));
        self.visible.retain(|id| present.contains(id));
        self.visible_count = self.visible.len();
        self.visible_bytes = self.visible_count.saturating_mul(self.cost);
        let mut in_flight_left = false;
        self.entries.retain(|id, tile| {
            let keep = present.contains(id) && !(clear_failed && tile.state == TileState::Failed);
            if !keep {
                self.reserved -= tile.state.reserved_bytes();
                in_flight_left |= tile.state.in_flight();
            }
            keep
        });
        if in_flight_left {
            self.cancel_in_flight(fx)
        } else {
            HashMap::new()
        }
    }

    fn cancel_in_flight(&mut self, fx: &mut Vec<TileEffect>) -> HashMap<i64, Tile> {
        self.generation += 1;
        if self.source == Source::Engine {
            fx.push(TileEffect::CancelThumbnails {
                generation: self.generation,
            });
        }
        fx.push(TileEffect::DecodeGeneration(self.generation));
        let generation = self.generation;
        let cancelled_ids: Vec<i64> = self
            .entries
            .iter()
            .filter_map(|(&id, tile)| match tile.state {
                TileState::Requested { generation: g, .. } | TileState::Decoding { generation: g, .. }
                    if g < generation =>
                {
                    Some(id)
                }
                _ => None,
            })
            .collect();
        let mut requeue = HashMap::with_capacity(cancelled_ids.len());
        for id in cancelled_ids {
            if let Some(tile) = self.entries.remove(&id) {
                self.reserved -= tile.state.reserved_bytes();
                requeue.insert(id, tile);
            }
        }
        requeue
    }

    fn clear_all(&mut self, fx: &mut Vec<TileEffect>) {
        let had_in_flight = self.entries.values().any(|t| t.state.in_flight());
        self.entries.clear();
        self.window.clear();
        self.visible.clear();
        self.visible_count = 0;
        self.visible_bytes = 0;
        self.reserved = 0;
        self.wake_armed = None;
        if had_in_flight {
            self.generation += 1;
            if self.source == Source::Engine {
                fx.push(TileEffect::CancelThumbnails {
                    generation: self.generation,
                });
            }
            fx.push(TileEffect::DecodeGeneration(self.generation));
        }
    }

    fn thumb_ready(&mut self, id: i64, generation: u64, jpeg: Vec<u8>, fx: &mut Vec<TileEffect>) {
        let Some(tile) = self.entries.get_mut(&id) else { return };
        if let TileState::Requested {
            generation: g,
            attempt,
            bytes,
        } = tile.state
            && g == generation
        {
            tile.state = TileState::Decoding {
                generation,
                attempt,
                bytes,
            };
            fx.push(TileEffect::Decode(Job {
                id,
                generation,
                target_px: self.target_px.max(1),
                source: JobSource::Encoded(jpeg),
            }));
        }
    }

    fn thumb_failed(&mut self, id: i64, generation: u64) {
        let Some(tile) = self.entries.get_mut(&id) else { return };
        if let TileState::Requested {
            generation: g, bytes, ..
        } = tile.state
            && g == generation
        {
            self.reserved -= bytes;
            tile.state = TileState::Failed;
        }
    }

    fn decoded(&mut self, id: i64, generation: u64, result: Result<Rgba, DecodeError>, fx: &mut Vec<TileEffect>) {
        let Some(tile) = self.entries.get_mut(&id) else { return };
        if let TileState::Decoding {
            generation: g, bytes, ..
        } = tile.state
            && g == generation
        {
            match result {
                Ok(image) => {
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
    }

    fn overloaded(&mut self, generation: u64, ids: &[i64], overflowed: bool, now: f64) {
        if overflowed {
            for tile in self.entries.values_mut() {
                if let TileState::Requested {
                    generation: g,
                    attempt,
                    bytes,
                } = tile.state
                    && g == generation
                {
                    self.reserved -= bytes;
                    tile.state = backoff_or_fail(attempt, now);
                }
            }
        } else {
            self.reject(generation, ids, true, now);
        }
    }

    fn reject(&mut self, generation: u64, ids: &[i64], requested: bool, now: f64) {
        for id in ids {
            let Some(tile) = self.entries.get_mut(id) else { continue };
            match tile.state {
                TileState::Requested {
                    generation: g,
                    attempt,
                    bytes,
                } if requested && g == generation => {
                    self.reserved -= bytes;
                    tile.state = backoff_or_fail(attempt, now);
                }
                TileState::Decoding {
                    generation: g,
                    attempt,
                    bytes,
                } if !requested && g == generation => {
                    self.reserved -= bytes;
                    tile.state = backoff_or_fail(attempt, now);
                }
                _ => {}
            }
        }
    }

    fn admit(&mut self, now: f64, requeue: &mut HashMap<i64, Tile>, fx: &mut Vec<TileEffect>) {
        if self.cost == 0 || self.window.is_empty() {
            return;
        }
        let budget = self.budget();
        let mut pending_engine = self
            .entries
            .values()
            .filter(|t| matches!(t.state, TileState::Requested { .. }))
            .count();
        let mut pending_decode_bytes: usize = if self.source == Source::Fixture {
            self.entries
                .values()
                .filter_map(|t| match t.state {
                    TileState::Decoding { bytes, .. } => Some(bytes),
                    _ => None,
                })
                .sum()
        } else {
            0
        };
        let mut fetch_ids = Vec::new();
        let mut created = false;
        for &id in &self.window {
            let requeued = requeue.remove(&id);
            let attempt = if let Some(ref tile) = requeued {
                match tile.state {
                    TileState::Requested { attempt, .. } | TileState::Decoding { attempt, .. } => attempt,
                    _ => 0,
                }
            } else {
                match self.entries.get(&id).map(|t| t.state) {
                    None => 0,
                    Some(TileState::Backoff { attempt, due }) if now >= due => attempt,
                    _ => continue,
                }
            };
            if self.reserved + self.cost > budget {
                continue;
            }
            match self.source {
                Source::Engine if pending_engine >= MAX_PENDING => break,
                Source::Fixture if pending_decode_bytes > 0 && pending_decode_bytes + self.cost > POOL_RESULT_BYTES => {
                    break;
                }
                _ => {}
            }
            let state = match self.source {
                Source::Engine => {
                    pending_engine += 1;
                    fetch_ids.push(id);
                    TileState::Requested {
                        generation: self.generation,
                        attempt,
                        bytes: self.cost,
                    }
                }
                Source::Fixture => {
                    pending_decode_bytes += self.cost;
                    fx.push(TileEffect::Decode(Job {
                        id,
                        generation: self.generation,
                        target_px: self.target_px,
                        source: JobSource::Synthetic { seed: id as u64 },
                    }));
                    TileState::Decoding {
                        generation: self.generation,
                        attempt,
                        bytes: self.cost,
                    }
                }
            };
            self.reserved += self.cost;
            self.peak_bytes = self.peak_bytes.max(self.reserved);
            if let Some(mut tile) = requeued {
                tile.state = state;
                self.entries.insert(id, tile);
            } else if let Some(tile) = self.entries.get_mut(&id) {
                tile.state = state;
            } else {
                self.entries.insert(
                    id,
                    Tile {
                        pixels: Pixels::new(),
                        state,
                    },
                );
                created = true;
            }
        }
        if !fetch_ids.is_empty() {
            fx.push(TileEffect::RequestThumbnails {
                ids: fetch_ids,
                generation: self.generation,
            });
        }
        if created {
            fx.push(TileEffect::Rebuild);
        }
    }

    fn emit_timer(&mut self, now: f64, fx: &mut Vec<TileEffect>) {
        let Some(due) = self.next_wake() else {
            self.wake_armed = None;
            return;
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
            fx.push(TileEffect::WakeAt(due));
        }
    }
}

fn pixel_cost(target_px: u32) -> usize {
    let side = target_px.max(1) as usize;
    side.saturating_mul(side).saturating_mul(4).max(1)
}

fn backoff_or_fail(attempt: u8, now: f64) -> TileState {
    if attempt >= MAX_ATTEMPTS {
        return TileState::Failed;
    }
    let delay = (BACKOFF_BASE_SECS * f64::from(1u32 << attempt)).min(BACKOFF_CAP_SECS);
    TileState::Backoff {
        attempt: attempt + 1,
        due: now + delay,
    }
}

#[cfg(test)]
#[path = "tiles_tests.rs"]
mod tests;
