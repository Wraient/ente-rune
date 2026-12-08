//! The Albums overview state machine and its pure transition, [`step`].
//!
//! Mirrors Electron at ente rev `82415edd` (`AlbumsOverview.tsx`, `AlbumTile.tsx`,
//! `AlbumsNavigation.tsx`, `CollectionsSortOptions.tsx`, `album-filters.ts:32-57`,
//! `collection-summary.ts:69-119`, `use-gallery-preferences.ts:29`): three groups, 140 pt
//! tile grid (104 pt compact), covers with name and count, `updation-time-desc` default sort,
//! and empty/Retry states.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use ente_media::{DecodeError, DropReason, Job, Rgba};
use rune::Pixels;

use crate::covers::{cover_cost, cover_target_px, live_cover};
use crate::layout::{build_rows, columns_for};

pub use crate::covers::{Cover, CoverState, Covers};
pub use crate::layout::{AlbumRow, Layout, LayoutState, Viewport, tile_metrics};

/// View-model input for one album row; `Command::Query(Albums)` maps onto this.
///
/// Input contract: the engine slice feeds only overview-eligible summaries. Archived,
/// system (except the positive-id uncategorized collection), quickLink and trash
/// pseudo-collections never arrive here: the overview's `ente` filter excludes system,
/// uncategorized, quickLink, archived and empty favourites
/// (`web/apps/photos/src/utils/album-filters.ts:38-44`), and the navigation eligibility
/// additionally drops the uncategorized placeholder, hidden, archive and trash pseudo ids
/// (`use-album-navigation-data.ts:34-44`, `collection-summary.ts:30-41`). This core
/// additionally drops `Hidden` collections and empty `Favourites` itself (see below).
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
    /// `CollectionSummary.updationTime`; `None` sorts as 0 (`collection-summary.ts:115-117`).
    pub updated_us: Option<i64>,
}

/// Overview group (`album-filters.ts:32-57`): owned albums in "Ente", outgoing/linked shares
/// in "Shared by you", incoming shares in "Shared with you". `Hidden` (the default-hidden
/// collections, `collection.ts:1282`) is excluded here; archived, system, quickLink and
/// trash never reach this type (see the [`AlbumEntry`] contract above).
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
    /// Grouped with owned albums since there is no sidebar shortcut (`docs/design/albums.md`).
    Uncategorized,
    /// Default-hidden collections: excluded from the overview.
    Hidden,
}

impl AlbumKind {
    /// Sort precedence (`collection-summary.ts:69-74`): favorites 8, pinned 7, other 0.
    /// A pinned favourite sorts as pinned: the summary assigns `favorites` first, then the
    /// pinned magic-metadata order overwrites it with `pinned`
    /// (`web/apps/photos/src/components/gallery/reducer.ts:1006-1017`).
    fn priority(self, pinned: bool) -> u8 {
        if pinned {
            return 7;
        }
        match self {
            AlbumKind::Favourites => 8,
            AlbumKind::Album
            | AlbumKind::SharedByMe
            | AlbumKind::SharedWithMe
            | AlbumKind::Uncategorized
            | AlbumKind::Hidden => 0,
        }
    }

    /// The overview sections this kind renders in; empty when hidden. The "ente" group keeps
    /// shares in both directions (`album-filters.ts:38-44` excludes only system,
    /// uncategorized, quickLink, archived and empty favourites), so shares list twice.
    pub(crate) fn sections(self) -> &'static [Section] {
        match self {
            AlbumKind::Favourites | AlbumKind::Album | AlbumKind::Uncategorized => &[Section::Mine],
            AlbumKind::SharedByMe => &[Section::Mine, Section::SharedByMe],
            AlbumKind::SharedWithMe => &[Section::Mine, Section::SharedWithYou],
            AlbumKind::Hidden => &[],
        }
    }
}

/// Overview section (`AlbumsOverview.tsx:88-93`, `album-filters.ts:14-24`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Mine,
    SharedByMe,
    SharedWithYou,
}

impl Section {
    pub const ALL: [Section; 3] = [Section::Mine, Section::SharedByMe, Section::SharedWithYou];
}

/// Album sort order (`collection-summary.ts:57-66`).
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
    /// Default sort (`use-gallery-preferences.ts:29`).
    pub const DEFAULT: SortBy = SortBy::UpdatedDesc;

    fn compare(a: &AlbumEntry, b: &AlbumEntry, by: SortBy) -> std::cmp::Ordering {
        // Priority first, then selected order (`use-album-navigation-data.ts:37-40`).
        let priority = b.kind.priority(b.pinned).cmp(&a.kind.priority(a.pinned));
        if priority != std::cmp::Ordering::Equal {
            return priority;
        }
        let order = match by {
            // Case-folded code points (fixtures are ASCII; locale collation is a tracked gap).
            SortBy::NameAsc => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortBy::NameDesc => b.name.to_lowercase().cmp(&a.name.to_lowercase()),
            // Collection ids increase with creation time (`collection-summary.ts:103`).
            SortBy::CreatedAsc => a.id.cmp(&b.id),
            SortBy::CreatedDesc => b.id.cmp(&a.id),
            SortBy::UpdatedAsc => a.updated_us.unwrap_or(0).cmp(&b.updated_us.unwrap_or(0)),
            SortBy::UpdatedDesc => b.updated_us.unwrap_or(0).cmp(&a.updated_us.unwrap_or(0)),
        };
        order.then_with(|| a.id.cmp(&b.id))
    }
}

/// The three `CollectionsSortOptions` categories (`CollectionsSortOptions.tsx:14-58`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortCategory {
    Name,
    Created,
    Updated,
}

impl SortCategory {
    pub const ALL: [SortCategory; 3] = [SortCategory::Name, SortCategory::Created, SortCategory::Updated];

    /// Menu label (en-US translation.json:704-706).
    pub fn label(self) -> &'static str {
        match self {
            SortCategory::Name => "Name",
            SortCategory::Created => "Created",
            SortCategory::Updated => "Updated",
        }
    }

    /// The category's direction when picked while inactive (`SortOptions.tsx:20-25,53-62`).
    pub fn default_sort(self) -> SortBy {
        match self {
            SortCategory::Name => SortBy::NameAsc,
            SortCategory::Created => SortBy::CreatedDesc,
            SortCategory::Updated => SortBy::UpdatedDesc,
        }
    }
}

impl SortBy {
    pub fn category(self) -> SortCategory {
        match self {
            SortBy::NameAsc | SortBy::NameDesc => SortCategory::Name,
            SortBy::CreatedAsc | SortBy::CreatedDesc => SortCategory::Created,
            SortBy::UpdatedAsc | SortBy::UpdatedDesc => SortCategory::Updated,
        }
    }

    pub fn ascending(self) -> bool {
        match self {
            SortBy::NameAsc | SortBy::CreatedAsc | SortBy::UpdatedAsc => true,
            SortBy::NameDesc | SortBy::CreatedDesc | SortBy::UpdatedDesc => false,
        }
    }

    /// The same category's other direction (an active menu pick).
    pub fn flipped(self) -> SortBy {
        match self {
            SortBy::NameAsc => SortBy::NameDesc,
            SortBy::NameDesc => SortBy::NameAsc,
            SortBy::CreatedAsc => SortBy::CreatedDesc,
            SortBy::CreatedDesc => SortBy::CreatedAsc,
            SortBy::UpdatedAsc => SortBy::UpdatedDesc,
            SortBy::UpdatedDesc => SortBy::UpdatedAsc,
        }
    }
}

/// Most albums one overview load admits: sections, rows and cover entries are all
/// unbounded vectors, so a pathological sync must fail closed into `Failed` (an explicit
/// state, checklist #14) rather than build them without a bound. 8192 is far above a real
/// library (Electron renders thousands) while keeping the row vectors small.
pub const MAX_ALBUMS: usize = 8_192;

/// One section's albums as indices into [`ReadyData::albums`].
pub struct SectionList {
    pub section: Section,
    pub indices: Vec<usize>,
}

/// The background reload a `Ready` list minted and has not answered. Two `Reload`s before an
/// answer must mint different attempts (issue #126); only the latest minted answer is fresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReloadState {
    /// No reload in flight; `issued` is the last attempt minted, never below the shown one.
    Idle {
        issued: u64,
    },
    InFlight {
        attempt: u64,
    },
}

pub struct ReadyData {
    /// The attempt whose list is shown; answers at or below it are stale.
    pub attempt: u64,
    pub reload: ReloadState,
    pub sort_by: SortBy,
    pub albums: Vec<AlbumEntry>,
    pub sections: Vec<SectionList>,
    pub viewport: Option<Viewport>,
    pub layout: LayoutState,
    /// Rows the viewport shows; `None` until the list first reports them.
    pub visible: Option<Range<usize>>,
    pub covers: Covers,
}

/// Overview phase. Every phase retains the last viewport, cover generation and chosen sort
/// so loads lay out immediately, reloads fence stale pool replies and the sort preference
/// survives an empty or failed list (Electron persists it, `use-gallery-preferences.ts:28-29`).
pub enum AlbumsState {
    Loading {
        attempt: u64,
        viewport: Option<Viewport>,
        generation: u64,
        sort_by: SortBy,
        visible: Option<Range<usize>>,
    },
    Ready(ReadyData),
    Empty {
        attempt: u64,
        viewport: Option<Viewport>,
        generation: u64,
        sort_by: SortBy,
        visible: Option<Range<usize>>,
    },
    Failed {
        attempt: u64,
        message: String,
        viewport: Option<Viewport>,
        generation: u64,
        sort_by: SortBy,
        visible: Option<Range<usize>>,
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
    /// Reload trigger (pull-to-refresh, window focus): mints the next attempt and emits
    /// `Load`. `Ready` stays behind the shown list (only a higher answer is fresh);
    /// `Empty`/`Failed` load like `Retry`.
    Reload,
    Retry,
    SelectAlbum(i64),
    ChangeSort(SortBy),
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
    /// Run the album query for this attempt; its answer arrives as `AlbumsLoaded`/`AlbumsFailed`.
    Load {
        attempt: u64,
    },
    /// A tile press; the album page slice consumes it.
    OpenAlbum(i64),
    /// Submit a cover decode to the pool.
    Decode(Job),
    /// Install decoded pixels on the cover's handle (view drops clones on `Rebuild`,
    /// checklist #46).
    Paint {
        pixels: Pixels,
        image: Rgba,
    },
    /// Covers that left the visible rows or were superseded while decoding.
    CancelCovers {
        targets: Vec<(i64, u64)>,
    },
    Rebuild,
}

/// Sort entries and partition into the three sections, dropping hidden collections and
/// empty Favourites (`album-filters.ts:38-44`).
/// Whether the overview shows `album`: hidden kinds and an empty Favourites never show.
fn shown(album: &AlbumEntry) -> bool {
    !album.kind.sections().is_empty() && !(album.kind == AlbumKind::Favourites && album.file_count == 0)
}

fn sort_and_section(albums: &mut [AlbumEntry], by: SortBy) -> Vec<SectionList> {
    albums.sort_by(|a, b| SortBy::compare(a, b, by));
    let mut sections: Vec<SectionList> = Section::ALL
        .iter()
        .map(|section| SectionList {
            section: *section,
            indices: Vec::new(),
        })
        .collect();
    for (index, album) in albums.iter().enumerate() {
        if !shown(album) {
            continue;
        }
        for section in album.kind.sections() {
            sections[*section as usize].indices.push(index);
        }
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

fn layout_key(layout: &LayoutState) -> Option<(usize, f32)> {
    match layout {
        LayoutState::Measured(layout) => Some((layout.columns, layout.tile)),
        LayoutState::Unmeasured => None,
    }
}

fn ready_data(attempt: u64, sort_by: SortBy, mut albums: Vec<AlbumEntry>, covers: Covers) -> Option<ReadyData> {
    let sections = sort_and_section(&mut albums, sort_by);
    if sections.iter().all(|list| list.indices.is_empty()) {
        return None;
    }
    Some(ReadyData {
        attempt,
        reload: ReloadState::Idle { issued: attempt },
        sort_by,
        albums,
        sections,
        viewport: None,
        layout: LayoutState::Unmeasured,
        visible: None,
        covers,
    })
}

fn apply_loaded(
    state: &mut AlbumsState,
    attempt: u64,
    sort_by: SortBy,
    albums: Vec<AlbumEntry>,
    covers: Covers,
    viewport: Option<Viewport>,
    visible: Option<Range<usize>>,
) {
    let generation = covers.generation;
    match ready_data(attempt, sort_by, albums, covers) {
        Some(mut data) => {
            data.viewport = viewport;
            data.visible = visible;
            relayout(&mut data);
            *state = AlbumsState::Ready(data);
        }
        None => {
            *state = AlbumsState::Empty {
                attempt,
                viewport,
                visible,
                generation,
                sort_by,
            }
        }
    }
}

/// Total transition table over every state × event pair (no wildcard arms).
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut AlbumsState, event: AlbumsEvent) -> Vec<AlbumsEffect> {
    match event {
        AlbumsEvent::AlbumsLoaded { attempt, albums } => match state {
            AlbumsState::Loading {
                attempt: live,
                viewport,
                generation,
                sort_by,
                visible,
            } => {
                if *live != attempt {
                    return Vec::new();
                }
                let (viewport, generation, sort_by, visible) = (*viewport, *generation, *sort_by, visible.clone());
                if albums.len() > MAX_ALBUMS {
                    // A pathological list stays an explicit `Failed`, never a silent
                    // truncation (checklist #14); `Retry` re-runs the same load.
                    *state = AlbumsState::Failed {
                        attempt,
                        message: format!(
                            "too many albums: {} over the {MAX_ALBUMS} admission bound",
                            albums.len()
                        ),
                        viewport,
                        generation,
                        sort_by,
                        visible,
                    };
                    return vec![AlbumsEffect::Rebuild];
                }
                let covers = {
                    // Fresh covers: the bumped generation fences pre-load pool answers.
                    let mut fresh = Covers::new(cover_target_px(tile_metrics(false).0, 1.0));
                    fresh.generation = generation.saturating_add(1);
                    fresh
                };
                apply_loaded(state, attempt, sort_by, albums, covers, viewport, visible);
                vec![AlbumsEffect::Rebuild]
            }
            // Settled lists ignore late answers for their stored attempt: `Empty` and
            // `Failed` keep the attempt only to mint the next one (`Reload`/`Retry`), so a
            // delayed failure cannot turn `Empty` into `Failed` nor a delayed success
            // refill `Failed` behind the shown state (round-2 review).
            AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
            AlbumsState::Ready(old) => {
                // Only the answer for the latest attempt `Reload` minted is fresh (#126):
                // a duplicate of the shown list, or an answer whose reload was superseded
                // by a later `Reload`, changes nothing.
                let ReloadState::InFlight { attempt: minted } = old.reload else {
                    return Vec::new();
                };
                if attempt != minted {
                    return Vec::new();
                }
                old.reload = ReloadState::Idle { issued: minted };
                // A failed background reload keeps the shown list (the `AlbumsFailed`
                // precedent below).
                if albums.len() > MAX_ALBUMS {
                    return Vec::new();
                }
                let (viewport, visible, sort_by) = (old.viewport, old.visible.clone(), old.sort_by);
                // F1: keep covers whose album still names the same cover file, so an
                // identical reload cancels and admits nothing (gallery tombstone
                // precedent, decisions #16); the delta is cancelled/admitted only.
                // Only displayable albums keep their entries: a cover for an album that
                // left the overview (hidden on reload) must cancel instead of holding
                // its decode (round-2 review).
                let mut old_files: HashMap<i64, Option<i64>> = HashMap::with_capacity(old.albums.len());
                for album in &old.albums {
                    old_files.insert(album.id, album.cover_file_id);
                }
                let keep: HashSet<i64> = albums
                    .iter()
                    .filter(|album| shown(album) && old_files.get(&album.id) == Some(&album.cover_file_id))
                    .map(|album| album.id)
                    .collect();
                let lands_empty = !albums.iter().any(shown);
                let placeholder = Covers::new(old.covers.target_px);
                let old_covers = std::mem::replace(&mut old.covers, placeholder);
                let (covers, cancels) = old_covers.carry_kept_or_discard(&keep, lands_empty);
                apply_loaded(state, attempt, sort_by, albums, covers, viewport, visible);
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
                sort_by,
                visible,
            } => {
                if *live != attempt {
                    return Vec::new();
                }
                *state = AlbumsState::Failed {
                    attempt,
                    message,
                    viewport: *viewport,
                    generation: *generation,
                    sort_by: *sort_by,
                    visible: visible.clone(),
                };
                vec![AlbumsEffect::Rebuild]
            }
            // Settled lists ignore late answers (round-2 review): only `Loading`
            // authorizes a reply; `Reload`/`Retry` mint the next attempt.
            AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
            // Keep the shown list on a failed background reload. The matching failure
            // retires the minted attempt so a later `Reload` does not skip a number.
            AlbumsState::Ready(data) => {
                if let ReloadState::InFlight { attempt: minted } = data.reload
                    && attempt == minted
                {
                    // Keep the issuance high-water mark so the next reload is newer than
                    // every mint so far (a delayed older answer stays stale).
                    data.reload = ReloadState::Idle { issued: minted };
                }
                Vec::new()
            }
        },
        AlbumsEvent::Reload => match state {
            // A load is already in flight; one flight at a time.
            AlbumsState::Loading { .. } => Vec::new(),
            // Mint the next attempt above both the shown list and any reload already in
            // flight, and remember it: a second `Reload` before an answer must not reuse
            // the first mint (#126). Only the latest minted answer is fresh.
            AlbumsState::Ready(data) => {
                let attempt = match data.reload {
                    ReloadState::Idle { issued } => issued,
                    ReloadState::InFlight { attempt } => attempt,
                }
                .saturating_add(1);
                data.reload = ReloadState::InFlight { attempt };
                vec![AlbumsEffect::Load { attempt }]
            }
            // Empty and Failed reload into `Loading` through the same path as `Retry`.
            AlbumsState::Empty {
                attempt,
                viewport,
                generation,
                sort_by,
                visible,
            }
            | AlbumsState::Failed {
                attempt,
                viewport,
                generation,
                sort_by,
                visible,
                ..
            } => {
                let attempt = attempt.saturating_add(1);
                *state = AlbumsState::Loading {
                    attempt,
                    viewport: *viewport,
                    generation: *generation,
                    sort_by: *sort_by,
                    visible: visible.clone(),
                };
                vec![AlbumsEffect::Load { attempt }, AlbumsEffect::Rebuild]
            }
        },
        AlbumsEvent::Retry => match state {
            AlbumsState::Failed {
                attempt,
                viewport,
                generation,
                sort_by,
                visible,
                ..
            } => {
                let attempt = (*attempt).saturating_add(1);
                *state = AlbumsState::Loading {
                    attempt,
                    viewport: *viewport,
                    generation: *generation,
                    sort_by: *sort_by,
                    visible: visible.clone(),
                };
                vec![AlbumsEffect::Load { attempt }, AlbumsEffect::Rebuild]
            }
            AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Ready(_) => Vec::new(),
        },
        AlbumsEvent::SelectAlbum(id) => match state {
            AlbumsState::Ready(data) => {
                if data
                    .sections
                    .iter()
                    .flat_map(|section| &section.indices)
                    .any(|&index| data.albums[index].id == id)
                {
                    vec![AlbumsEffect::OpenAlbum(id)]
                } else {
                    Vec::new()
                }
            }
            AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
        },
        AlbumsEvent::ChangeSort(sort_by) => match state {
            AlbumsState::Ready(data) => {
                if data.sort_by == sort_by {
                    return Vec::new();
                }
                data.sort_by = sort_by;
                data.sections = sort_and_section(&mut data.albums, sort_by);
                data.layout = LayoutState::Unmeasured;
                relayout(data);
                vec![AlbumsEffect::Rebuild]
            }
            AlbumsState::Loading { sort_by: live, .. }
            | AlbumsState::Empty { sort_by: live, .. }
            | AlbumsState::Failed { sort_by: live, .. } => {
                // A pre-load choice is kept, not dropped: Electron persists the sort in a
                // preference outside the list (`use-gallery-preferences.ts:28-29`), so the
                // next load already uses it. No repaint until there is a list to order.
                *live = sort_by;
                Vec::new()
            }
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
                let mut cleared = false;
                if target != data.covers.target_px {
                    let cancels = data.covers.cancel_targets();
                    cleared = !data.covers.entries.is_empty();
                    data.covers.entries.clear();
                    data.covers.reserved = 0;
                    data.covers.target_px = target;
                    if !cancels.is_empty() {
                        fx.push(AlbumsEffect::CancelCovers { targets: cancels });
                    }
                }
                let before = layout_key(&data.layout);
                relayout(data);
                if cleared || before != layout_key(&data.layout) {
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
                let cost = cover_cost(data.covers.target_px);
                let Some(cover) = live_cover(&mut data.covers.entries, id, generation, token) else {
                    return Vec::new();
                };
                if let CoverState::Cancelling { .. } = cover.state {
                    // Our own cancel lost the race: drop the pixels, readmit when visible.
                    data.covers.reserved = data.covers.reserved.saturating_sub(cost);
                    cover.state = CoverState::Absent;
                    return Vec::new();
                }
                match result {
                    Ok(image) => {
                        cover.state = CoverState::Ready { bytes: cost };
                        vec![AlbumsEffect::Paint {
                            pixels: cover.pixels.clone(),
                            image,
                        }]
                    }
                    Err(_) => {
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
                let cost = cover_cost(data.covers.target_px);
                let Some(cover) = live_cover(&mut data.covers.entries, id, generation, token) else {
                    return Vec::new();
                };
                data.covers.reserved = data.covers.reserved.saturating_sub(cost);
                if let CoverState::Cancelling { .. } = cover.state {
                    cover.state = CoverState::Absent;
                    return Vec::new();
                }
                // The pool services synthesize this `Budget` answer for a refused submit,
                // so the cover fails closed instead of wedging in `Decoding` (F6).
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
            AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
        },
    }
}

/// Post-transition work for `Ready`: lay out if unmeasured and admit visible covers.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn after_step(state: &mut AlbumsState) -> Vec<AlbumsEffect> {
    let AlbumsState::Ready(data) = state else {
        return Vec::new();
    };
    if matches!(data.layout, LayoutState::Unmeasured) {
        relayout(data);
    }
    let mut fx = Vec::new();
    crate::admission::admit(data, &mut fx);
    fx
}

/// Run [`step`] then [`after_step`]: the transition plus layout and cover admission.
pub fn advance(state: &mut AlbumsState, event: AlbumsEvent) -> Vec<AlbumsEffect> {
    let mut fx = step(state, event);
    fx.extend(after_step(state));
    fx
}
