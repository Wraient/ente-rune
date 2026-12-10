//! Trash and Archive screens over the merged [`crate::machine`] state machines and the
//! [`crate::archive`] screen machine.
//!
//! Official behaviour at rev `82415edd`: the trashed-file grid carries a per-tile relative
//! `deleteBy` overlay (`web/apps/photos/src/components/FileList.tsx:1215,1278`, formatted by
//! `formattedDateRelative` in `web/packages/base/i18n-date.ts:65`); the Empty trash button shows
//! only when trash is non-empty and is disabled while a selection is active
//! (`web/apps/photos/src/components/collections/CollectionHeader.tsx:935,784`); confirming it
//! asks `Empty trash?` / `These files will be permanently deleted from your Ente account.` /
//! `Empty trash` (`CollectionHeader.tsx:354-364`, `translation.json:692-694`); a trash selection
//! offers exactly Restore and Delete permanently (`web/apps/photos/src/utils/file-actions.ts:104`),
//! where Restore opens the album selector with no dialog (`SelectedFileOptions.tsx:129-133`,
//! title `Restore to album`, `translation.json:667`) and Delete permanently asks
//! `Delete immediately?` / `Selected files will be permanently deleted from your Ente account.`
//! / `Delete` (`SelectedFileOptions.tsx:136-144`, `translation.json:221-222,225`); an archive
//! selection offers Unarchive (`file-actions.ts:168-170`, label `translation.json:677`); empty
//! lists show the duck `Nothing to see here` state (`FileList.tsx:373-385`,
//! `AlbumEmptyState.tsx:9-119`, `translation.json:70`). Move to trash asks first
//! (`trash_items_title/message`, `translation.json:215-218`) with `Move to trash`
//! (`translation.json:687`); the shared confirmation widget covers that kind too.
//!
//! Both screens share [`Screen<V>`], generic over the paging machine. Selection is data, not
//! modes: the host clears it when the file-ops machine returns to `Idle` on success
//! (`docs/design/trash-archive.md` §UI machines).

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use ente_sync::{FileKind as SyncFileKind, TrashItem};
use ente_ui::icons;
use ente_ui::tokens::{Palette, radius, space, type_};
use rune::{Color, El, GrowthSpec, Icon, Pixels, ScrollSpec, col, el, icon, row, text};

use crate::archive::ArchiveViewState;
use crate::machine::{FileOpsEffect, FileOpsEvent, FileOpsState, SelectionFile, TrashViewEffect};
use crate::machine::{TrashViewEvent, TrashViewState};
use crate::step::{step_file_ops, step_trash_view};
use crate::widgets::{
    ScreenAction, action_button, archive_actions, empty_button, empty_confirm_dialog, empty_state, ops_dialog,
    selection_count,
};
use crate::widgets::{skeleton_grid, trash_actions};

/// Grid formula shared with the gallery (`thumbnail-grid-layout.ts` via
/// `ente-feature-gallery/src/layout.rs:12-18`): 4 pt gaps, 24 pt inline padding, 180 pt
/// unshrunk tiles, at least four columns.
pub fn columns_for(width: f32) -> usize {
    let fittable = (width.max(0.0) - 2.0 * space::GRID_PADDING + 4.0) / 184.0;
    (fittable.floor().max(0.0) as usize).max(4)
}

/// Tile edge for a container width and its column count.
pub fn tile_for(width: f32, columns: usize) -> f32 {
    let columns = columns.max(1) as f32;
    ((width.max(0.0) - 2.0 * space::GRID_PADDING - (columns - 1.0) * 4.0) / columns).max(1.0)
}

/// Row height: the tile plus the gap below it (`fileItemHeight`).
pub fn tile_row(tile: f32) -> f32 {
    tile + 4.0
}

/// Tile overlay label for a trashed file's `delete_by` (epoch microseconds), formatted like
/// `formattedDateRelative` (`i18n-date.ts:65`): the largest unit the elapsed time exceeds, so a
/// file deleted 29 days out reads `in 29 days`. `now_micros` is the viewer's own clock, matching
/// `Date.now()` in the official overlay.
pub fn days_left_label(delete_by: i64, now_micros: i64) -> String {
    const UNITS: &[(&str, &str, i64)] = &[
        ("year", "years", 365 * 24 * 60 * 60 * 1000),
        ("month", "months", 365 * 24 * 60 * 60 * 1000 / 12),
        ("day", "days", 24 * 60 * 60 * 1000),
        ("hour", "hours", 60 * 60 * 1000),
        ("minute", "minutes", 60 * 1000),
        ("second", "seconds", 1000),
    ];
    let elapsed_ms = delete_by / 1000 - now_micros / 1000;
    let magnitude = elapsed_ms.unsigned_abs();
    for (one, many, size) in UNITS {
        if magnitude > *size as u64 {
            let n = magnitude / *size as u64;
            let unit = if n == 1 { one } else { many };
            return if elapsed_ms >= 0 {
                format!("in {n} {unit}")
            } else {
                format!("{n} {unit} ago")
            };
        }
    }
    // Below one second official still divides by 1000 (`i18n-date.ts:65` falls through to
    // `format(elapsed / 1000, "second")`), so an exact second reads `in 1 second`, not `in 1000…`.
    let n = magnitude / 1000;
    let unit = if n == 1 { "second" } else { "seconds" };
    if elapsed_ms >= 0 {
        format!("in {n} {unit}")
    } else {
        format!("{n} {unit} ago")
    }
}

// ---------------------------------------------------------------------------
// Shared screen plumbing: one struct generic over the paging machine.
// ---------------------------------------------------------------------------

/// What a grid tile shows for one item: identity, the selection owner, the accessible name, an
/// optional kind badge (`FileList.tsx:1246-1253`) and an optional bottom overlay.
pub trait TileItem {
    fn tile_id(&self) -> i64;
    fn tile_owner(&self) -> i64;
    fn tile_title(&self) -> &str;
    fn tile_badge(&self) -> Option<&'static Icon>;
    /// Bottom overlay text, if any: trash formats `delete_by` against the viewer's clock.
    fn tile_overlay(&self, now_micros: i64) -> Option<String>;
}

impl TileItem for TrashItem {
    fn tile_id(&self) -> i64 {
        self.id
    }
    fn tile_owner(&self) -> i64 {
        self.owner_id
    }
    fn tile_title(&self) -> &str {
        &self.title
    }
    fn tile_badge(&self) -> Option<&'static Icon> {
        match self.kind {
            SyncFileKind::Video => Some(&icons::PLAY_CIRCLE_OUTLINE),
            SyncFileKind::Live => Some(&icons::ALBUM_OUTLINED),
            SyncFileKind::Image | SyncFileKind::Unknown => None,
        }
    }
    fn tile_overlay(&self, now_micros: i64) -> Option<String> {
        Some(days_left_label(self.delete_by, now_micros))
    }
}

/// The paging contract [`Screen<V>`] needs from its machine: attempt-stamped pages over
/// [`TileItem`]s plus the screen-level events the header and banner send.
pub trait PageView: 'static {
    type Item: TileItem;
    type Event: Clone + 'static;
    type Effect;
    fn update(state: &mut Self, event: Self::Event) -> Vec<Self::Effect>;
    fn items(&self) -> &[Self::Item];
    fn total(&self) -> u64;
    /// Row-cache fingerprint: item count, keyed total and continuation.
    fn page_print(&self) -> (usize, u64, Option<usize>);
    fn first_loading(&self) -> bool;
    /// `LoadMoreRequested` when a continuation waits, else `None`.
    fn more_event(&self) -> Option<Self::Event>;
    /// `RetryRequested` when failed, else `None`; the banner shows only then.
    fn retry_event(&self) -> Option<Self::Event>;
    fn error(&self) -> Option<&'static str>;
    /// Whether the screen offers Empty trash: trash only, when non-empty. Archive never does.
    const OFFERS_EMPTY_TRASH: bool;
    /// `EmptyTrashRequested` on a non-empty trash, else `None` (archive: always none).
    fn empty_event(&self) -> Option<Self::Event>;
    fn empty_confirmed() -> Option<Self::Event>;
    fn empty_dismissed() -> Option<Self::Event>;
    fn confirming_empty(&self) -> bool;
    fn busy_status(&self) -> Option<&'static str>;
}

impl PageView for TrashViewState {
    type Item = TrashItem;
    type Event = TrashViewEvent;
    type Effect = TrashViewEffect;
    const OFFERS_EMPTY_TRASH: bool = true;
    fn update(state: &mut Self, event: Self::Event) -> Vec<Self::Effect> {
        step_trash_view(state, event)
    }
    fn items(&self) -> &[Self::Item] {
        match self {
            Self::Loading { .. } => &[],
            Self::Ready { page }
            | Self::LoadingMore { page, .. }
            | Self::ConfirmingEmpty { page }
            | Self::Emptying { page, .. }
            | Self::Failed { page, .. } => &page.items,
        }
    }
    fn total(&self) -> u64 {
        match self {
            Self::Loading { .. } => 0,
            Self::Ready { page }
            | Self::LoadingMore { page, .. }
            | Self::ConfirmingEmpty { page }
            | Self::Emptying { page, .. }
            | Self::Failed { page, .. } => page.total,
        }
    }
    fn page_print(&self) -> (usize, u64, Option<usize>) {
        match self {
            Self::Loading { .. } => (0, 0, None),
            Self::Ready { page }
            | Self::LoadingMore { page, .. }
            | Self::ConfirmingEmpty { page }
            | Self::Emptying { page, .. }
            | Self::Failed { page, .. } => (page.items.len(), page.total, page.next_offset),
        }
    }
    fn first_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }
    fn more_event(&self) -> Option<Self::Event> {
        match self {
            Self::Ready { page } if page.next_offset.is_some() => Some(Self::Event::LoadMoreRequested),
            _ => None,
        }
    }
    fn retry_event(&self) -> Option<Self::Event> {
        match self {
            Self::Failed { .. } => Some(Self::Event::RetryRequested),
            _ => None,
        }
    }
    fn error(&self) -> Option<&'static str> {
        match self {
            Self::Failed { failed, .. } => Some(match failed {
                crate::machine::FailedOp::LoadFirstPage | crate::machine::FailedOp::LoadMore => "Couldn't load Trash.",
                crate::machine::FailedOp::EmptyTrash => "Couldn't empty Trash.",
            }),
            _ => None,
        }
    }
    fn empty_event(&self) -> Option<Self::Event> {
        match self {
            // `showEmptyTrashQuickOption`: trash with a positive file count
            // (`CollectionHeader.tsx:935-936`).
            Self::Ready { page } if page.total > 0 => Some(Self::Event::EmptyTrashRequested),
            _ => None,
        }
    }
    fn empty_confirmed() -> Option<Self::Event> {
        Some(Self::Event::EmptyConfirmed)
    }
    fn empty_dismissed() -> Option<Self::Event> {
        Some(Self::Event::EmptyDismissed)
    }
    fn confirming_empty(&self) -> bool {
        matches!(self, Self::ConfirmingEmpty { .. })
    }
    fn busy_status(&self) -> Option<&'static str> {
        match self {
            Self::Emptying { .. } => Some("Emptying trash…"),
            Self::LoadingMore { .. } => Some("Loading more…"),
            _ => None,
        }
    }
}

/// One restore destination: an album the host offers for `ChoosingDestination`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub id: i64,
    pub name: String,
}

/// One screen: the paging machine plus the file-ops machine, selection, layout cache and effect
/// outboxes. Press handlers stash effects for the host (T4); tests use the returned vectors.
pub struct Screen<V: PageView> {
    pub view: V,
    pub ops: FileOpsState,
    pub selection: Vec<SelectionFile>,
    pub user_id: i64,
    pub now_micros: i64,
    pub destinations: Vec<Destination>,
    thumbs: HashMap<i64, Pixels>,
    grid_width: f32,
    pub(crate) rows_version: u64,
    rows_print: (usize, u64, Option<usize>, usize),
    pub outbox_view: Vec<V::Effect>,
    pub outbox_ops: Vec<FileOpsEffect>,
}

pub type TrashScreen = Screen<TrashViewState>;
pub type ArchiveScreen = Screen<ArchiveViewState>;

// ---------------------------------------------------------------------------
// Views. One stable outer column and one stable viewport key per screen, so
// dialogs and selection never remount the list (#159/#163); only mounted rows
// are built (`virtual_rows`, like the gallery).
// ---------------------------------------------------------------------------

pub const VIEWPORT_TRASH: &str = "trash-viewport";
pub const VIEWPORT_ARCHIVE: &str = "archive-viewport";

/// The Trash screen: title header (Empty trash while non-empty), the trashed-file grid, the
/// selection bar, and the file-ops and empty-trash dialogs.
pub fn trash_view<S: 'static>(
    s: &TrashScreen,
    p: &Palette,
    lens: fn(&S) -> &TrashScreen,
    lens_mut: fn(&mut S) -> &mut TrashScreen,
) -> El {
    screen_view(s, "trash", VIEWPORT_TRASH, "Trash", &trash_actions(), p, lens, lens_mut)
}

/// The Archive screen: title header, the archived-file grid, and the Unarchive selection bar.
pub fn archive_view<S: 'static>(
    s: &ArchiveScreen,
    p: &Palette,
    lens: fn(&S) -> &ArchiveScreen,
    lens_mut: fn(&mut S) -> &mut ArchiveScreen,
) -> El {
    screen_view(
        s,
        "archive",
        VIEWPORT_ARCHIVE,
        "Archive",
        &archive_actions(),
        p,
        lens,
        lens_mut,
    )
}

/// One screen over either paging machine: title header, the virtualized grid, the
/// selection bar, and the file-ops and empty-trash dialogs.
#[expect(clippy::too_many_arguments)] // reason: one screen builder's plain view props; a struct would obscure the layout
fn screen_view<S: 'static, V: PageView>(
    s: &Screen<V>,
    prefix: &'static str,
    viewport_key: &'static str,
    title: &str,
    actions: &[ScreenAction],
    p: &Palette,
    lens: fn(&S) -> &Screen<V>,
    lens_mut: fn(&mut S) -> &mut Screen<V>,
) -> El {
    let mut root = col()
        .key(format!("{prefix}-root"))
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(p.bg)
        .on_layout_tx(move |s: &mut S, rect: [f32; 4], tx| {
            if !lens_mut(s).resized(rect[2]) {
                tx.live_only();
            }
        })
        .child(header(s, prefix, title, actions, p, lens_mut));
    if let Some(message) = s.view.error() {
        let palette = *p;
        root = root.child(
            row()
                .key(format!("{prefix}-error"))
                .role("alert")
                .w_full()
                .px(space::GRID_PADDING)
                .py(8.0)
                .gap(12.0)
                .items_center()
                .child(text(message).font(type_::SMALL).color(palette.text_muted).truncate())
                .child(el().grow(1.0))
                .child(action_button(
                    format!("{prefix}-retry"),
                    "Try again",
                    false,
                    false,
                    palette,
                    move |s: &mut S| {
                        if let Some(event) = lens_mut(s).view.retry_event() {
                            let effects = lens_mut(s).update_view(event);
                            lens_mut(s).outbox_view.extend(effects);
                        }
                    },
                )),
        );
    }
    root = root.child(viewport(s, prefix, viewport_key, p, lens, lens_mut));
    if s.view.confirming_empty()
        && let (Some(confirmed), Some(dismissed)) = (V::empty_confirmed(), V::empty_dismissed())
    {
        root = root.child(empty_confirm_dialog(prefix, p, confirmed, dismissed, lens_mut));
    }
    if let Some(dialog) = ops_dialog(&s.ops, &s.destinations, p, lens_mut) {
        root = root.child(dialog);
    }
    root
}

fn header<S: 'static, V: PageView>(
    s: &Screen<V>,
    prefix: &'static str,
    title: &str,
    actions: &[ScreenAction],
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut Screen<V>,
) -> El {
    let busy = s.ops_busy() || s.view.busy_status().is_some();
    if s.selection.is_empty() {
        let mut header = row()
            .key(format!("{prefix}-header"))
            .w_full()
            .px(space::GRID_PADDING)
            .pt(12.0)
            .pb(8.0)
            .gap(12.0)
            .items_center()
            .child(text(title).font(type_::H3_GALLERY).color(p.text));
        if let Some(status) = s.status() {
            header = header.child(
                text(status)
                    .key(format!("{prefix}-busy"))
                    .role("status")
                    .font(type_::SMALL)
                    .color(p.text_muted),
            );
        }
        header = header.child(el().grow(1.0));
        // The button stays mounted while trash is non-empty, disabled through busy, failed
        // and confirm states: its dialog opens over the unchanged header, so the list below
        // never reflows (#163). Presses outside Ready are step no-ops. Archive never offers it.
        if V::OFFERS_EMPTY_TRASH && s.view.total() > 0 {
            let inert = busy || s.view.error().is_some() || s.view.confirming_empty();
            header = header.child(empty_button(prefix, inert, *p, lens_mut));
        }
        header
    } else {
        let palette = *p;
        let mut bar = row()
            .key(format!("{prefix}-selected"))
            .w_full()
            .px(space::GRID_PADDING)
            .pt(12.0)
            .pb(8.0)
            .gap(12.0)
            .items_center()
            .child(action_button(
                format!("{prefix}-clear"),
                "Clear",
                false,
                busy,
                palette,
                move |s: &mut S| lens_mut(s).clear_selection(),
            ))
            .child(
                text(selection_count(&s.selection, s.user_id))
                    .font(type_::SMALL)
                    .color(palette.text_muted)
                    .truncate(),
            );
        // Busy with a selection: the bar keeps its controls, disabled, with the same status
        // pill as the title branch, so every control stays visible while an op is in flight.
        if let Some(status) = s.status() {
            bar = bar.child(
                text(status)
                    .key(format!("{prefix}-busy"))
                    .role("status")
                    .font(type_::SMALL)
                    .color(palette.text_muted),
            );
        }
        bar = bar.child(el().grow(1.0));
        for action in actions {
            let make = action.make;
            bar = bar.child(action_button(
                format!("{prefix}-{}", action.key),
                action.label,
                action.danger,
                busy,
                palette,
                move |s: &mut S| {
                    let files = lens_mut(s).selection.clone();
                    let user_id = lens_mut(s).user_id;
                    lens_mut(s).push_ops(make(files, user_id));
                },
            ));
        }
        bar
    }
}

/// The scroll viewport is always mounted under this key; loading, empty and error bodies swap
/// inside it so the scroll anchor survives state changes (#159/#163).
fn viewport<S: 'static, V: PageView>(
    s: &Screen<V>,
    prefix: &'static str,
    viewport_key: &'static str,
    p: &Palette,
    lens: fn(&S) -> &Screen<V>,
    lens_mut: fn(&mut S) -> &mut Screen<V>,
) -> El {
    let inner = if !s.measured() {
        el()
    } else if s.view.first_loading() {
        skeleton_grid(prefix, s.columns(), s.tile(), p)
    } else if s.view.items().is_empty() {
        empty_state(prefix, p)
    } else {
        grid_rows(s, prefix, p, lens, lens_mut)
    };
    col()
        .key(viewport_key)
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec { stick_bottom: false })
        .child(inner)
}

fn grid_rows<S: 'static, V: PageView>(
    s: &Screen<V>,
    prefix: &'static str,
    p: &Palette,
    lens: fn(&S) -> &Screen<V>,
    lens_mut: fn(&mut S) -> &mut Screen<V>,
) -> El {
    let palette = *p;
    let tile = s.tile();
    col()
        .key(format!("{prefix}-rows"))
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            s.row_count(),
            tile_row(tile),
            move |s: &S, i| Cow::Owned(lens(s).row_key(i)),
            move |s: &S, i| grid_row(lens(s), prefix, &palette, i, lens_mut),
        )
        .virtual_rows_version(s.rows_version)
        .virtual_overscan(0.35, 0.2)
        .on_visible_rows(move |s: &mut S, range| {
            let effects = lens_mut(s).request_more_if_at_end(range.end);
            let changed = !effects.is_empty();
            lens_mut(s).outbox_view.extend(effects);
            changed
        })
}

fn grid_row<S: 'static, V: PageView>(
    s: &Screen<V>,
    prefix: &str,
    p: &Palette,
    index: usize,
    lens_mut: fn(&mut S) -> &mut Screen<V>,
) -> El {
    let mut lane = row()
        .w_full()
        .h(tile_row(s.tile()))
        .px(space::GRID_PADDING)
        .gap(4.0)
        .items_start();
    for item in &s.view.items()[s.row_range(index)] {
        lane = lane.child(tile(s, prefix, item, s.tile(), p, lens_mut));
    }
    lane
}

/// A pressable tile: press toggles selection (the checkbox mirrors `FileList.tsx:1205-1212`).
/// Kind badges follow `FileList.tsx:1246-1253`; trash tiles add the `TileBottomTextOverlay`
/// (`Tiles.tsx:111-118`) with the relative delete-by label.
fn tile<S: 'static, V: PageView>(
    s: &Screen<V>,
    prefix: &str,
    item: &V::Item,
    size: f32,
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut Screen<V>,
) -> El {
    let id = item.tile_id();
    let owner_id = item.tile_owner();
    let selected = s.selection.iter().any(|f| f.id == id);
    let selecting = selected || !s.selection.is_empty();
    let mut t = el()
        .key(format!("{prefix}-tile-{id}"))
        .role("button")
        .label(item.tile_title().to_owned())
        .focusable(true)
        .press_on_return()
        .on_press(move |s: &mut S| {
            lens_mut(s).toggle_selection(SelectionFile { id, owner_id });
        })
        .size(size, size)
        .radius(radius::TILE)
        .fill(p.fill_faint);
    if let Some(thumb) = s.thumb(id) {
        t = t.pixels(thumb);
    }
    if selecting {
        let mut check = el()
            .key(format!("{prefix}-check-{id}"))
            .size(20.0, 20.0)
            .radius(10.0)
            .pin(Some(6.0), Some(6.0), None, None)
            .center()
            .a11y_hidden();
        check = if selected {
            check.fill(p.accent).child(icon(&icons::CHECK, 14.0).color(p.on_accent))
        } else {
            check.border(1.5, Color::WHITE).opacity(0.9)
        };
        t = t.child(check);
    }
    // The official `FileTypeIndicatorOverlay` and its white glyph (`FileList.tsx:1427-1439`): a
    // full-tile scrim with the 20 pt icon 5 pt from the bottom-right.
    if let Some(glyph) = item.tile_badge() {
        t = t.child(
            el().key(format!("{prefix}-kind-{id}"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .px(5.0)
                .py(5.0)
                .justify_end()
                .items_end()
                .clip_rounded(radius::TILE)
                .linear_gradient(
                    std::f32::consts::PI * 7.0 / 4.0,
                    [
                        (0.0, Color::BLACK.alpha(0.14)),
                        (0.3, Color::BLACK.alpha(0.05)),
                        (0.5, Color::TRANSPARENT),
                    ],
                )
                .a11y_hidden()
                .child(icon(glyph, 20.0).color(Color::WHITE)),
        );
    }
    if let Some(label) = item.tile_overlay(s.now_micros) {
        t = t.child(
            el().key(format!("{prefix}-days-{id}"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .px(6.0)
                .py(6.0)
                .justify_end()
                .items_center()
                .clip_rounded(radius::TILE)
                .linear_gradient(
                    std::f32::consts::PI,
                    [
                        (0.0, Color::TRANSPARENT),
                        (0.3, Color::TRANSPARENT),
                        (1.0, Color::BLACK.alpha(0.7)),
                    ],
                )
                .a11y_hidden()
                .child(text(label).font(type_::MINI).color(Color::WHITE)),
        );
    }
    t
}

impl<V: PageView> Screen<V> {
    pub fn new(user_id: i64, now_micros: i64) -> Self
    where
        V: Default,
    {
        Self {
            view: V::default(),
            ops: FileOpsState::default(),
            selection: Vec::new(),
            user_id,
            now_micros,
            destinations: Vec::new(),
            thumbs: HashMap::new(),
            grid_width: 0.0,
            rows_version: 0,
            rows_print: (0, 0, None, 0),
            outbox_view: Vec::new(),
            outbox_ops: Vec::new(),
        }
    }

    pub fn set_now(&mut self, now_micros: i64) {
        self.now_micros = now_micros;
    }

    /// Drives the real page step; the row-cache version follows page changes only, so dialogs
    /// and selection never remount the list (#159/#163).
    pub fn update_view(&mut self, event: V::Event) -> Vec<V::Effect> {
        let effects = V::update(&mut self.view, event);
        let (len, total, next) = self.view.page_print();
        let print = (len, total, next, self.columns());
        if print != self.rows_print {
            self.rows_print = print;
            self.rows_version += 1;
        }
        effects
    }

    /// Drives the real [`step_file_ops`], stashing nothing: view handlers move the effects.
    pub fn update_ops(&mut self, event: FileOpsEvent) -> Vec<FileOpsEffect> {
        step_file_ops(&mut self.ops, event)
    }

    /// One press handler for every page event: step, then stash for the host.
    pub fn push_view(&mut self, event: V::Event) {
        let effects = self.update_view(event);
        self.outbox_view.extend(effects);
    }

    /// One press handler for every file-ops button: step, then stash for the host.
    pub fn push_ops(&mut self, event: FileOpsEvent) {
        let effects = self.update_ops(event);
        self.outbox_ops.extend(effects);
    }

    fn ops_busy(&self) -> bool {
        matches!(self.ops, FileOpsState::Pending { .. })
    }

    /// Header status, if any: an op in flight, else the page's own busy state.
    fn status(&self) -> Option<&'static str> {
        if self.ops_busy() {
            Some("Working…")
        } else {
            self.view.busy_status()
        }
    }

    pub fn toggle_selection(&mut self, file: SelectionFile) {
        if let Some(at) = self.selection.iter().position(|f| f.id == file.id) {
            self.selection.remove(at);
        } else {
            self.selection.push(file);
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    pub fn columns(&self) -> usize {
        columns_for(self.grid_width)
    }

    pub fn measured(&self) -> bool {
        self.grid_width > 0.0
    }

    pub fn tile(&self) -> f32 {
        tile_for(self.grid_width, self.columns())
    }

    pub fn row_count(&self) -> usize {
        self.view.items().len().div_ceil(self.columns())
    }

    fn row_range(&self, index: usize) -> Range<usize> {
        let columns = self.columns();
        let start = index * columns;
        start..(start + columns).min(self.view.items().len())
    }

    fn row_key(&self, index: usize) -> String {
        let range = self.row_range(index);
        self.view
            .items()
            .get(range.start)
            .map_or_else(|| format!("row-{index}"), |item| format!("row-{}", item.tile_id()))
    }

    /// Infinite scroll: when the last mounted row shows and a continuation waits, load it.
    pub fn request_more_if_at_end(&mut self, end: usize) -> Vec<V::Effect> {
        if let Some(event) = self.view.more_event()
            && end >= self.row_count()
            && self.row_count() > 0
        {
            self.update_view(event)
        } else {
            vec![]
        }
    }

    /// Layout cache; true when the width moved. Never touches either machine.
    pub fn resized(&mut self, width: f32) -> bool {
        if (width - self.grid_width).abs() > 0.5 {
            self.grid_width = width.max(0.0);
            let (len, total, next) = self.view.page_print();
            let print = (len, total, next, self.columns());
            if print != self.rows_print {
                self.rows_print = print;
                self.rows_version += 1;
            }
            true
        } else {
            false
        }
    }

    pub fn set_thumb(&mut self, id: i64, pixels: Pixels) {
        self.thumbs.insert(id, pixels);
    }

    fn thumb(&self, id: i64) -> Option<&Pixels> {
        self.thumbs.get(&id)
    }
}
