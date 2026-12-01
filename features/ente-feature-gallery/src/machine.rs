//! The gallery's state machines and their pure transition, `step`.
//!
//! - [`FeedState`]: where the item list is in its life (engine connect → cached timeline → sync →
//!   synced timeline), matching the engine's `AuthChanged`/`Timeline`/`SyncDone` contract
//!   (crates/ente-sync/README.md, "UI contract").
//! - [`TileState`] per file id: fetching (engine) → decoding (pool) → ready or failed. A tile
//!   that is not in `tiles` is idle. Fetches and decodes carry the generation they were asked
//!   in; an answer for a generation the tile no longer holds changes nothing.
//! - [`LayoutState`]: unmeasured until the viewport reports its width; then the grid and rows.
//!
//! `step` performs no I/O: it returns [`GalleryEffect`]s for `crate::services` to run.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::Duration;

use ente_media::{Budget, ByteLru, Decoded, Job, JobSource, Rgba};
use ente_store::File;
use ente_sync::Event as EngineEvent;
#[cfg(test)]
use ente_sync::auth::AuthState;
use rune::Pixels;

#[path = "machine_engine.rs"]
mod engine;
#[path = "retry.rs"]
pub mod retry;
pub use retry::{RetryEffect, RetryEvent, RetryState};

use crate::Item;
use crate::dates::Calendar;
use crate::layout::{self, Grid, Row};

/// Timeline rows per `LoadTimeline` (the engine's maximum).
pub const PAGE: usize = 1000;
/// The engine accepts at most this many ids per `RequestThumbnails` (`ente_sync::MAX_PENDING`).
const REQUEST_CHUNK: usize = 256;
/// Upper bound on wanted tiles when overscan rows are added. Visible rows themselves are never
/// truncated, so this only limits how much overscan is prefetched on smaller viewports.
const MAX_WANTED: usize = 256;
/// A scroll that leaves at least this many in-flight tiles behind (or most of them) starts a
/// new generation, cancelling them; smaller drifts let in-flight work finish.
const STALE_CANCEL: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// `--fixture N`: synthetic items and thumbnails, decoded locally.
    Fixture,
    /// The real library through `ente_sync::Engine`.
    Engine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// The replica as it was at startup: shown at once, then a sync follows.
    Cached,
    /// After `SyncDone`: the final list for this session.
    Synced,
}

#[derive(Debug, PartialEq)]
pub enum FeedState {
    /// Waiting for the engine's first `AuthChanged`.
    Connecting,
    /// No session (sign-in arrives in S3).
    SignedOut,
    /// Reading the timeline page by page; `pages` accumulates until a short page ends it.
    Loading {
        purpose: Purpose,
        offset: usize,
        pages: Vec<File>,
    },
    /// The cached timeline is shown; a diff sync runs.
    Syncing,
    /// Synced timeline shown (or the fixture library). Nothing in flight.
    Live,
    /// The timeline or sync failed; whatever items were loaded stay shown.
    Failed { operation: &'static str, message: String },
    /// The decode worker pool failed to start; no thumbnails can be decoded.
    DecoderUnavailable(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileState {
    Fetching { generation: u64 },
    Decoding { generation: u64 },
    Ready,
    Failed,
}

/// A tile's pixel handle exists from its first request, so the view binds it once and pixels
/// arrive without the view running again.
pub struct Tile {
    pub pixels: Pixels,
    pub state: TileState,
}

pub struct Layout {
    pub width: f32,
    pub scale: f32,
    pub grid: Grid,
    pub rows: Vec<Row>,
    /// Bumped whenever rows change (items or width), for `virtual_rows_version`.
    pub version: u64,
    /// Edge of decoded thumbnails in device pixels.
    pub target_px: u32,
}

pub enum LayoutState {
    Unmeasured,
    Measured(Layout),
}

/// A one-shot scroll a scene asks for (`gallery-mid`): to a fraction of the rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JumpState {
    Idle,
    Pending(f32),
}

pub struct Model {
    pub source: Source,
    pub feed: FeedState,
    pub calendar: Calendar,
    pub items: Vec<Item>,
    pub layout: LayoutState,
    /// Rows the viewport shows; `None` until the list first reports them.
    pub visible: Option<Range<usize>>,
    /// Tiles currently inside `visible` rows, ordered top-to-bottom priority at rest.
    pub on_screen: HashSet<i64>,
    /// Tiles for the visible rows and budget-bounded overscan.
    pub wanted: HashSet<i64>,
    /// `wanted` ordered visible rows first, then overscan below/above.
    pub(super) wanted_order: Vec<i64>,
    pub generation: u64,
    pub tiles: HashMap<i64, Tile>,
    pub cache: ByteLru<i64>,
    pub jump: JumpState,
    pub retry: RetryState,
}

#[derive(Debug)]
pub enum GalleryEvent {
    Resized {
        width: f32,
        scale: f32,
    },
    VisibleRows(Range<usize>),
    Engine(EngineEvent),
    Decoded(Decoded),
    /// The engine's command queue or the decode queue was full: these tiles go back to idle
    /// and a bounded backoff wake retries them without needing another scroll.
    Rejected {
        ids: Vec<i64>,
        generation: u64,
    },
    /// Arms a `RetryState::Arming` backoff timer with Rune's current clock `now`.
    ArmRetry {
        now: f64,
    },
    /// Fires the backoff timer for `attempt` to re-request dropped or overloaded tiles.
    RetryWake {
        attempt: u64,
    },
    /// User asked to retry a failed sync from the degraded-library banner.
    RetrySync,
    /// Starting the background decode worker pool failed.
    DecoderUnavailable(String),
    /// The background decode worker pool is ready.
    DecoderReady,
    /// The window has been at rest (Rune's `on_rest`): shrink to the idle budget.
    Rest,
    /// Start of a frame with a `Tx`: runs a pending jump once rows exist.
    Frame,
}

#[derive(Debug)]
pub enum GalleryEffect {
    LoadTimeline {
        offset: usize,
    },
    Sync,
    RequestThumbnails {
        ids: Vec<i64>,
        generation: u64,
    },
    CancelThumbnails {
        generation: u64,
    },
    Decode(Job),
    DecodeGeneration(u64),
    /// Hand decoded pixels to their tile's handle (wakes only windows showing it).
    Paint {
        pixels: Pixels,
        image: Rgba,
    },
    /// Scroll the grid so this row key is at the top.
    ScrollTo {
        key: String,
    },
    /// Wake the UI loop so `poll(now, tx)` can arm the retry timer.
    Wake,
    /// Ask Rune to wake `poll` after `Duration`.
    WakeAfter(Duration),
    /// The view reads something that changed (rows, feed, a new tile handle).
    Rebuild,
}

impl Model {
    pub fn new(source: Source, calendar: Calendar, items: Vec<Item>) -> Self {
        let feed = match source {
            Source::Fixture => FeedState::Live,
            Source::Engine => FeedState::Connecting,
        };
        Self {
            source,
            feed,
            calendar,
            items,
            layout: LayoutState::Unmeasured,
            visible: None,
            on_screen: HashSet::new(),
            wanted: HashSet::new(),
            wanted_order: Vec::new(),
            generation: 0,
            tiles: HashMap::new(),
            cache: ByteLru::new(Budget::ACTIVE),
            jump: JumpState::Idle,
            retry: RetryState::Idle {
                next_attempt: 0,
                consecutive: 0,
            },
        }
    }

    /// The key `virtual_rows` gives row `i`: stable across relayouts for the same first item.
    pub fn row_key(&self, i: usize) -> String {
        let LayoutState::Measured(l) = &self.layout else {
            return format!("r{i}");
        };
        match &l.rows[i] {
            Row::Title => "title".into(),
            Row::Dates(cells) => format!("d{}", cells.first().map_or(0, |c| self.items[c.first].id)),
            Row::Tiles(groups) => format!("t{}", groups.first().map_or(0, |g| self.items[g.start].id)),
        }
    }

    /// Wanted tiles still fetching, decoding, or waiting for retry: zero once settled.
    pub fn loading(&self) -> usize {
        if matches!(self.feed, FeedState::DecoderUnavailable(_)) {
            return 0;
        }
        let idle = self.cache.budget() == Budget::IDLE;
        self.wanted
            .iter()
            .filter(|id| match self.tiles.get(id).map(|t| t.state) {
                None => !idle,
                Some(TileState::Fetching { .. } | TileState::Decoding { .. }) => true,
                Some(TileState::Ready | TileState::Failed) => false,
            })
            .count()
    }

    /// Ready for a `--settle` snapshot: the list is final, measured, reported and loaded.
    pub fn settled(&self) -> bool {
        let feed_done = matches!(
            self.feed,
            FeedState::Live | FeedState::SignedOut | FeedState::Failed { .. } | FeedState::DecoderUnavailable(_)
        );
        let measured = matches!(self.layout, LayoutState::Measured(_));
        // Signed-out, decoder-unavailable and failed-empty screens show a message, not the grid.
        let message_only = matches!(self.feed, FeedState::DecoderUnavailable(_))
            || (matches!(self.feed, FeedState::SignedOut | FeedState::Failed { .. }) && self.items.is_empty());
        message_only
            || (feed_done && measured && (self.visible.is_some() || self.items.is_empty()) && self.loading() == 0)
    }
}

fn step_retry(m: &mut Model, event: RetryEvent, fx: &mut Vec<GalleryEffect>) {
    for effect in retry::step(&mut m.retry, event) {
        match effect {
            RetryEffect::NeedWake => fx.push(GalleryEffect::Wake),
            RetryEffect::WakeAfter(delay) => fx.push(GalleryEffect::WakeAfter(delay)),
            RetryEffect::RetryNow => {
                if m.cache.budget() != Budget::IDLE {
                    request_visible(m, fx);
                }
            }
            RetryEffect::GiveUp => {
                let mut changed = false;
                for id in &m.wanted {
                    if !m.tiles.contains_key(id) {
                        m.tiles.insert(
                            *id,
                            Tile {
                                pixels: Pixels::new(),
                                state: TileState::Failed,
                            },
                        );
                        changed = true;
                    }
                }
                if changed {
                    fx.push(GalleryEffect::Rebuild);
                }
            }
        }
    }
}

pub fn step(m: &mut Model, event: GalleryEvent) -> Vec<GalleryEffect> {
    let mut fx = Vec::new();
    match event {
        GalleryEvent::Resized { width, scale } => resized(m, width, scale, &mut fx),
        GalleryEvent::VisibleRows(range) => {
            if m.cache.budget() != Budget::ACTIVE {
                m.cache.set_budget(Budget::ACTIVE, |_| true);
            }
            m.visible = Some(range);
            step_retry(m, RetryEvent::Progress, &mut fx);
            refresh_wanted(m);
            request_visible(m, &mut fx);
        }
        GalleryEvent::Engine(event) => engine::handle_engine(m, event, &mut fx),
        GalleryEvent::Decoded(Decoded { id, generation, result }) => decoded(m, id, generation, result, &mut fx),
        GalleryEvent::Rejected { ids, generation } => {
            let mut removed_wanted = false;
            for id in ids {
                let asked = [TileState::Fetching { generation }, TileState::Decoding { generation }];
                if m.tiles.get(&id).is_some_and(|t| asked.contains(&t.state)) {
                    m.tiles.remove(&id);
                    removed_wanted |= m.wanted.contains(&id);
                }
            }
            if removed_wanted && m.cache.budget() != Budget::IDLE {
                step_retry(m, RetryEvent::NeedRetry, &mut fx);
            }
        }
        GalleryEvent::ArmRetry { now } => step_retry(m, RetryEvent::Arm { now }, &mut fx),
        GalleryEvent::RetryWake { attempt } => step_retry(m, RetryEvent::Wake { attempt }, &mut fx),
        GalleryEvent::RetrySync => {
            if matches!(
                m.feed,
                FeedState::Failed {
                    operation: "sync" | "sync worker",
                    ..
                }
            ) {
                m.feed = FeedState::Syncing;
                fx.push(GalleryEffect::Sync);
                fx.push(GalleryEffect::Rebuild);
            }
        }
        GalleryEvent::DecoderUnavailable(message) => {
            m.feed = FeedState::DecoderUnavailable(message);
            step_retry(m, RetryEvent::Cancel, &mut fx);
            m.on_screen.clear();
            m.wanted.clear();
            m.wanted_order.clear();
            m.tiles.clear();
            m.cache.clear();
            fx.push(GalleryEffect::Rebuild);
        }
        GalleryEvent::DecoderReady => {
            if matches!(m.feed, FeedState::DecoderUnavailable(_)) {
                m.feed = match m.source {
                    Source::Fixture => FeedState::Live,
                    Source::Engine => FeedState::Connecting,
                };
                fx.push(GalleryEffect::Rebuild);
                refresh_wanted(m);
                request_visible(m, &mut fx);
            }
        }
        GalleryEvent::Rest => {
            step_retry(m, RetryEvent::Cancel, &mut fx);
            let keep = idle_keep(m, None, 0);
            for id in m.cache.set_budget(Budget::IDLE, |k| keep.contains(k)) {
                m.tiles.remove(&id);
            }
        }
        GalleryEvent::Frame => {
            if let (JumpState::Pending(fraction), LayoutState::Measured(l)) = (m.jump, &m.layout)
                && l.rows.len() > 1
            {
                let row = ((l.rows.len() as f32 * fraction) as usize).min(l.rows.len() - 1);
                fx.push(GalleryEffect::ScrollTo { key: m.row_key(row) });
                m.jump = JumpState::Idle;
            }
        }
    }
    fx
}

/// Thumbnail edge in device pixels, rounded up to a 64 px step so small resizes reuse decodes.
pub fn target_px(tile: f32, scale: f32) -> u32 {
    let px = (tile * scale.max(0.5)).ceil().max(1.0) as u32;
    px.div_ceil(64) * 64
}

fn resized(m: &mut Model, width: f32, scale: f32, fx: &mut Vec<GalleryEffect>) {
    let grid = Grid::for_width(width);
    let target = target_px(grid.tile, scale);
    let (version, old_target) = match &m.layout {
        LayoutState::Measured(l) if l.width == width && l.scale == scale => return,
        LayoutState::Measured(l) => (l.version + 1, l.target_px),
        LayoutState::Unmeasured => (1, target),
    };
    if target > old_target {
        // Sharper tiles are needed: drop decoded ones, and restart in-flight ones under a new
        // generation so a smaller decode already queued can't land as `Ready`.
        for id in m.cache.clear() {
            m.tiles.remove(&id);
        }
        let in_flight = m
            .tiles
            .values()
            .any(|t| matches!(t.state, TileState::Fetching { .. } | TileState::Decoding { .. }));
        if in_flight {
            m.tiles
                .retain(|_, t| !matches!(t.state, TileState::Fetching { .. } | TileState::Decoding { .. }));
            m.generation += 1;
            if m.source == Source::Engine {
                fx.push(GalleryEffect::CancelThumbnails {
                    generation: m.generation,
                });
            }
            fx.push(GalleryEffect::DecodeGeneration(m.generation));
        }
    }
    let days: Vec<_> = m.items.iter().map(|i| i.day).collect();
    m.layout = LayoutState::Measured(Layout {
        width,
        scale,
        grid,
        rows: layout::rows(&days, &grid),
        version,
        target_px: target,
    });
    fx.push(GalleryEffect::Rebuild);
    refresh_wanted(m);
    request_visible(m, fx);
}

fn relayout(m: &mut Model, fx: &mut Vec<GalleryEffect>) {
    if let LayoutState::Measured(l) = &mut m.layout {
        let days: Vec<_> = m.items.iter().map(|i| i.day).collect();
        l.rows = layout::rows(&days, &l.grid);
        l.version += 1;
    }
    fx.push(GalleryEffect::Rebuild);
}

fn on_screen_ids_ordered(m: &Model) -> Vec<i64> {
    let (LayoutState::Measured(l), Some(visible)) = (&m.layout, &m.visible) else {
        return Vec::new();
    };
    let visible = visible.start.min(l.rows.len())..visible.end.min(l.rows.len());
    visible.flat_map(|r| l.rows[r].items()).map(|i| m.items[i].id).collect()
}

fn idle_on_screen_bytes(m: &Model) -> usize {
    let mut seen = HashSet::new();
    on_screen_ids_ordered(m)
        .into_iter()
        .filter(|id| seen.insert(*id))
        .filter_map(|id| m.cache.entry_bytes(&id))
        .sum()
}

/// Protects visible tiles top-to-bottom within `Budget::IDLE` so resting memory never exceeds the
/// 24 MiB idle budget, even on large/HiDPI viewports or for late decodes arriving while at rest.
fn idle_keep(m: &Model, exclude: Option<i64>, reserve_bytes: usize) -> HashSet<i64> {
    let budget_bytes = Budget::IDLE.bytes.saturating_sub(reserve_bytes);
    let budget_entries = Budget::IDLE
        .entries
        .saturating_sub(usize::from(exclude.is_some() || reserve_bytes > 0));
    let mut keep = HashSet::new();
    let mut used_bytes = 0usize;
    for id in on_screen_ids_ordered(m) {
        if Some(id) == exclude || keep.contains(&id) {
            continue;
        }
        let Some(entry_bytes) = m.cache.entry_bytes(&id) else {
            continue;
        };
        if keep.len() < budget_entries && used_bytes + entry_bytes <= budget_bytes {
            used_bytes += entry_bytes;
            keep.insert(id);
        }
    }
    keep
}

/// Visible-row item ids (never truncated), plus overscan below then above capped to both
/// `MAX_WANTED` and the active pixel budget at `target_px`.
fn wanted_ids(rows: &[Row], items: &[Item], visible: &Range<usize>, target_px: u32) -> (Vec<i64>, HashSet<i64>) {
    let visible = visible.start.min(rows.len())..visible.end.min(rows.len());
    let mut wanted: Vec<i64> = visible
        .clone()
        .flat_map(|r| rows[r].items())
        .map(|i| items[i].id)
        .collect();
    let on_screen: HashSet<i64> = wanted.iter().copied().collect();
    let over = (visible.len() / 2).max(2);
    let below = visible.end..(visible.end + over).min(rows.len());
    let above = visible.start.saturating_sub(over)..visible.start;
    let tile_bytes = (target_px.max(1) as usize)
        .saturating_mul(target_px.max(1) as usize)
        .saturating_mul(4)
        .max(1);
    let budget_tiles = Budget::ACTIVE.bytes / tile_bytes;
    let extra = MAX_WANTED.min(budget_tiles).saturating_sub(wanted.len());
    wanted.extend(
        below
            .chain(above.rev())
            .flat_map(|r| rows[r].items())
            .map(|i| items[i].id)
            .take(extra),
    );
    (wanted, on_screen)
}

fn refresh_wanted(m: &mut Model) {
    let (LayoutState::Measured(l), Some(visible)) = (&m.layout, &m.visible) else {
        m.wanted.clear();
        m.wanted_order.clear();
        m.on_screen.clear();
        return;
    };
    let (wanted, on_screen) = wanted_ids(&l.rows, &m.items, visible, l.target_px);
    m.wanted = wanted.iter().copied().collect();
    m.wanted_order = wanted;
    m.on_screen = on_screen;
}

fn request_visible(m: &mut Model, fx: &mut Vec<GalleryEffect>) {
    if matches!(m.feed, FeedState::DecoderUnavailable(_)) {
        return;
    }
    let (LayoutState::Measured(l), Some(_)) = (&m.layout, &m.visible) else {
        return;
    };
    let target_px = l.target_px;

    let in_flight: Vec<i64> = m
        .tiles
        .iter()
        .filter(|(_, t)| matches!(t.state, TileState::Fetching { .. } | TileState::Decoding { .. }))
        .map(|(id, _)| *id)
        .collect();
    // Failed tiles hold no pixels, but their entries must not accumulate past the wanted set.
    let wanted_now = &m.wanted;
    m.tiles
        .retain(|id, t| t.state != TileState::Failed || wanted_now.contains(id));
    let stale: Vec<i64> = in_flight.iter().copied().filter(|id| !m.wanted.contains(id)).collect();
    let mut again = HashSet::new();
    if !stale.is_empty() && (stale.len() >= STALE_CANCEL || stale.len() * 2 > in_flight.len()) {
        m.generation += 1;
        for id in &stale {
            m.tiles.remove(id);
        }
        again = in_flight.into_iter().filter(|id| m.wanted.contains(id)).collect();
        if m.source == Source::Engine {
            fx.push(GalleryEffect::CancelThumbnails {
                generation: m.generation,
            });
        }
        fx.push(GalleryEffect::DecodeGeneration(m.generation));
    }

    let g = m.generation;
    let first = match m.source {
        Source::Engine => TileState::Fetching { generation: g },
        Source::Fixture => TileState::Decoding { generation: g },
    };
    let kept_fetching = if m.source == Source::Engine {
        m.tiles
            .values()
            .filter(|t| t.state == (TileState::Fetching { generation: g }))
            .count()
    } else {
        0
    };
    let mut fetch = Vec::new();
    let mut created = false;
    for &id in &m.wanted_order {
        if !m.wanted.contains(&id) {
            continue;
        }
        let restart = again.contains(&id);
        let at_engine_cap = m.source == Source::Engine && kept_fetching + fetch.len() >= REQUEST_CHUNK;
        match m.tiles.get_mut(&id) {
            Some(_) if restart && at_engine_cap => {
                m.tiles.remove(&id);
                continue;
            }
            Some(tile) if restart => tile.state = first,
            Some(tile) => {
                if tile.state == TileState::Ready {
                    m.cache.touch(&id);
                }
                continue;
            }
            None if at_engine_cap => continue,
            None => {
                m.tiles.insert(
                    id,
                    Tile {
                        pixels: Pixels::new(),
                        state: first,
                    },
                );
                created = true;
            }
        }
        match m.source {
            Source::Engine => fetch.push(id),
            Source::Fixture => fx.push(GalleryEffect::Decode(Job {
                id,
                generation: g,
                target_px,
                source: JobSource::Synthetic { seed: id as u64 },
            })),
        }
    }
    for ids in fetch.chunks(REQUEST_CHUNK) {
        fx.push(GalleryEffect::RequestThumbnails {
            ids: ids.to_vec(),
            generation: g,
        });
    }
    if created {
        fx.push(GalleryEffect::Rebuild);
    }
}

fn decoded(
    m: &mut Model,
    id: i64,
    generation: u64,
    result: Result<Rgba, ente_media::DecodeError>,
    fx: &mut Vec<GalleryEffect>,
) {
    if m.tiles.get(&id).map(|t| t.state) != Some(TileState::Decoding { generation }) {
        return;
    }
    match result {
        Ok(image) => {
            let bytes = image.bytes();
            if m.cache.budget() == Budget::IDLE
                && (bytes > Budget::IDLE.bytes
                    || (!m.on_screen.contains(&id) && idle_on_screen_bytes(m) + bytes > Budget::IDLE.bytes))
            {
                m.tiles.remove(&id);
                return;
            }
            // Drop overscan tiles that wouldn't fit within the active budget so decoding never
            // triggers an evict/re-request cycle while the viewport stays stationary.
            if m.cache.budget() == Budget::ACTIVE
                && !m.on_screen.contains(&id)
                && m.cache.bytes() + bytes > Budget::ACTIVE.bytes
            {
                m.tiles.remove(&id);
                m.wanted.remove(&id);
                return;
            }
            if let Some(tile) = m.tiles.get_mut(&id) {
                tile.state = TileState::Ready;
                fx.push(GalleryEffect::Paint {
                    pixels: tile.pixels.clone(),
                    image,
                });
            }
            step_retry(m, RetryEvent::Progress, fx);
            let keep = if m.cache.budget() == Budget::IDLE {
                idle_keep(m, Some(id), bytes)
            } else if m.cache.bytes() + bytes > Budget::ACTIVE.bytes {
                m.on_screen.clone()
            } else {
                m.wanted.clone()
            };
            for evicted in m.cache.insert(id, bytes, |k| keep.contains(k)) {
                m.tiles.remove(&evicted);
                if !m.on_screen.contains(&evicted) {
                    m.wanted.remove(&evicted);
                }
            }
        }
        Err(_) => {
            if let Some(tile) = m.tiles.get_mut(&id) {
                tile.state = TileState::Failed;
            }
        }
    }
    retry_idle(m, fx);
}

fn retry_idle(m: &mut Model, fx: &mut Vec<GalleryEffect>) {
    if m.cache.budget() == Budget::IDLE {
        return;
    }
    if m.wanted.iter().any(|id| !m.tiles.contains_key(id)) {
        request_visible(m, fx);
    }
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "machine_followup_tests.rs"]
mod followup_tests;
