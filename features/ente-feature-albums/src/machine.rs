//! The Albums overview state machine and its pure transition, [`step`].
//!
//! Mirrors the official overview at ente rev `82415ed` (`AlbumsOverview.tsx`,
//! `AlbumTile.tsx`, `AlbumsNavigation.tsx`, `CollectionsSortOptions.tsx`,
//! `album-filters.ts`): three groups, the 140 pt tile grid (104 pt compact), covers with
//! name and count, sort options with an `updation-time-desc` default, and the empty/Retry
//! states. The engine's album query maps onto the [`AlbumEntry`] input; until it lands,
//! fixture loaders build the lists.
//!
//! Shape: one [`AlbumsState`] enum, one [`AlbumsEvent`] enum, one [`AlbumsEffect`] enum, and a
//! pure `step` returning effects for the shell to run. Cover pixels decode off the UI thread
//! (`ente-media` [`JobSource::Synthetic`], the gallery fixture source); features never
//! depend on each other (ARCHITECTURE.md).

use std::collections::HashSet;
use std::ops::Range;

use ente_media::{DecodeError, DropReason, Job, JobSource, Rgba};
use rune::Pixels;

use crate::covers::{MAX_COVER_BYTES, MAX_COVER_ENTRIES, cover_cost, cover_target_px};
use crate::layout::{build_rows, columns_for};

pub use crate::covers::{Cover, CoverState, Covers};
pub use crate::layout::{AlbumRow, Layout, LayoutState, Viewport, tile_metrics};

/// The view-model input one album row needs: the engine's album query answers map onto this
/// (`Command::Query(Albums)`); fixture loaders build it directly until that query lands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumEntry {
    /// Collection id; [`AlbumsEffect::OpenAlbum`] carries it back to the shell.
    pub id: i64,
    /// Decrypted collection name.
    pub name: String,
    /// Files in the album (`CollectionSummary.fileCount`).
    pub file_count: u64,
    /// Cover file id (`CollectionSummary.coverFile`); `None` draws the placeholder fill.
    pub cover_file_id: Option<i64>,
    pub kind: AlbumKind,
    pub pinned: bool,
    /// `CollectionSummary.updationTime`; `None` sorts as 0, like the official `?? 0`.
    pub updated_us: Option<i64>,
}

/// Which overview group an album belongs to (`album-filters.ts`): plain albums land in
/// "Ente", outgoing/linked shares in "Shared by you", incoming shares in "Shared with
/// you". `Hidden` is the hidden mode's own slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlbumKind {
    /// `userFavorites`; renders the star badge and sorts first.
    Favourites,
    /// A plain owned album or folder.
    Album,
    /// Owned and shared out (`sharedOutgoing`) or linked (`sharedViaLink`).
    SharedByMe,
    /// Owned by someone else (`sharedIncoming`).
    SharedWithMe,
    /// The uncategorized collection; Electron shows it as a sidebar shortcut, but this
    /// screen has no sidebar, so it groups with the owned albums (`docs/design/albums.md`).
    Uncategorized,
    /// Default-hidden collections: the hidden mode's slice, not the overview.
    Hidden,
}

impl AlbumKind {
    /// Sort precedence (`collection-summary.ts` `CollectionSummarySortPriority`: system 9,
    /// favorites 8, pinned 7, other 0). System collections never reach the overview.
    fn priority(self, pinned: bool) -> u8 {
        match self {
            AlbumKind::Favourites => 8,
            _ if pinned => 7,
            _ => 0,
        }
    }

    /// The overview section this kind renders in, or `None` when the overview hides it.
    pub(crate) fn section(self) -> Option<Section> {
        match self {
            AlbumKind::Favourites | AlbumKind::Album | AlbumKind::Uncategorized => Some(Section::Mine),
            AlbumKind::SharedByMe => Some(Section::SharedByMe),
            AlbumKind::SharedWithMe => Some(Section::SharedWithYou),
            AlbumKind::Hidden => None,
        }
    }
}

/// One overview group. Titles match the overview's per-filter titles
/// (`AlbumsOverview.tsx:63-67`): `album_overview_shared_title` ("Shared by you") and
/// `album_overview_received_title` ("Shared with you"); the owned group uses the filter
/// title "Ente" (`album-filters.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Mine,
    SharedByMe,
    SharedWithYou,
}

impl Section {
    pub const ALL: [Section; 3] = [Section::Mine, Section::SharedByMe, Section::SharedWithYou];
}

/// The full sort order (`CollectionsSortBy`); the follow-up's menu switches between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    NameAsc,
    NameDesc,
    CreatedAsc,
    CreatedDesc,
    UpdatedAsc,
    UpdatedDesc,
}

impl SortBy {
    /// The gallery preferences default (`use-gallery-preferences.ts:29`); the sort menu in
    /// the follow-up switches between the six orders.
    pub const DEFAULT: SortBy = SortBy::UpdatedDesc;

    fn compare(a: &AlbumEntry, b: &AlbumEntry, by: SortBy) -> std::cmp::Ordering {
        // Priority first, then the selected order (`use-album-navigation-data.ts`: the
        // priority sort runs after `sortCollectionSummaries`, so it wins ties stably).
        let priority = b.kind.priority(b.pinned).cmp(&a.kind.priority(a.pinned));
        if priority != std::cmp::Ordering::Equal {
            return priority;
        }
        let order = match by {
            // `String.prototype.localeCompare`; Rust compares case-folded code points
            // (fixtures are ASCII; a locale-aware collation is a tracked gap).
            SortBy::NameAsc => a
                .name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.id.cmp(&b.id)),
            SortBy::NameDesc => b
                .name
                .to_lowercase()
                .cmp(&a.name.to_lowercase())
                .then_with(|| b.id.cmp(&a.id)),
            // Collection ids increase with creation time (`collection-summary.ts`).
            SortBy::CreatedAsc => a.id.cmp(&b.id),
            SortBy::CreatedDesc => b.id.cmp(&a.id),
            SortBy::UpdatedAsc => a.updated_us.unwrap_or(0).cmp(&b.updated_us.unwrap_or(0)),
            SortBy::UpdatedDesc => b.updated_us.unwrap_or(0).cmp(&a.updated_us.unwrap_or(0)),
        };
        order.then_with(|| a.id.cmp(&b.id))
    }
}

/// One section's albums: indices into [`ReadyData::albums`]. All three sections always
/// render (empty ones report "No results found"), so every group exists in every state.
pub struct SectionList {
    pub section: Section,
    pub indices: Vec<usize>,
}

pub struct ReadyData {
    pub attempt: u64,
    pub albums: Vec<AlbumEntry>,
    pub sections: Vec<SectionList>,
    pub viewport: Option<Viewport>,
    pub layout: LayoutState,
    /// Rows the viewport shows; `None` until the list first reports them.
    pub visible: Option<Range<usize>>,
    pub covers: Covers,
}

/// The overview's phase: loading the album list, showing it, loaded-but-empty, or failed
/// (no encoded state). Every phase carries the last viewport and the cover generation, so a
/// load that lands without a fresh `Resized` still lays out and every reload fences off late
/// pool answers (the gallery likewise keeps its layout outside its feed states).
pub enum AlbumsState {
    Loading {
        attempt: u64,
        viewport: Option<Viewport>,
        generation: u64,
    },
    Ready(ReadyData),
    Empty {
        attempt: u64,
        viewport: Option<Viewport>,
        generation: u64,
    },
    Failed {
        attempt: u64,
        message: String,
        viewport: Option<Viewport>,
        generation: u64,
    },
}

pub enum AlbumsEvent {
    AlbumsLoaded {
        attempt: u64,
        albums: Vec<AlbumEntry>,
    },
    AlbumsFailed {
        attempt: u64,
        message: String,
    },
    Retry,
    SelectAlbum(i64),
    Resized {
        width: f32,
        scale: f32,
        narrow: bool,
    },
    VisibleRows(Range<usize>),
    CoverDecoded {
        id: i64,
        generation: u64,
        token: u64,
        result: Result<Rgba, DecodeError>,
    },
    CoverDropped {
        id: i64,
        generation: u64,
        token: u64,
        reason: DropReason,
    },
}

pub enum AlbumsEffect {
    /// A tile press; the album page slice consumes it (the shell ignores it for now).
    OpenAlbum(i64),
    /// Submit a cover decode to the pool.
    Decode(Job),
    /// Install decoded pixels on the cover's handle (the view holds `&Pixels` only while
    /// building a frame, checklist #46: the view's drop obligation).
    Paint {
        pixels: Pixels,
        image: Rgba,
    },
    /// Covers that left the visible rows while decoding; their late answers are stale by
    /// token and change nothing.
    CancelCovers {
        targets: Vec<(i64, u64)>,
    },
    Rebuild,
}

/// Sort entries (priority first, then the default order) and group them into sections,
/// dropping hidden collections and empty Favourites (`album-filters.ts`).
fn sort_and_section(albums: &mut [AlbumEntry]) -> Vec<SectionList> {
    albums.sort_by(|a, b| SortBy::compare(a, b, SortBy::DEFAULT));
    let mut sections: Vec<SectionList> = Section::ALL
        .iter()
        .map(|section| SectionList {
            section: *section,
            indices: Vec::new(),
        })
        .collect();
    for (index, album) in albums.iter().enumerate() {
        if album.kind == AlbumKind::Favourites && album.file_count == 0 {
            continue;
        }
        let Some(section) = album.kind.section() else {
            continue;
        };
        sections[section as usize].indices.push(index);
    }
    sections
}

fn relayout(data: &mut ReadyData) {
    let Some(viewport) = data.viewport else {
        data.layout = LayoutState::Unmeasured;
        return;
    };
    let (tile, gap, _) = tile_metrics(viewport.narrow);
    let columns = columns_for(viewport.width, tile, gap);
    let target = cover_target_px(tile, viewport.scale);
    if target != data.covers.target_px {
        data.covers.entries.clear();
        data.covers.reserved = 0;
        data.covers.target_px = target;
    }
    if layout_key(&data.layout) != Some((columns, tile)) {
        data.layout = LayoutState::Measured(Layout {
            rows: build_rows(&data.sections, columns),
            columns,
            tile,
        });
    }
}

/// The layout's column count and tile edge, for rebuild detection.
fn layout_key(layout: &LayoutState) -> Option<(usize, f32)> {
    match layout {
        LayoutState::Measured(layout) => Some((layout.columns, layout.tile)),
        LayoutState::Unmeasured => None,
    }
}

/// Cancellation targets for the pool: `(id, token)` pairs for the in-flight decodes.
fn cancel_targets(covers: &Covers) -> Vec<(i64, u64)> {
    covers
        .decoding()
        .into_iter()
        .map(|(id, _, token)| (id, token))
        .collect()
}

/// Drop offscreen `Ready` covers until one more cover fits, releasing their handles and
/// reservations (sorted ids keep eviction deterministic; the admission below emits the
/// `Rebuild` that drops the evicted handles from the view, checklist #46).
fn evict_offscreen_ready(data: &mut ReadyData, wanted: &HashSet<i64>, cost: usize) {
    let mut offscreen: Vec<i64> = data
        .covers
        .entries
        .iter()
        .filter(|(id, cover)| !wanted.contains(id) && matches!(cover.state, CoverState::Ready { .. }))
        .map(|(id, _)| *id)
        .collect();
    offscreen.sort_unstable();
    for id in offscreen {
        if data.covers.entries.len() < MAX_COVER_ENTRIES && data.covers.reserved + cost <= MAX_COVER_BYTES {
            break;
        }
        if let Some(CoverState::Ready { bytes }) = data.covers.entries.remove(&id).map(|cover| cover.state) {
            data.covers.reserved = data.covers.reserved.saturating_sub(bytes);
        }
    }
}

/// Admit covers for albums in the visible rows and cancel decodes that scrolled away. Runs
/// after every `Ready` event, so a stale answer never suppresses admission.
fn admit(data: &mut ReadyData, fx: &mut Vec<AlbumsEffect>) {
    let (LayoutState::Measured(layout), Some(visible)) = (&data.layout, &data.visible) else {
        return;
    };
    let mut wanted: HashSet<i64> = HashSet::new();
    let rows = &layout.rows[visible.start.min(layout.rows.len())..visible.end.min(layout.rows.len())];
    for row in rows {
        let AlbumRow::TileRow(indices) = row else {
            continue;
        };
        for index in indices {
            let album = &data.albums[*index];
            if album.cover_file_id.is_some() {
                wanted.insert(album.id);
            }
        }
    }
    let stale: Vec<(i64, u64)> = data
        .covers
        .entries
        .iter()
        .filter_map(|(id, cover)| match cover.state {
            CoverState::Decoding { token, .. } if !wanted.contains(id) => Some((*id, token)),
            CoverState::Decoding { .. } => None,
            CoverState::Absent => None,
            CoverState::Ready { .. } => None,
            CoverState::Failed => None,
        })
        .collect();
    let cancelled = !stale.is_empty();
    if cancelled {
        fx.push(AlbumsEffect::CancelCovers { targets: stale });
    }
    let cost = cover_cost(data.covers.target_px);
    let mut admitted = false;
    // `HashSet` iteration is nondeterministic; visit in album order so the admitted set is
    // stable for a given visible window.
    let mut wanted: Vec<i64> = wanted.into_iter().collect();
    wanted.sort_unstable();
    let wanted_set: HashSet<i64> = wanted.iter().copied().collect();
    for id in wanted {
        let absent = matches!(
            data.covers.entries.get(&id).map(|cover| &cover.state),
            None | Some(CoverState::Absent)
        );
        if !absent {
            continue;
        }
        if data.covers.entries.len() >= MAX_COVER_ENTRIES || data.covers.reserved + cost > MAX_COVER_BYTES {
            // No room: evict offscreen Ready covers until this one fits (see
            // `evict_offscreen_ready`).
            evict_offscreen_ready(data, &wanted_set, cost);
            if data.covers.entries.len() >= MAX_COVER_ENTRIES || data.covers.reserved + cost > MAX_COVER_BYTES {
                continue;
            }
        }
        let album = data.albums.iter().find(|album| album.id == id);
        let Some(seed) = album.and_then(|album| album.cover_file_id) else {
            continue;
        };
        let token = data.covers.next_token;
        data.covers.next_token += 1;
        let generation = data.covers.generation;
        data.covers.entries.insert(
            id,
            Cover {
                pixels: Pixels::new(),
                state: CoverState::Decoding { generation, token },
            },
        );
        data.covers.reserved += cost;
        fx.push(AlbumsEffect::Decode(Job {
            id,
            generation,
            token,
            target_px: data.covers.target_px.max(1),
            source: JobSource::Synthetic { seed: seed as u64 },
        }));
        admitted = true;
    }
    if admitted || cancelled {
        fx.push(AlbumsEffect::Rebuild);
    }
}

fn ready_data(attempt: u64, mut albums: Vec<AlbumEntry>, generation: u64) -> Option<ReadyData> {
    let sections = sort_and_section(&mut albums);
    if sections.iter().all(|list| list.indices.is_empty()) {
        return None;
    }
    let mut covers = Covers::new(cover_target_px(tile_metrics(false).0, 1.0));
    covers.generation = generation;
    Some(ReadyData {
        attempt,
        albums,
        sections,
        viewport: None,
        layout: LayoutState::Unmeasured,
        visible: None,
        covers,
    })
}

fn loaded(state: &mut AlbumsState, attempt: u64, albums: Vec<AlbumEntry>, generation: u64, viewport: Option<Viewport>) {
    // Every load fences off the list it replaces: the generation moves on even when the
    // answered load was issued before the current one.
    let generation = generation.saturating_add(1);
    match ready_data(attempt, albums, generation) {
        Some(mut data) => {
            // The entering state's viewport lays the new list out immediately; without
            // one the first `Resized` does.
            data.viewport = viewport;
            relayout(&mut data);
            *state = AlbumsState::Ready(data);
        }
        None => {
            *state = AlbumsState::Empty {
                attempt,
                viewport,
                generation,
            }
        }
    }
}

/// The total transition table: every state × event pair is written out. Unhandled pairs
/// return no effects; async answers carry their attempt (and cover answers their
/// generation + token) and stale ones change nothing. Post-transition `Ready` work
/// (layout, cover admission) runs in [`after_step`], shared by every arm.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut AlbumsState, event: AlbumsEvent) -> Vec<AlbumsEffect> {
    match event {
        AlbumsEvent::AlbumsLoaded { attempt, albums } => match state {
            AlbumsState::Loading {
                attempt: live,
                viewport,
                generation,
            }
            | AlbumsState::Empty {
                attempt: live,
                viewport,
                generation,
            }
            | AlbumsState::Failed {
                attempt: live,
                viewport,
                generation,
                ..
            } => {
                if *live != attempt {
                    return Vec::new();
                }
                let viewport = *viewport;
                let generation = *generation;
                loaded(state, attempt, albums, generation, viewport);
                vec![AlbumsEffect::Rebuild]
            }
            AlbumsState::Ready(old) => {
                // A reload drops every cover handle and fences the generation on; the tail
                // re-admits the visible covers (checklist #46). Older attempts change nothing.
                if attempt < old.attempt {
                    return Vec::new();
                }
                let viewport = old.viewport;
                let generation = old.covers.generation.saturating_add(1);
                let cancels = cancel_targets(&old.covers);
                match ready_data(attempt, albums, generation) {
                    Some(mut data) => {
                        data.viewport = viewport;
                        relayout(&mut data);
                        *state = AlbumsState::Ready(data);
                    }
                    None => {
                        *state = AlbumsState::Empty {
                            attempt,
                            viewport,
                            generation,
                        }
                    }
                }
                let mut fx = vec![AlbumsEffect::Rebuild];
                if !cancels.is_empty() {
                    fx.push(AlbumsEffect::CancelCovers { targets: cancels });
                }
                fx
            }
        },
        AlbumsEvent::AlbumsFailed { attempt, message } => match state {
            AlbumsState::Loading {
                attempt: live,
                viewport,
                generation,
            }
            | AlbumsState::Empty {
                attempt: live,
                viewport,
                generation,
            }
            | AlbumsState::Failed {
                attempt: live,
                viewport,
                generation,
                ..
            } => {
                if *live != attempt {
                    return Vec::new();
                }
                let viewport = *viewport;
                let generation = *generation;
                *state = AlbumsState::Failed {
                    attempt,
                    message,
                    viewport,
                    generation,
                };
                vec![AlbumsEffect::Rebuild]
            }
            // A failed reload keeps the shown list (the gallery keeps cached timelines
            // behind its sync banner the same way); only an empty-cache failure surfaces.
            AlbumsState::Ready(_) => Vec::new(),
        },
        AlbumsEvent::Retry => match state {
            AlbumsState::Failed {
                attempt,
                viewport,
                generation,
                ..
            } => {
                let next = *attempt + 1;
                let viewport = *viewport;
                let generation = *generation;
                *state = AlbumsState::Loading {
                    attempt: next,
                    viewport,
                    generation,
                };
                vec![AlbumsEffect::Rebuild]
            }
            AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Ready(_) => Vec::new(),
        },
        AlbumsEvent::SelectAlbum(id) => match state {
            AlbumsState::Ready(data) => {
                if data.albums.iter().any(|album| album.id == id) {
                    vec![AlbumsEffect::OpenAlbum(id)]
                } else {
                    Vec::new()
                }
            }
            AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
        },
        AlbumsEvent::Resized { width, scale, narrow } => match state {
            AlbumsState::Ready(data) => {
                let viewport = Viewport { width, scale, narrow };
                if data.viewport == Some(viewport) {
                    return Vec::new();
                }
                data.viewport = Some(viewport);
                let mut fx = Vec::new();
                let (tile, _, _) = tile_metrics(narrow);
                let target = cover_target_px(tile, scale);
                if target != data.covers.target_px {
                    let cancels = cancel_targets(&data.covers);
                    data.covers.entries.clear();
                    data.covers.reserved = 0;
                    data.covers.target_px = target;
                    if !cancels.is_empty() {
                        fx.push(AlbumsEffect::CancelCovers { targets: cancels });
                    }
                }
                let before = layout_key(&data.layout);
                relayout(data);
                if before != layout_key(&data.layout) {
                    fx.push(AlbumsEffect::Rebuild);
                }
                fx
            }
            AlbumsState::Loading { viewport, .. }
            | AlbumsState::Empty { viewport, .. }
            | AlbumsState::Failed { viewport, .. } => {
                *viewport = Some(Viewport { width, scale, narrow });
                Vec::new()
            }
        },
        AlbumsEvent::VisibleRows(range) => match state {
            AlbumsState::Ready(data) => {
                data.visible = Some(range);
                Vec::new()
            }
            AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
        },
        AlbumsEvent::CoverDecoded {
            id,
            generation,
            token,
            result,
        } => match state {
            AlbumsState::Ready(data) => {
                let live = matches!(
                    data.covers.entries.get(&id).map(|cover| &cover.state),
                    Some(CoverState::Decoding { generation: g, token: t })
                        if *g == generation && *t == token
                );
                if !live {
                    return Vec::new();
                }
                let cost = cover_cost(data.covers.target_px);
                match result {
                    Ok(image) => {
                        let cover = data.covers.entries.get_mut(&id);
                        let Some(cover) = cover else {
                            return Vec::new();
                        };
                        cover.state = CoverState::Ready { bytes: cost };
                        vec![AlbumsEffect::Paint {
                            pixels: cover.pixels.clone(),
                            image,
                        }]
                    }
                    Err(_) => {
                        let cover = data.covers.entries.get_mut(&id);
                        let Some(cover) = cover else {
                            return Vec::new();
                        };
                        data.covers.reserved = data.covers.reserved.saturating_sub(cost);
                        cover.state = CoverState::Failed;
                        vec![AlbumsEffect::Rebuild]
                    }
                }
            }
            AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
        },
        AlbumsEvent::CoverDropped {
            id,
            generation,
            token,
            reason,
        } => match state {
            AlbumsState::Ready(data) => {
                let live = matches!(
                    data.covers.entries.get(&id).map(|cover| &cover.state),
                    Some(CoverState::Decoding { generation: g, token: t })
                        if *g == generation && *t == token
                );
                if !live {
                    return Vec::new();
                }
                match reason {
                    // Our own cancel or a superseded generation retires the attempt without
                    // consuming a retry; a saturated pool or a shutdown fails the cover
                    // closed rather than spinning without a timer. Either way the late
                    // answer mismatches afterwards.
                    DropReason::Cancelled | DropReason::Stale | DropReason::Budget | DropReason::Closed => {
                        let cost = cover_cost(data.covers.target_px);
                        let cover = data.covers.entries.get_mut(&id);
                        let Some(cover) = cover else {
                            return Vec::new();
                        };
                        data.covers.reserved = data.covers.reserved.saturating_sub(cost);
                        match reason {
                            DropReason::Cancelled | DropReason::Stale => {
                                cover.state = CoverState::Absent;
                                Vec::new()
                            }
                            DropReason::Budget | DropReason::Closed => {
                                cover.state = CoverState::Failed;
                                vec![AlbumsEffect::Rebuild]
                            }
                        }
                    }
                }
            }
            AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
        },
    }
}

/// Post-transition work for `Ready`: lay out once the viewport is known and admit the
/// visible covers. Separated from [`step`] so every `Ready` arm shares it.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn after_step(state: &mut AlbumsState) -> Vec<AlbumsEffect> {
    let AlbumsState::Ready(data) = state else {
        return Vec::new();
    };
    if matches!(data.layout, LayoutState::Unmeasured) {
        relayout(data);
    }
    let mut fx = Vec::new();
    admit(data, &mut fx);
    fx
}

/// Run [`step`] then [`after_step`]: the transition plus layout and cover admission.
pub fn advance(state: &mut AlbumsState, event: AlbumsEvent) -> Vec<AlbumsEffect> {
    let mut fx = step(state, event);
    fx.extend(after_step(state));
    fx
}
