//! The search screen model: the S0 machine plus the dialog's input buffer, the bounded
//! thumbnail cache and the grid's layout. The shell (S3) owns timers, queries and viewer wiring.
//! Official at rev `82415edd`: the 621 pt dialog with its 52 pt input
//! (`SearchBar.tsx:152-191,548-565`) stays mounted over a showing body (`keepMounted`, `:155`).

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use ente_store::File as StoreFile;
use ente_ui::tokens::space;
use rune::{Pixels, TextEdit};

use crate::machine::{DialogPhase, MAX_SEARCH_RESULTS, Results, ResultsPhase, SearchEffect, SearchEvent, SearchState};
use crate::step::step_search;

/// Grid formula shared with the gallery: 4 pt gaps, 24 pt padding, 180 pt tiles, ≥ 4 columns.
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

/// The whole search flow over the shell: the machine state, the dialog's text buffer, the
/// result grid's thumbnails and layout, and the effects the shell runs.
pub struct SearchScreen {
    state: SearchState,
    input: TextEdit,
    thumbs: ThumbCache,
    grid_width: f32,
    visible_rows: Range<usize>,
    pub(crate) rows_version: u64,
    rows_print: (usize, u64, Option<usize>, usize),
    opened: Option<i64>,
    outbox: Vec<SearchEffect>,
}

impl Default for SearchScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchScreen {
    /// No dialog and no body; attempts start at 1 (the machine's default).
    pub fn new() -> Self {
        Self {
            state: SearchState::default(),
            input: TextEdit::new(""),
            thumbs: ThumbCache::default(),
            grid_width: 0.0,
            visible_rows: 0..0,
            rows_version: 0,
            rows_print: (0, 0, None, 0),
            opened: None,
            outbox: Vec::new(),
        }
    }
    /// The machine state the view renders.
    pub fn state(&self) -> &SearchState {
        &self.state
    }
    /// The highlighted suggestion while the menu shows a `Ready` list (react-select's
    /// `focusedOption`), so the view can keep that row in view.
    pub fn selected(&self) -> Option<usize> {
        match &self.state {
            SearchState::Composing {
                phase: DialogPhase::Ready { selected, .. },
                ..
            } => *selected,
            _ => None,
        }
    }

    /// The dialog's text buffer (the machine holds the capped query text).
    pub(crate) fn input_edit(&self) -> &TextEdit {
        &self.input
    }
    pub(crate) fn input_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.input
    }
    /// The current dialog text, capped by the machine after every change.
    pub fn input_text(&self) -> &str {
        &self.input.text
    }
    /// Runs one event through the real [`step_search`] and syncs the view buffers: the input
    /// follows the machine's capped text, and the grid's row cache follows page changes only.
    pub fn dispatch(&mut self, event: SearchEvent) -> Vec<SearchEffect> {
        let effects = step_search(&mut self.state, event);
        self.sync_input();
        self.sync_rows();
        self.prune_thumbs();
        // Leaving search drops queued work (`ExitRequested`/`SessionEnded`/dismissal to Idle).
        self.drop_work_if_idle();
        effects
    }
    /// One press/key handler: step and queue the effects for the shell.
    pub fn push(&mut self, event: SearchEvent) {
        let effects = self.dispatch(event);
        // One timer slot: a newer schedule replaces every queued one (no stale queries stack).
        if effects
            .iter()
            .any(|effect| matches!(effect, SearchEffect::ScheduleSuggestions { .. }))
        {
            self.outbox
                .retain(|effect| !matches!(effect, SearchEffect::ScheduleSuggestions { .. }));
        }
        self.outbox.extend(effects);
    }
    /// Drains the effects the shell still has to run.
    pub fn take_effects(&mut self) -> Vec<SearchEffect> {
        std::mem::take(&mut self.outbox)
    }
    /// Replaces the whole machine state (fixtures and shell resets) and syncs the view.
    pub fn set_state(&mut self, state: SearchState) {
        self.state = state;
        self.sync_input();
        self.sync_rows();
        self.prune_thumbs();
        self.drop_work_if_idle();
    }

    fn drop_work_if_idle(&mut self) {
        if matches!(self.state, SearchState::Idle { .. }) {
            self.outbox.clear();
            self.opened = None;
        }
    }
    /// The result body showing behind the dialog, or the grid itself.
    pub fn results(&self) -> Option<&Results> {
        match &self.state {
            SearchState::Composing { results, .. } => results.as_ref(),
            SearchState::Showing { results, .. } => Some(results),
            SearchState::Idle { .. } => None,
        }
    }
    /// The files currently held by the result body (at most `MAX_SEARCH_RESULTS`).
    pub fn files(&self) -> &[StoreFile] {
        self.results().map_or(&[], |results| &results.page.files)
    }
    /// A tile press asks the app to open the viewer on that file (the gallery's path).
    pub fn open(&mut self, id: i64) {
        self.opened = Some(id);
    }
    /// The viewer request the shell drains after a poll.
    pub fn take_opened(&mut self) -> Option<i64> {
        self.opened.take()
    }

    /// Layout cache; true when the width moved. Never touches the machine.
    pub fn resized(&mut self, width: f32) -> bool {
        if (width - self.grid_width).abs() > 0.5 {
            self.grid_width = width.max(0.0);
            self.sync_rows();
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
        self.files().len().div_ceil(self.columns())
    }
    pub(crate) fn row_range(&self, index: usize) -> Range<usize> {
        let columns = self.columns();
        // An index from a page the state has since shrunk clamps to an empty range instead of
        // slicing past the live files.
        let start = index.saturating_mul(columns).min(self.files().len());
        start..(start + columns).min(self.files().len())
    }

    pub(crate) fn row_key(&self, index: usize) -> String {
        self.files()
            .get(self.row_range(index).start)
            .map_or_else(|| format!("row-{index}"), |file| format!("row-{}", file.id))
    }

    /// Infinite scroll: at the last mounted row, ask for the next page (showing grid only).
    pub fn request_more_if_at_end(&mut self, end: usize) -> bool {
        if self.row_count() == 0 || end < self.row_count() {
            return false;
        }
        let SearchState::Showing { results, .. } = &self.state else {
            return false;
        };
        if !matches!(results.phase, ResultsPhase::Ready { .. })
            || results.page.next_offset.is_none()
            || results.page.files.len() >= MAX_SEARCH_RESULTS
        {
            return false;
        }
        self.push(SearchEvent::LoadMoreRequested);
        true
    }

    /// The mounted row window; on-screen thumbs stay even above the active byte target.
    pub fn set_visible_rows(&mut self, rows: Range<usize>) {
        self.visible_rows = rows;
    }

    pub fn set_thumb(&mut self, id: i64, pixels: Pixels) {
        let protected = self.protected_thumb_ids();
        self.thumbs.insert(id, pixels, &protected);
    }

    /// How many thumbnail handles the screen currently holds (bounded by admission).
    pub fn thumb_count(&self) -> usize {
        self.thumbs.len()
    }
    /// Decoded bytes currently retained; admission caps keep this bounded.
    pub fn thumb_bytes(&self) -> usize {
        self.thumbs.bytes()
    }

    pub(crate) fn thumb(&self, id: i64) -> Option<&Pixels> {
        self.thumbs.get(id)
    }

    /// Drops thumbnails whose suggestion covers or grid tiles left the state.
    pub fn prune_thumbs(&mut self) {
        let live = self.live_thumb_ids();
        self.thumbs.prune(&live);
    }

    fn live_thumb_ids(&self) -> HashSet<i64> {
        let mut live: HashSet<i64> = self.files().iter().map(|file| file.id).collect();
        self.add_preview_ids(&mut live);
        live
    }

    /// On-screen thumbs: the mounted grid rows or a visible dialog's covers/previews.
    fn protected_thumb_ids(&self) -> HashSet<i64> {
        let columns = self.columns();
        let files = self.files();
        let start = (self.visible_rows.start * columns).min(files.len());
        let end = (self.visible_rows.end * columns).min(files.len());
        let mut protected: HashSet<i64> = files[start..end].iter().map(|file| file.id).collect();
        self.add_preview_ids(&mut protected);
        protected
    }

    fn add_preview_ids(&self, ids: &mut HashSet<i64>) {
        if let SearchState::Composing {
            phase: crate::machine::DialogPhase::Ready { suggestions, .. },
            ..
        } = &self.state
        {
            for suggestion in suggestions {
                ids.extend(suggestion.previews.iter().map(|file| file.id));
            }
        }
    }

    /// Mirrors the machine's capped input into the field.
    fn sync_input(&mut self) {
        match &self.state {
            SearchState::Composing { input, .. } => {
                if self.input.text != *input {
                    self.input.replace_text(input.as_str());
                }
            }
            SearchState::Idle { .. } => {
                if !self.input.text.is_empty() {
                    self.input.replace_text("");
                }
            }
            SearchState::Showing { .. } => {}
        }
    }

    /// A page or column change invalidates mounted rows (same-length refreshes can too).
    fn sync_rows(&mut self) {
        let (files, total, next) = self.results().map_or((0, 0, None), |results| {
            (results.page.files.len(), results.page.total, results.page.next_offset)
        });
        let print = (files, total, next, self.columns());
        if print != self.rows_print {
            self.rows_print = print;
            self.rows_version += 1;
        }
    }
}

/// Decoded-byte and entry bound for screen thumbnails (PLAN D6, `ente_media::ACTIVE_BYTES`),
/// shared with the Hidden section.
const THUMB_MAX_ENTRIES: usize = 512;
#[derive(Default)]
struct ThumbCache {
    entries: HashMap<i64, (Pixels, usize)>,
    bytes: usize,
}

impl ThumbCache {
    fn insert(&mut self, id: i64, pixels: Pixels, protected: &HashSet<i64>) {
        let (width, height) = pixels.size();
        let bytes = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        if bytes > ente_media::ACTIVE_BYTES {
            return;
        }
        if let Some((_, replaced)) = self.entries.remove(&id) {
            self.bytes -= replaced;
        }
        self.entries.insert(id, (pixels, bytes));
        self.bytes += bytes;
        // Evict a non-visible ring thumb; the on-screen set is the cap, so it may exceed
        // `ACTIVE_BYTES` and no protected thumb is dropped (`docs/design/thumbnails.md`).
        while self.entries.len() > THUMB_MAX_ENTRIES || self.bytes > ente_media::ACTIVE_BYTES {
            let Some(evicted) = self.entries.keys().copied().find(|id| !protected.contains(id)) else {
                break;
            };
            if let Some((_, bytes)) = self.entries.remove(&evicted) {
                self.bytes -= bytes;
            }
        }
    }

    fn get(&self, id: i64) -> Option<&Pixels> {
        self.entries.get(&id).map(|(pixels, _)| pixels)
    }

    fn prune(&mut self, live: &HashSet<i64>) {
        self.entries.retain(|id, _| live.contains(id));
        self.bytes = self.entries.values().map(|(_, bytes)| *bytes).sum();
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn bytes(&self) -> usize {
        self.bytes
    }
}
