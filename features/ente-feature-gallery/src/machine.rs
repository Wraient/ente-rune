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

use ente_media::{Budget, ByteLru, Decoded, Job, JobSource, Rgba};
use ente_store::File;
use ente_sync::Event as EngineEvent;
use ente_sync::auth::AuthState;
use rune::Pixels;

use crate::Item;
use crate::dates::Calendar;
use crate::layout::{self, Grid, Row};

/// Timeline rows per `LoadTimeline` (the engine's maximum).
pub const PAGE: usize = 1000;
/// The engine accepts at most this many ids per `RequestThumbnails`.
const REQUEST_CHUNK: usize = 256;
/// Upper bound on tiles wanted at once (visible rows plus overscan). Equal to the engine's
/// pending-thumbnail cap, so one generation's requests are never silently truncated there.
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
    /// Tiles for the visible rows and their overscan; never evicted.
    pub wanted: HashSet<i64>,
    pub generation: u64,
    pub tiles: HashMap<i64, Tile>,
    pub cache: ByteLru<i64>,
    pub jump: JumpState,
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
    /// and are asked for again on the next visible-rows report.
    Rejected {
        ids: Vec<i64>,
        generation: u64,
    },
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
            wanted: HashSet::new(),
            generation: 0,
            tiles: HashMap::new(),
            cache: ByteLru::new(Budget::ACTIVE),
            jump: JumpState::Idle,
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
        self.wanted
            .iter()
            .filter(|id| {
                matches!(
                    self.tiles.get(id).map(|t| t.state),
                    None | Some(TileState::Fetching { .. } | TileState::Decoding { .. })
                )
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

pub fn step(m: &mut Model, event: GalleryEvent) -> Vec<GalleryEffect> {
    let mut fx = Vec::new();
    match event {
        GalleryEvent::Resized { width, scale } => resized(m, width, scale, &mut fx),
        GalleryEvent::VisibleRows(range) => {
            if m.cache.budget() != Budget::ACTIVE {
                m.cache.set_budget(Budget::ACTIVE, |_| true);
            }
            m.visible = Some(range);
            request_visible(m, &mut fx);
        }
        GalleryEvent::Engine(event) => engine(m, event, &mut fx),
        GalleryEvent::Decoded(Decoded { id, generation, result }) => decoded(m, id, generation, result, &mut fx),
        GalleryEvent::Rejected { ids, generation } => {
            for id in ids {
                let asked = [TileState::Fetching { generation }, TileState::Decoding { generation }];
                if m.tiles.get(&id).is_some_and(|t| asked.contains(&t.state)) {
                    m.tiles.remove(&id);
                }
            }
        }
        GalleryEvent::DecoderUnavailable(message) => {
            m.feed = FeedState::DecoderUnavailable(message);
            m.wanted.clear();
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
                request_visible(m, &mut fx);
            }
        }
        GalleryEvent::Rest => {
            let wanted = &m.wanted;
            for id in m.cache.set_budget(Budget::IDLE, |k| wanted.contains(k)) {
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

/// Item ids for the visible rows first (top to bottom), then half a viewport of rows below,
/// then above, capped at `MAX_WANTED`.
fn wanted_ids(rows: &[Row], items: &[Item], visible: &Range<usize>) -> Vec<i64> {
    let visible = visible.start.min(rows.len())..visible.end.min(rows.len());
    let over = (visible.len() / 2).max(2);
    let below = visible.end..(visible.end + over).min(rows.len());
    let above = visible.start.saturating_sub(over)..visible.start;
    visible
        .chain(below)
        .chain(above.rev())
        .flat_map(|r| rows[r].items())
        .map(|i| items[i].id)
        .take(MAX_WANTED)
        .collect()
}

fn request_visible(m: &mut Model, fx: &mut Vec<GalleryEffect>) {
    if matches!(m.feed, FeedState::DecoderUnavailable(_)) {
        return;
    }
    let (LayoutState::Measured(l), Some(visible)) = (&m.layout, &m.visible) else {
        return;
    };
    let target_px = l.target_px;
    let wanted = wanted_ids(&l.rows, &m.items, visible);
    m.wanted = wanted.iter().copied().collect();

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
    let mut again = Vec::new();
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
    let mut fetch = Vec::new();
    let mut created = false;
    for id in wanted {
        let restart = again.contains(&id);
        match m.tiles.get_mut(&id) {
            Some(tile) if restart => tile.state = first,
            Some(tile) => {
                if tile.state == TileState::Ready {
                    m.cache.touch(&id);
                }
                continue;
            }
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
    let Some(tile) = m.tiles.get_mut(&id) else { return };
    if tile.state != (TileState::Decoding { generation }) {
        return;
    }
    match result {
        Ok(image) => {
            tile.state = TileState::Ready;
            let bytes = image.bytes();
            fx.push(GalleryEffect::Paint {
                pixels: tile.pixels.clone(),
                image,
            });
            let wanted = &m.wanted;
            for evicted in m.cache.insert(id, bytes, |k| wanted.contains(k)) {
                m.tiles.remove(&evicted);
            }
        }
        Err(_) => tile.state = TileState::Failed,
    }
    retry_idle(m, fx);
}

fn retry_idle(m: &mut Model, fx: &mut Vec<GalleryEffect>) {
    if m.wanted.iter().any(|id| !m.tiles.contains_key(id)) {
        request_visible(m, fx);
    }
}

fn engine(m: &mut Model, event: EngineEvent, fx: &mut Vec<GalleryEffect>) {
    if matches!(m.feed, FeedState::DecoderUnavailable(_)) {
        return;
    }
    match event {
        EngineEvent::AuthChanged(AuthState::SignedIn { .. }) => {
            if matches!(
                m.feed,
                FeedState::Connecting | FeedState::SignedOut | FeedState::Failed { .. }
            ) {
                m.feed = FeedState::Loading {
                    purpose: Purpose::Cached,
                    offset: 0,
                    pages: Vec::new(),
                };
                fx.push(GalleryEffect::LoadTimeline { offset: 0 });
                fx.push(GalleryEffect::Rebuild);
            }
        }
        EngineEvent::AuthChanged(AuthState::SignOutFailed) => {
            m.items.clear();
            m.wanted.clear();
            m.tiles.clear();
            m.cache.clear();
            m.feed = FeedState::Failed {
                operation: "logout",
                message: "could not sign out cleanly; try signing out again".into(),
            };
            relayout(m, fx);
        }
        EngineEvent::AuthChanged(_) => {
            if m.feed != FeedState::SignedOut {
                m.feed = FeedState::SignedOut;
                m.items.clear();
                m.wanted.clear();
                m.tiles.clear();
                m.cache.clear();
                relayout(m, fx);
            }
        }
        EngineEvent::Timeline(files) => timeline(m, files, fx),
        // Sync skips undecryptable items via `Error { operation: "sync" }` before `SyncDone`;
        // still reload the timeline so every readable synced item becomes visible.
        EngineEvent::SyncDone(_)
            if matches!(m.feed, FeedState::Syncing | FeedState::Failed { operation: "sync", .. }) =>
        {
            let was_failed = matches!(m.feed, FeedState::Failed { .. });
            m.feed = FeedState::Loading {
                purpose: Purpose::Synced,
                offset: 0,
                pages: Vec::new(),
            };
            fx.push(GalleryEffect::LoadTimeline { offset: 0 });
            if was_failed {
                fx.push(GalleryEffect::Rebuild);
            }
        }
        EngineEvent::ThumbnailReady { id, generation, jpeg } => {
            if let Some(tile) = m.tiles.get_mut(&id)
                && tile.state == (TileState::Fetching { generation })
            {
                tile.state = TileState::Decoding { generation };
                let target_px = match &m.layout {
                    LayoutState::Measured(l) => l.target_px,
                    LayoutState::Unmeasured => 256,
                };
                fx.push(GalleryEffect::Decode(Job {
                    id,
                    generation,
                    target_px,
                    source: JobSource::Encoded(jpeg),
                }));
            }
            retry_idle(m, fx);
        }
        EngineEvent::ThumbnailFailed { id, generation, .. } => {
            if let Some(tile) = m.tiles.get_mut(&id)
                && tile.state == (TileState::Fetching { generation })
            {
                tile.state = TileState::Failed;
            }
            retry_idle(m, fx);
        }
        EngineEvent::ThumbnailsOverloaded {
            generation,
            ids,
            overflowed,
        } => {
            if overflowed {
                m.tiles.retain(|_, t| t.state != (TileState::Fetching { generation }));
            } else {
                for id in ids {
                    if m.tiles
                        .get(&id)
                        .is_some_and(|t| t.state == (TileState::Fetching { generation }))
                    {
                        m.tiles.remove(&id);
                    }
                }
            }
        }
        EngineEvent::FullFileReady { .. } => retry_idle(m, fx),
        EngineEvent::Error { operation, message } => {
            let fails = matches!(
                (&m.feed, operation),
                (FeedState::Loading { .. }, "timeline")
                    | (FeedState::Syncing, "sync" | "sync worker")
                    | (FeedState::Connecting, "engine" | "resume" | "resume replica")
            );
            if fails {
                m.feed = FeedState::Failed { operation, message };
                fx.push(GalleryEffect::Rebuild);
            }
        }
        // Progress, storage notes and passkey prompts are not the gallery's.
        _ => {}
    }
}

fn timeline(m: &mut Model, files: Vec<File>, fx: &mut Vec<GalleryEffect>) {
    let FeedState::Loading { purpose, offset, pages } = &mut m.feed else {
        return;
    };
    let full = files.len() == PAGE;
    *offset += files.len();
    pages.extend(files);
    if full {
        fx.push(GalleryEffect::LoadTimeline { offset: *offset });
        return;
    }
    let purpose = *purpose;
    let pages = std::mem::take(pages);
    m.items = pages
        .iter()
        .map(|f| Item {
            id: f.id,
            day: m.calendar.day(f.creation_time),
        })
        .collect();
    let present: HashSet<i64> = m.items.iter().map(|i| i.id).collect();
    // Retry failed tiles once a synced timeline lands (e.g. a previously unreadable or transient
    // thumbnail whose sync completed).
    m.tiles.retain(|id, tile| {
        let keep = present.contains(id) && !(purpose == Purpose::Synced && tile.state == TileState::Failed);
        if !keep {
            m.cache.remove(id);
        }
        keep
    });
    m.feed = match purpose {
        Purpose::Cached => {
            fx.push(GalleryEffect::Sync);
            FeedState::Syncing
        }
        Purpose::Synced => FeedState::Live,
    };
    relayout(m, fx);
    request_visible(m, fx);
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;
