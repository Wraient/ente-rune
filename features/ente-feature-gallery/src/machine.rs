//! The gallery's state machines and their pure transition, `step`.
//!
//! - [`FeedState`]: where the item list is in its life (engine connect → cached timeline → sync →
//!   synced timeline), matching the engine's `AuthChanged`/`Timeline`/`SyncDone` contract
//!   (crates/ente-sync/README.md, "UI contract").
//! - [`Tiles`]: explicit thumbnail working set, byte reservations and backoff timer
//!   (docs/design/thumbnails.md).
//! - [`LayoutState`]: unmeasured until the viewport reports its width; then the grid and rows.
//!
//! `step` performs no I/O: it returns [`GalleryEffect`]s for `crate::services` to run.

use std::collections::HashMap;
use std::ops::Range;

use ente_media::{Decoded, Job};
use ente_sync::Event as EngineEvent;
use ente_sync::auth::AuthState;
use rune::Pixels;

#[path = "machine_engine.rs"]
mod engine;

use crate::Item;
use crate::dates::Calendar;
use crate::layout::{self, Grid, Row, ScrollDir};
use crate::selection::{SelectionEffect, SelectionEvent, SelectionState};
pub use crate::tiles::{Activity, Source, Tile, TileState, Tiles};

/// Numbers for benches and real-data checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub items: usize,
    pub rows: usize,
    pub tiles_ready: usize,
    pub tiles_loading: usize,
    pub cache_bytes: usize,
    pub cache_peak_bytes: usize,
    pub painted: u64,
    pub generation: u64,
}

use crate::tiles::{TileEffect, TileEvent, TileToken};

/// Timeline rows per `LoadTimeline` (the engine's maximum).
pub const PAGE: usize = 1000;

/// Removed timeline entries (an `Item` is 32 bytes; at most 4096, ~128 KiB).
/// the decoded-pixel budget (PLAN D6). Past the cap a restored id waits for the reload; its
/// tile is not resurrected from a page the store no longer contains.
pub const TOMBSTONE_BUDGET: usize = 4096;

/// Removed items kept for [`crate::machine::GalleryEvent`] `FilesRestored`, tagged with the tile
/// generation they belong to. A generation change clears them: the old list is gone.
pub struct RemovedItems {
    generation: u64,
    items: HashMap<i64, Item>,
}

impl RemovedItems {
    fn new() -> Self {
        Self {
            generation: 0,
            items: HashMap::new(),
        }
    }

    fn begin(&mut self, generation: u64) {
        if self.generation != generation {
            self.items.clear();
            self.generation = generation;
        }
    }

    /// Keep dropped entries, up to [`TOMBSTONE_BUDGET`]; later removed ids wait for the reload.
    fn remember(&mut self, generation: u64, items: impl IntoIterator<Item = Item>) {
        self.begin(generation);
        for item in items {
            if self.items.len() >= TOMBSTONE_BUDGET && !self.items.contains_key(&item.id) {
                break;
            }
            self.items.insert(item.id, item);
        }
    }

    /// Entries that become visible again, in timeline order (newest first, then id descending).
    fn take(&mut self, generation: u64, ids: &[i64]) -> Vec<Item> {
        self.begin(generation);
        let mut restored = ids.iter().filter_map(|id| self.items.remove(id)).collect::<Vec<_>>();
        restored.sort_by(|a, b| b.creation_time.cmp(&a.creation_time).then_with(|| b.id.cmp(&a.id)));
        restored
    }

    fn clear(&mut self, generation: u64) {
        self.items.clear();
        self.generation = generation;
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// The replica as it was at startup: shown at once, then a sync follows.
    Cached,
    /// After `SyncDone`: the final list for this session.
    Synced,
    /// A synced load is in flight and another sync committed during it: finish this
    /// load, then immediately load again. The in-flight load keeps the single
    /// outstanding page request (timeline answers are untagged), so no stale page
    /// can be accepted into a replacement load.
    SyncedAgain,
}

/// Which stage failed when `FeedState::Failed` is active, so Retry acts explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailedPhase {
    Connect,
    CachedTimeline,
    Sync,
    SyncedTimeline,
    Logout,
}

impl FailedPhase {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::CachedTimeline | Self::SyncedTimeline => "timeline",
            Self::Sync => "sync",
            Self::Logout => "logout",
        }
    }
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
        pages: Vec<Item>,
        /// Timeline key of the oldest read row; kept when pruning empties `pages`.
        prefix_end: Option<(i64, i64)>,
    },
    /// The cached timeline is shown; a diff sync runs.
    Syncing,
    /// Synced timeline shown (or the fixture library). Nothing in flight.
    Live,
    /// A stage failed; cached items remain shown if any were loaded.
    Failed { phase: FailedPhase, message: String },
    /// The decode worker pool failed to start; no thumbnails can be decoded.
    DecoderUnavailable(String),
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

/// One working set and one decode pool follow the mounted grid. A background
/// timeline reload must never evict another section's files.
#[derive(Debug, PartialEq, Eq)]
pub enum GridState {
    Timeline,
    Section,
}

pub struct Model {
    pub grid_state: GridState,
    pub feed: FeedState,
    pub calendar: Calendar,
    pub items: Vec<Item>,
    pub layout: LayoutState,
    /// Rows the viewport shows; `None` until the list first reports them.
    pub visible: Option<Range<usize>>,
    pub scroll_dir: ScrollDir,
    pub tiles: Tiles,
    /// Removed entries kept for a later `FilesRestored`, per tile generation.
    pub tombstones: RemovedItems,
    pub jump: JumpState,
    /// Latest poll clock timestamp in seconds, passed into `Tiles::step`.
    pub now: f64,
    /// Multi-selection over `items` (selection.rs); `None` until a checkbox press.
    pub selection: SelectionState,
    /// Signed-in user id from `AuthChanged`, for the selection count's "yours".
    pub user_id: Option<i64>,
    /// Host-bound selection intents (`MoveToTrash`/`Archive`) not yet taken.
    pub selection_intents: Vec<SelectionEffect>,
}

#[derive(Debug)]
pub enum GalleryEvent {
    Resized {
        width: f32,
        scale: f32,
    },
    VisibleRows(Range<usize>),
    SectionRows {
        ids: Vec<i64>,
        target_px: u32,
    },
    Engine(EngineEvent),
    Decoded(Decoded),
    /// Sending `RequestThumbnails` failed at the engine command queue.
    RequestFailed {
        requests: Vec<TileToken>,
        generation: u64,
    },
    /// Submitting a `Decode` job to the pool was rejected (e.g. decoder unavailable).
    DecodeRejected {
        requests: Vec<TileToken>,
        generation: u64,
    },
    /// Submitting a `Decode` job hit transient pool backpressure (`SubmitError::Full`).
    DecodeFull {
        requests: Vec<TileToken>,
        generation: u64,
    },
    /// An accepted decode job that ended without a `Decoded` answer, keyed by its attempt.
    Dropped {
        id: i64,
        generation: u64,
        token: u64,
        reason: ente_media::DropReason,
    },
    /// Backoff timer became due for retryable tiles.
    Wake,
    /// User asked to retry a failed sync or post-sync timeline load from the degraded banner.
    RetrySync,
    /// The shell asks for a fresh synced timeline after a restore or unarchive
    /// whose reconcile sync landed: a file that left All before this session
    /// has no tombstone for `FilesRestored` to re-insert (`machine_engine.rs`).
    ReloadTimeline,
    /// Starting the background decode worker pool failed.
    DecoderUnavailable(String),
    /// The background decode worker pool is ready.
    DecoderReady,
    /// Re-evaluate the calendar day for `now` (e.g. after crossing local midnight).
    RefreshDate(jiff::Timestamp),
    /// The window has been at rest (Rune's `on_rest`): drop ring to visible cost.
    Rest,
    /// Start of a frame with a `Tx`: runs a pending jump once rows exist.
    Frame,
}

#[derive(Debug)]
pub enum GalleryEffect {
    LoadTimeline {
        offset: usize,
    },
    /// Run a diff sync; staged removals and restores are scoped to this gallery
    /// generation, so a mid-sync Clear moves the gallery past them.
    Sync {
        generation: u64,
    },
    RequestThumbnails {
        requests: Vec<TileToken>,
        generation: u64,
    },
    CancelThumbnails {
        requests: Vec<TileToken>,
        generation: u64,
    },
    CancelDecodes {
        requests: Vec<TileToken>,
    },
    Decode(Job),
    DecodeGeneration(u64),
    /// Hand decoded pixels to their tile's handle (wakes only windows showing it).
    Paint {
        pixels: Pixels,
        image: ente_media::Rgba,
    },
    /// Scroll the grid so this row key is at the top.
    ScrollTo {
        key: String,
    },
    /// Arm the backoff wakeup timer for `due` seconds (or poke the waker when outside `poll`).
    WakeAt(f64),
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
            feed,
            calendar,
            items,
            layout: LayoutState::Unmeasured,
            grid_state: GridState::Timeline,
            visible: None,
            scroll_dir: ScrollDir::Down,
            tiles: Tiles::new(source),
            tombstones: RemovedItems::new(),
            jump: JumpState::Idle,
            now: 0.0,
            selection: SelectionState::None,
            user_id: None,
            selection_intents: Vec::new(),
        }
    }

    pub fn source(&self) -> Source {
        self.tiles.source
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

    /// Window tiles not yet `Ready` or `Failed`: zero once settled.
    pub fn loading(&self) -> usize {
        if matches!(self.feed, FeedState::DecoderUnavailable(_)) {
            return 0;
        }
        self.tiles.pending()
    }

    /// Ready for a `--settle` snapshot: the list is final, measured, reported and loaded.
    pub fn settled(&self) -> bool {
        let feed_done = matches!(
            self.feed,
            FeedState::Live | FeedState::SignedOut | FeedState::Failed { .. } | FeedState::DecoderUnavailable(_)
        );
        let measured = matches!(self.layout, LayoutState::Measured(_));
        // Empty welcome, signed-out and terminal error screens do not mount a timeline viewport.
        let message_only = matches!(self.feed, FeedState::DecoderUnavailable(_))
            || (matches!(
                self.feed,
                FeedState::Live | FeedState::SignedOut | FeedState::Failed { .. }
            ) && self.items.is_empty());
        message_only
            || (feed_done && measured && (self.visible.is_some() || self.items.is_empty()) && self.loading() == 0)
    }
}

// New State/Event variants must be answered here explicitly, never by a wildcard.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(m: &mut Model, event: GalleryEvent) -> Vec<GalleryEffect> {
    let mut fx = Vec::new();
    match event {
        GalleryEvent::Resized { width, scale } => resized(m, width, scale, &mut fx),
        GalleryEvent::SectionRows { ids, target_px } => {
            m.grid_state = GridState::Section;
            if !matches!(m.feed, FeedState::DecoderUnavailable(_)) {
                step_tiles(
                    m,
                    TileEvent::Viewport {
                        visible: ids,
                        ring: Vec::new(),
                        target_px,
                    },
                    &mut fx,
                );
            }
        }
        GalleryEvent::VisibleRows(range) => {
            m.grid_state = GridState::Timeline;
            if let Some(prev) = &m.visible {
                if range.start < prev.start {
                    m.scroll_dir = ScrollDir::Up;
                } else if range.start > prev.start {
                    m.scroll_dir = ScrollDir::Down;
                }
            }
            m.visible = Some(range);
            refresh_viewport(m, &mut fx);
        }
        GalleryEvent::Engine(event) => {
            // The signed-in user drives the selection count label; the timeline
            // arms below can replace `items`, so the selection reconciles after.
            let items_may_change = matches!(
                event,
                EngineEvent::AuthChanged(_)
                    | EngineEvent::Timeline(_)
                    | EngineEvent::FilesRemoved { .. }
                    | EngineEvent::FilesRestored { .. }
            );
            if let EngineEvent::AuthChanged(AuthState::SignedIn { user_id, .. }) = &event {
                m.user_id = Some(*user_id);
            } else if let EngineEvent::AuthChanged(AuthState::SignedOut) = &event {
                m.user_id = None;
            }
            engine::handle_engine(m, event, &mut fx);
            if items_may_change {
                let fx_sel = crate::selection::step(&mut m.selection, SelectionEvent::ItemsChanged, &m.items);
                if fx_sel.iter().any(|e| matches!(e, SelectionEffect::Rebuild)) {
                    fx.push(GalleryEffect::Rebuild);
                }
            }
        }
        GalleryEvent::Decoded(Decoded {
            id,
            generation,
            token,
            result,
        }) => {
            step_tiles(
                m,
                TileEvent::Decoded {
                    id,
                    generation,
                    token,
                    result,
                },
                &mut fx,
            );
        }
        GalleryEvent::RequestFailed { requests, generation } => {
            step_tiles(m, TileEvent::RequestFailed { generation, requests }, &mut fx);
        }
        GalleryEvent::DecodeRejected { requests, generation } => {
            step_tiles(m, TileEvent::DecodeRejected { generation, requests }, &mut fx);
        }
        GalleryEvent::DecodeFull { requests, generation } => {
            step_tiles(m, TileEvent::DecodeFull { generation, requests }, &mut fx);
        }
        GalleryEvent::Dropped {
            id,
            generation,
            token,
            reason,
        } => {
            step_tiles(
                m,
                TileEvent::Dropped {
                    id,
                    generation,
                    token,
                    reason,
                },
                &mut fx,
            );
        }
        GalleryEvent::Wake => step_tiles(m, TileEvent::Wake, &mut fx),
        GalleryEvent::RetrySync => match m.feed {
            FeedState::Failed {
                phase: FailedPhase::Sync,
                ..
            } => {
                m.feed = FeedState::Syncing;
                fx.push(GalleryEffect::Sync {
                    generation: m.tiles.generation(),
                });
                fx.push(GalleryEffect::Rebuild);
            }
            FeedState::Failed {
                phase: FailedPhase::SyncedTimeline,
                ..
            } => begin_synced_timeline_load(m, &mut fx),
            // Retry only answers Sync/SyncedTimeline failures; every other feed state
            // ignores it. Failed phases are listed so a new FailedPhase forces an
            // answer here instead of silently falling through.
            FeedState::Connecting
            | FeedState::SignedOut
            | FeedState::Loading { .. }
            | FeedState::Syncing
            | FeedState::Live
            | FeedState::Failed {
                phase: FailedPhase::Connect | FailedPhase::CachedTimeline | FailedPhase::Logout,
                ..
            }
            | FeedState::DecoderUnavailable(_) => {}
        },
        // Only a settled feed reloads: `Syncing` and `Failed { Sync }` reload from
        // the `SyncDone` arm, and a load already in flight reads the post-sync
        // replica, so either would double the read. Items and layout stay put
        // until the reload completes, so the scroll anchor does not move.
        GalleryEvent::ReloadTimeline => match m.feed {
            FeedState::Live
            | FeedState::Failed {
                phase: FailedPhase::SyncedTimeline,
                ..
            } => begin_synced_timeline_load(m, &mut fx),
            FeedState::Connecting
            | FeedState::SignedOut
            | FeedState::Loading { .. }
            | FeedState::Syncing
            | FeedState::Failed {
                phase: FailedPhase::Connect | FailedPhase::CachedTimeline | FailedPhase::Sync | FailedPhase::Logout,
                ..
            }
            | FeedState::DecoderUnavailable(_) => {}
        },
        GalleryEvent::DecoderUnavailable(message) => {
            m.feed = FeedState::DecoderUnavailable(message);
            step_tiles(m, TileEvent::Clear, &mut fx);
            m.tombstones.clear(m.tiles.generation());
            fx.push(GalleryEffect::Rebuild);
        }
        GalleryEvent::DecoderReady => {
            if matches!(m.feed, FeedState::DecoderUnavailable(_)) {
                m.feed = match m.source() {
                    Source::Fixture => FeedState::Live,
                    Source::Engine => FeedState::Connecting,
                };
                fx.push(GalleryEffect::Rebuild);
                refresh_viewport(m, &mut fx);
            }
        }
        GalleryEvent::RefreshDate(now) => {
            if m.calendar.refresh(now) {
                if let LayoutState::Measured(l) = &mut m.layout {
                    l.version += 1;
                }
                fx.push(GalleryEffect::Rebuild);
            }
        }
        GalleryEvent::Rest => step_tiles(m, TileEvent::Rest, &mut fx),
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

/// Thumbnail edge in device pixels; the policy (reuse step and official source
/// cap) lives in [`crate::budget::target_px`].
pub use crate::budget::target_px;

/// Start a synced timeline reload, keeping the shown items until it completes.
fn begin_synced_timeline_load(m: &mut Model, fx: &mut Vec<GalleryEffect>) {
    m.feed = FeedState::Loading {
        purpose: Purpose::Synced,
        offset: 0,
        pages: Vec::new(),
        prefix_end: None,
    };
    fx.push(GalleryEffect::LoadTimeline { offset: 0 });
    fx.push(GalleryEffect::Rebuild);
}

fn step_tiles(m: &mut Model, event: TileEvent, fx: &mut Vec<GalleryEffect>) {
    if m.grid_state == GridState::Section && matches!(event, TileEvent::Retain { .. }) {
        return;
    }
    for effect in m.tiles.step(m.now, event) {
        fx.push(match effect {
            TileEffect::RequestThumbnails { requests, generation } => {
                GalleryEffect::RequestThumbnails { requests, generation }
            }
            TileEffect::CancelThumbnails { requests, generation } => {
                GalleryEffect::CancelThumbnails { requests, generation }
            }
            TileEffect::CancelDecodes { requests } => GalleryEffect::CancelDecodes { requests },
            TileEffect::Decode(job) => GalleryEffect::Decode(job),
            TileEffect::DecodeGeneration(generation) => GalleryEffect::DecodeGeneration(generation),
            TileEffect::Paint { pixels, image } => GalleryEffect::Paint { pixels, image },
            TileEffect::WakeAt(due) => GalleryEffect::WakeAt(due),
            TileEffect::Rebuild => GalleryEffect::Rebuild,
        });
    }
}

fn refresh_viewport(m: &mut Model, fx: &mut Vec<GalleryEffect>) {
    let _ = step_measured_viewport(m, None, fx);
}

fn reconcile_timeline_viewport(m: &mut Model, clear_failed: bool, fx: &mut Vec<GalleryEffect>) -> bool {
    step_measured_viewport(m, Some(clear_failed), fx)
}

fn step_measured_viewport(m: &mut Model, timeline_clear_failed: Option<bool>, fx: &mut Vec<GalleryEffect>) -> bool {
    if m.grid_state == GridState::Section || matches!(m.feed, FeedState::DecoderUnavailable(_)) {
        return false;
    }
    let (LayoutState::Measured(l), Some(visible)) = (&m.layout, &m.visible) else {
        return false;
    };
    let target_px = l.target_px;
    let (visible_ids, ring) = layout::candidates(&l.rows, &m.items, visible, m.scroll_dir, target_px);
    let event = match timeline_clear_failed {
        Some(clear_failed) => TileEvent::TimelineViewport {
            visible: visible_ids,
            ring,
            target_px,
            clear_failed,
        },
        None => TileEvent::Viewport {
            visible: visible_ids,
            ring,
            target_px,
        },
    };
    step_tiles(m, event, fx);
    true
}

fn resized(m: &mut Model, width: f32, scale: f32, fx: &mut Vec<GalleryEffect>) {
    let grid = Grid::for_width(width);
    let target = target_px(grid.tile, scale);
    let version = match &m.layout {
        LayoutState::Measured(l) if l.width == width && l.scale == scale => return,
        LayoutState::Measured(l) => l.version + 1,
        LayoutState::Unmeasured => 1,
    };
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
    refresh_viewport(m, fx);
}

fn relayout(m: &mut Model, fx: &mut Vec<GalleryEffect>) {
    if let LayoutState::Measured(l) = &mut m.layout {
        let days: Vec<_> = m.items.iter().map(|i| i.day).collect();
        l.rows = layout::rows(&days, &l.grid);
        l.version += 1;
    }
    fx.push(GalleryEffect::Rebuild);
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "machine_followup_tests.rs"]
mod followup_tests;

#[cfg(test)]
#[path = "machine_removal_tests.rs"]
mod removal_tests;

#[cfg(test)]
#[path = "machine_property_tests.rs"]
mod property_tests;

#[cfg(test)]
#[path = "machine_sync_refresh_tests.rs"]
mod sync_refresh_tests;
