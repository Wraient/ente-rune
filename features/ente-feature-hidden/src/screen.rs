//! The Hidden section model: what the shell last loaded, the selection, the ops/gate/password
//! machines' dialogs, and the bounded thumbnail cache. Paging and queries are the shell's
//! (`apps/desktop/src/hidden_link.rs` in H3); this crate draws the answered body.
//!
//! Official at rev `82415edd`: the overview is the default-hidden album's files plus every
//! user-hidden album as a card (`AlbumsSection.tsx:92-116`, `AlbumsHeader.tsx:84-149`); the
//! default-hidden summary is filtered from that list (`reducer.ts:968-972`); opening an album
//! lists its files (`album-files.ts:41-50`).

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;

use ente_store::File as StoreFile;
use ente_sync::{AlbumSummary, CollectionKind};
use ente_ui::icons;
use ente_ui::tokens::{Palette, space, type_};
use rune::{El, Pixels, col, el, icon, text};

use crate::machine::{
    HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenOpsEffect, HiddenOpsEvent, HiddenOpsState,
    HiddenPasswordEffect, HiddenPasswordEvent, SelectionFile,
};
use crate::step::{step_hidden_gate, step_hidden_ops, step_hidden_password};

/// One hidden file with the membership it was selected through (official `file.collectionID`,
/// `collection.ts:1326-1346`): Unhide moves exactly that membership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenItem {
    pub file: StoreFile,
    pub collection_id: i64,
}

/// One user-hidden album card. The default-hidden album is not a card (`reducer.ts:968-972`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenAlbum {
    pub id: i64,
    pub name: String,
    pub file_count: u64,
    pub cover: Option<i64>,
    pub owner_id: i64,
}

/// The card list from `Query::Albums { Hidden }` rows: default-hidden (`CollectionKind::Hidden`)
/// is dropped, exactly as the official `hideFromCollectionBar` summary is.
pub fn hidden_albums(rows: &[AlbumSummary]) -> Vec<HiddenAlbum> {
    rows.iter()
        .filter(|summary| summary.kind != CollectionKind::Hidden)
        .map(|summary| HiddenAlbum {
            id: summary.id,
            name: summary.name.clone(),
            file_count: summary.file_count,
            cover: summary.cover,
            owner_id: summary.owner_id,
        })
        .collect()
}

/// What the section shows; the shell fills it from `Query::Hidden`, `Query::Albums { Hidden }`
/// and `AlbumFiles` answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenBody {
    Loading,
    Overview {
        items: Vec<HiddenItem>,
        total: u64,
        albums: Vec<HiddenAlbum>,
    },
    Album {
        album: HiddenAlbum,
        items: Vec<HiddenItem>,
    },
    Failed {
        message: &'static str,
    },
}

impl HiddenBody {
    pub fn items(&self) -> &[HiddenItem] {
        match self {
            Self::Loading | Self::Failed { .. } => &[],
            Self::Overview { items, .. } | Self::Album { items, .. } => items,
        }
    }

    pub fn albums(&self) -> &[HiddenAlbum] {
        match self {
            Self::Overview { albums, .. } => albums,
            Self::Loading | Self::Album { .. } | Self::Failed { .. } => &[],
        }
    }

    pub fn open_album(&self) -> Option<&HiddenAlbum> {
        match self {
            Self::Album { album, .. } => Some(album),
            Self::Loading | Self::Overview { .. } | Self::Failed { .. } => None,
        }
    }

    pub fn total(&self) -> u64 {
        match self {
            Self::Loading | Self::Failed { .. } => 0,
            Self::Overview { total, .. } => *total,
            Self::Album { items, .. } => items.len() as u64,
        }
    }

    /// True when a continuation is unknown to this crate: the shell owns paging.
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }
}

/// One destination offered by the Unhide selector (`CollectionSelector.tsx:124-139` lists every
/// album a move is allowed into).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub id: i64,
    pub name: String,
}

/// A navigation the view requests from the host: open one hidden album's file list, or return to
/// the overview. Data still enters through [`HiddenScreen::set_body`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiddenNavEffect {
    OpenAlbum { id: i64 },
    Back,
}

/// A file action the view requests from the host. Trash rides the shell's existing file-ops
/// machine (`MoveToTrashRequested`), the official hidden bar's trash action
/// (`web/apps/photos/src/utils/file-actions.ts:133`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenActionEffect {
    MoveToTrash { files: Vec<SelectionFile> },
}

/// The whole section: body, hidden ops, gate and dialog, selection, navigation and thumbnails.
pub struct HiddenScreen {
    pub body: HiddenBody,
    pub ops: HiddenOpsState,
    pub gate: HiddenGateState,
    pub password: crate::machine::HiddenPasswordState,
    pub selection: Vec<SelectionFile>,
    pub user_id: i64,
    pub destinations: Vec<Destination>,
    thumbs: ThumbCache,
    pub(crate) grid_scale: f32,
    grid_width: f32,
    pub(crate) rows_version: u64,
    pub outbox_ops: Vec<HiddenOpsEffect>,
    pub outbox_password: Vec<HiddenPasswordEffect>,
    pub outbox_nav: Vec<HiddenNavEffect>,
    pub outbox_actions: Vec<HiddenActionEffect>,
}

impl HiddenScreen {
    pub fn new(user_id: i64) -> Self {
        Self {
            body: HiddenBody::Loading,
            ops: HiddenOpsState::default(),
            gate: HiddenGateState::default(),
            password: Default::default(),
            selection: Vec::new(),
            user_id,
            destinations: Vec::new(),
            thumbs: ThumbCache::default(),
            grid_scale: 1.0,
            grid_width: 0.0,
            rows_version: 0,
            outbox_ops: Vec::new(),
            outbox_password: Vec::new(),
            outbox_nav: Vec::new(),
            outbox_actions: Vec::new(),
        }
    }

    /// Replace the shown body. Selection survives only for memberships still listed, so a
    /// refresh of the same list keeps it and switching to another album drops it.
    pub fn set_body(&mut self, body: HiddenBody) {
        let live: Vec<SelectionFile> = body
            .items()
            .iter()
            .map(|item| SelectionFile {
                id: item.file.id,
                owner_id: item.file.owner_id,
                collection_id: item.collection_id,
            })
            .collect();
        self.selection.retain(|file| live.contains(file));
        // Always bump: a same-length refresh can change a row's later tiles while its key
        // (the first id) stays put, and Rune keeps a mounted row whose key is unchanged.
        self.rows_version += 1;
        self.body = body;
        self.prune_thumbs();
    }

    /// Drives the real hidden-ops step; a success back to `Idle` clears the selection.
    pub fn update_ops(&mut self, event: HiddenOpsEvent) -> Vec<HiddenOpsEffect> {
        let was_pending = matches!(self.ops, HiddenOpsState::Pending { .. });
        let fx = step_hidden_ops(&mut self.ops, event);
        if was_pending && matches!(self.ops, HiddenOpsState::Idle { .. }) {
            self.selection.clear();
        }
        fx
    }

    pub fn push_ops(&mut self, event: HiddenOpsEvent) {
        let fx = self.update_ops(event);
        self.outbox_ops.extend(fx);
    }

    pub fn update_password(&mut self, event: HiddenPasswordEvent) -> Vec<HiddenPasswordEffect> {
        step_hidden_password(&mut self.password, event)
    }

    pub fn push_password(&mut self, event: HiddenPasswordEvent) {
        let fx = self.update_password(event);
        self.outbox_password.extend(fx);
    }

    /// Gate step plus the dialog's answer hint; the shell owns the clock and sends the command.
    pub fn update_gate(&mut self, event: HiddenGateEvent) -> Vec<HiddenGateEffect> {
        // Only an answer for the prompt actually on screen may touch the dialog; a stale one
        // must not clear text the user has typed into a later prompt.
        let live = match (&event, &self.gate) {
            (
                HiddenGateEvent::ReauthAnswered { attempt, .. } | HiddenGateEvent::ReauthDismissed { attempt },
                HiddenGateState::Prompting { attempt: current, .. },
            ) => *attempt == *current,
            _ => false,
        };
        let fx = step_hidden_gate(&mut self.gate, event);
        if fx
            .iter()
            .any(|effect| matches!(effect, HiddenGateEffect::RequestReauth { .. }))
        {
            self.update_password(HiddenPasswordEvent::Reset);
        }
        if live {
            match event {
                HiddenGateEvent::ReauthAnswered { ok, .. } => {
                    self.update_password(HiddenPasswordEvent::Answered { ok });
                }
                HiddenGateEvent::ReauthDismissed { .. } => {
                    self.update_password(HiddenPasswordEvent::Dismissed);
                }
                HiddenGateEvent::EnterRequested { .. }
                | HiddenGateEvent::ExitRequested
                | HiddenGateEvent::SessionEnded => {}
            }
        } else if matches!(event, HiddenGateEvent::ExitRequested | HiddenGateEvent::SessionEnded) {
            self.update_password(HiddenPasswordEvent::Dismissed);
        }
        fx
    }

    /// Unhide bar press: the ops machine opens its destination selector.
    pub fn request_unhide(&mut self) {
        let files = self.selection.clone();
        self.push_ops(HiddenOpsEvent::UnhideFilesRequested {
            files,
            user_id: self.user_id,
        });
    }

    pub fn choose_destination(&mut self, selector: u64, collection: i64) {
        self.push_ops(HiddenOpsEvent::DestinationChosen { selector, collection });
    }

    /// Dialog submit under the gate's live attempt (a prompt is the only state with one).
    pub fn submit_password(&mut self) {
        if let HiddenGateState::Prompting { attempt, .. } = self.gate {
            self.push_password(HiddenPasswordEvent::Submitted { attempt });
        }
    }

    /// Close the dialog without an answer (official `onClose`).
    pub fn dismiss_reauth(&mut self) {
        if let HiddenGateState::Prompting { attempt, .. } = self.gate {
            self.update_password(HiddenPasswordEvent::Dismissed);
            let _ = step_hidden_gate(&mut self.gate, HiddenGateEvent::ReauthDismissed { attempt });
        }
    }

    pub fn open_album(&mut self, id: i64) {
        self.outbox_nav.push(HiddenNavEffect::OpenAlbum { id });
    }

    pub fn back(&mut self) {
        self.outbox_nav.push(HiddenNavEffect::Back);
    }

    /// Hidden-mode Move to trash: the shell runs its trash file-ops machine over these
    /// memberships, so confirmation and the serialized mutate slot are the existing trash path.
    pub fn move_to_trash(&mut self) {
        if self.selection.is_empty() || self.ops_busy() {
            return;
        }
        self.outbox_actions.push(HiddenActionEffect::MoveToTrash {
            files: self.selection.clone(),
        });
    }

    pub fn toggle_selection(&mut self, item: &HiddenItem) {
        if self.ops_busy() {
            return;
        }
        if let Some(at) = self.selection.iter().position(|f| f.id == item.file.id) {
            self.selection.remove(at);
        } else {
            self.selection.push(SelectionFile {
                id: item.file.id,
                owner_id: item.file.owner_id,
                collection_id: item.collection_id,
            });
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    pub fn ops_busy(&self) -> bool {
        matches!(self.ops, HiddenOpsState::Pending { .. })
    }

    pub fn status(&self) -> Option<&'static str> {
        self.ops_busy().then_some("Working…")
    }

    pub fn error(&self) -> Option<&'static str> {
        match &self.body {
            HiddenBody::Failed { message } => Some(message),
            HiddenBody::Loading | HiddenBody::Overview { .. } | HiddenBody::Album { .. } => None,
        }
    }

    /// With albums but no files the official section shows only the `Hidden` group
    /// (`AlbumContentHeader.tsx:100-126`: no items header while `hasAlbums && !hasFiles`).
    pub fn quiet_overview(&self) -> bool {
        matches!(
            &self.body,
            HiddenBody::Overview {
                items,
                albums,
                ..
            } if items.is_empty() && !albums.is_empty()
        )
    }

    pub fn resized(&mut self, width: f32) -> bool {
        if (width - self.grid_width).abs() > 0.5 {
            self.grid_width = width.max(0.0);
            self.rows_version += 1;
            true
        } else {
            false
        }
    }

    pub fn measured(&self) -> bool {
        self.grid_width > 0.0
    }

    pub fn columns(&self) -> usize {
        columns_for(self.grid_width)
    }

    pub fn tile(&self) -> f32 {
        tile_for(self.grid_width, self.columns())
    }

    pub fn row_count(&self) -> usize {
        self.body.items().len().div_ceil(self.columns())
    }

    pub fn row_range(&self, index: usize) -> Range<usize> {
        let columns = self.columns();
        let start = index * columns;
        start..(start + columns).min(self.body.items().len())
    }

    pub fn row_key(&self, index: usize) -> String {
        let range = self.row_range(index);
        self.body
            .items()
            .get(range.start)
            .map_or_else(|| format!("row-{index}"), |item| format!("row-{}", item.file.id))
    }

    pub fn set_thumb(&mut self, id: i64, pixels: Pixels) {
        self.thumbs.insert(id, pixels);
    }

    pub fn thumb(&self, id: i64) -> Option<&Pixels> {
        self.thumbs.get(id)
    }

    pub fn prune_thumbs(&mut self) {
        let mut live: HashSet<i64> = self.body.items().iter().map(|item| item.file.id).collect();
        live.extend(self.body.albums().iter().filter_map(|album| album.cover));
        self.thumbs.prune(&live);
    }
}

/// Grid formula shared with the gallery/trash (`thumbnail-grid-layout.ts` via
/// `ente-feature-gallery/src/layout.rs`): 4 pt gaps, 24 pt inline padding, 180 pt unshrunk
/// tiles, at least four columns.
fn columns_for(width: f32) -> usize {
    let fittable = (width.max(0.0) - 2.0 * space::GRID_PADDING + 4.0) / 184.0;
    (fittable.floor().max(0.0) as usize).max(4)
}

pub(crate) fn tile_for(width: f32, columns: usize) -> f32 {
    let columns = columns.max(1) as f32;
    ((width.max(0.0) - 2.0 * space::GRID_PADDING - (columns - 1.0) * 4.0) / columns).max(1.0)
}

pub(crate) fn tile_row(tile: f32) -> f32 {
    tile + 4.0
}

/// Decoded-byte and entry bound for section thumbnails (PLAN D6, `ente_media::ACTIVE_BYTES`).
const THUMB_MAX_ENTRIES: usize = 512;

#[derive(Default)]
struct ThumbCache {
    entries: HashMap<i64, (Pixels, usize)>,
    order: VecDeque<i64>,
    bytes: usize,
}

impl ThumbCache {
    fn insert(&mut self, id: i64, pixels: Pixels) {
        let (width, height) = pixels.size();
        let bytes = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        if bytes > ente_media::ACTIVE_BYTES {
            return;
        }
        if let Some((_, replaced)) = self.entries.remove(&id) {
            self.bytes -= replaced;
        }
        self.entries.insert(id, (pixels, bytes));
        self.order.retain(|&queued| queued != id);
        self.order.push_back(id);
        self.bytes += bytes;
        while self.entries.len() > THUMB_MAX_ENTRIES || self.bytes > ente_media::ACTIVE_BYTES {
            let Some(oldest) = self.order.pop_front() else { break };
            if let Some((_, evicted)) = self.entries.remove(&oldest) {
                self.bytes -= evicted;
            }
        }
    }

    fn get(&self, id: i64) -> Option<&Pixels> {
        self.entries.get(&id).map(|(pixels, _)| pixels)
    }

    fn prune(&mut self, live: &HashSet<i64>) {
        let mut dropped = 0usize;
        self.entries.retain(|id, (_, bytes)| {
            let keep = live.contains(id);
            if !keep {
                dropped += *bytes;
            }
            keep
        });
        self.bytes -= dropped;
        self.order.retain(|id| self.entries.contains_key(id));
    }
}

/// The duck empty state (`AlbumEmptyState.tsx:9-119`), as Trash/Archive draw it.
pub(crate) fn empty_state(p: &Palette) -> El {
    col()
        .key("hidden-empty-state")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .center()
        .gap(24.0)
        .child(
            el().size(265.2, 215.2)
                .a11y_hidden()
                .child(
                    icon(&icons::DUCK_BACKDROP, 276.0)
                        .size(276.0, 204.6)
                        .pin(Some(-5.4), Some(10.8), None, None),
                )
                .child(
                    icon(&icons::DUCK, 215.8)
                        .size(215.8, 187.5)
                        .pin(Some(21.5), Some(23.2), None, None),
                ),
        )
        .child(text("Nothing to see here").font(type_::EMPTY_TITLE).color(p.text))
}
