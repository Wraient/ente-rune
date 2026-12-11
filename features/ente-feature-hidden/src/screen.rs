//! The Hidden section model: the view machine plus hidden ops, gate and password dialog state,
//! selection, the thumbnail budget and layout cache. Drawing lives in [`crate::view`].

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;

use ente_ui::icons;
use ente_ui::tokens::{Palette, space, type_};
use rune::{El, Pixels, col, el, icon, text};

use crate::machine::{
    HiddenContent, HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenItem, HiddenOpsEffect, HiddenOpsEvent,
    HiddenOpsState, HiddenPasswordEffect, HiddenPasswordEvent, HiddenPasswordState, HiddenViewEffect, HiddenViewEvent,
    HiddenViewState, PageState, SelectionFile,
};
use crate::step::{step_hidden_gate, step_hidden_ops, step_hidden_password, step_hidden_view};

/// One destination offered by the Unhide selector (`CollectionSelector.tsx:124-139` lists every
/// album a move is allowed into).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub id: i64,
    pub name: String,
}

/// The whole section: view machine, hidden ops, gate and dialog, selection and outboxes.
pub struct HiddenScreen {
    pub view: HiddenViewState,
    pub ops: HiddenOpsState,
    pub gate: HiddenGateState,
    pub password: HiddenPasswordState,
    pub selection: Vec<SelectionFile>,
    pub user_id: i64,
    pub destinations: Vec<Destination>,
    thumbs: ThumbCache,
    grid_width: f32,
    pub(crate) rows_version: u64,
    rows_print: (usize, usize),
    pub outbox_view: Vec<HiddenViewEffect>,
    pub outbox_ops: Vec<HiddenOpsEffect>,
    pub outbox_password: Vec<HiddenPasswordEffect>,
}

impl HiddenScreen {
    pub fn new(user_id: i64) -> Self {
        Self {
            view: HiddenViewState::default(),
            ops: HiddenOpsState::default(),
            gate: HiddenGateState::default(),
            password: HiddenPasswordState::default(),
            selection: Vec::new(),
            user_id,
            destinations: Vec::new(),
            thumbs: ThumbCache::default(),
            grid_width: 0.0,
            rows_version: 0,
            rows_print: (0, 0),
            outbox_view: Vec::new(),
            outbox_ops: Vec::new(),
            outbox_password: Vec::new(),
        }
    }

    /// Drives the view step; opening/closing an album drops a selection that belonged to the
    /// previous list (official navigation resets it).
    pub fn update_view(&mut self, event: HiddenViewEvent) -> Vec<HiddenViewEffect> {
        let leaves = matches!(
            event,
            HiddenViewEvent::OpenAlbum { .. } | HiddenViewEvent::BackRequested
        );
        let fx = step_hidden_view(&mut self.view, event);
        if leaves {
            self.selection.clear();
        }
        let print = (self.view.content.items().len(), self.columns());
        if print != self.rows_print {
            self.rows_print = print;
            self.rows_version += 1;
        }
        self.prune_thumbs();
        fx
    }

    pub fn push_view(&mut self, event: HiddenViewEvent) {
        let fx = self.update_view(event);
        self.outbox_view.extend(fx);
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
        let fx = step_hidden_gate(&mut self.gate, event);
        match event {
            HiddenGateEvent::ReauthAnswered { ok, .. } => {
                self.update_password(HiddenPasswordEvent::Answered { ok });
            }
            HiddenGateEvent::ReauthDismissed { .. }
            | HiddenGateEvent::ExitRequested
            | HiddenGateEvent::SessionEnded => {
                self.update_password(HiddenPasswordEvent::Dismissed);
            }
            HiddenGateEvent::EnterRequested { .. } => {}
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

    pub fn toggle_selection(&mut self, item: &HiddenItem) {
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
        match &self.view.content {
            HiddenContent::Overview { state }
                if matches!(state, PageState::FailedFirst | PageState::FailedMore { .. }) =>
            {
                Some("Couldn't load Hidden.")
            }
            HiddenContent::Album { state, .. }
                if matches!(state, PageState::FailedFirst | PageState::FailedMore { .. }) =>
            {
                Some("Couldn't load this album.")
            }
            _ => None,
        }
    }

    pub fn retry_event(&self) -> Option<HiddenViewEvent> {
        self.error().map(|_| HiddenViewEvent::RetryRequested)
    }

    /// Infinite scroll: the continuation for whichever list is showing.
    pub fn more_event(&self) -> Option<HiddenViewEvent> {
        let continuation = self.view.content.page().is_some_and(|page| page.next_offset.is_some());
        if !continuation {
            return None;
        }
        match &self.view.content {
            HiddenContent::Overview { state } if matches!(state, PageState::Ready { .. }) => {
                Some(HiddenViewEvent::LoadMoreRequested)
            }
            HiddenContent::Album { state, .. } if matches!(state, PageState::Ready { .. }) => {
                Some(HiddenViewEvent::AlbumLoadMoreRequested)
            }
            _ => None,
        }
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
        self.view.content.items().len().div_ceil(self.columns())
    }

    pub(crate) fn row_range(&self, index: usize) -> Range<usize> {
        let columns = self.columns();
        let start = index * columns;
        start..(start + columns).min(self.view.content.items().len())
    }

    pub(crate) fn row_key(&self, index: usize) -> String {
        let range = self.row_range(index);
        self.view
            .content
            .items()
            .get(range.start)
            .map_or_else(|| format!("row-{index}"), |item| format!("row-{}", item.file.id))
    }

    pub fn set_thumb(&mut self, id: i64, pixels: Pixels) {
        self.thumbs.insert(id, pixels);
    }

    pub(crate) fn thumb(&self, id: i64) -> Option<&Pixels> {
        self.thumbs.get(id)
    }

    pub fn prune_thumbs(&mut self) {
        let mut live: HashSet<i64> = self.view.content.items().iter().map(|item| item.file.id).collect();
        live.extend(self.view.content.albums().iter().filter_map(|album| album.cover));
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

fn tile_for(width: f32, columns: usize) -> f32 {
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
