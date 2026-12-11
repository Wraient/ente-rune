//! Gallery multi-selection, matching Electron's `FileList` selection at rev 82415edd:
//! hover checkbox (`FileList.tsx:1230-1235` `Check`, style `:1324-1419`),
//! click-to-toggle while selecting (`FileList.tsx:1189-1199` `handleClick`
//! with `selectOnClick`), Shift-click range select (`FileList.tsx:529-552`
//! `handleRangeSelect`, anchor set by `utils/photoFrame/index.ts:8`
//! `handleSelectCreator`),
//! per-day select-all checkbox (`FileList.tsx:477-499,749`), Escape clears
//! (`gallery/media/use-selection-shortcuts.ts:62`), Ctrl/Cmd+A selects all
//! (`use-selection-shortcuts.ts:63-68`).
//!
//! The bar's Hide action is offered by All, album and search views
//! (`utils/file-actions.ts:87,99,165,179`); its intent moves to the hidden-ops machine in the
//! shell (features never depend on each other). The hidden section's own Unhide action lives
//! in `ente-feature-hidden`.
//!
//! The machine owns no I/O: `step` returns effects the caller runs. Action-bar
//! presses emit intent effects carrying [`SelectionFile`]s (id + owner); the
//! trash machine owns the owner filter (design doc, "Only owned files").
//! `SelectionFile` mirrors `ente_feature_trash::SelectionFile` field for field;
//! features never depend on each other (AGENTS.md tier rules), so the shell
//! maps between them when T4 wires the machines together.

use std::collections::{HashMap, HashSet};

use jiff::civil::Date;

use crate::Item;

/// One selected file: id plus owner, carried so the next machine can filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionFile {
    pub id: i64,
    pub owner_id: i64,
}

impl From<&Item> for SelectionFile {
    fn from(item: &Item) -> Self {
        Self {
            id: item.id,
            owner_id: item.owner_id,
        }
    }
}

/// Whether anything is selected. `Selecting` always holds at least one file
/// (in timeline order) — empty collapses back to `None`, so "selecting" is
/// never a flag beside the set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SelectionState {
    #[default]
    None,
    Selecting {
        files: Vec<SelectionFile>,
        /// Official `rangeStartIndex`, held as a file id so a timeline reload
        /// keeps it pointing at the same photo. Set by any selecting press;
        /// cleared by any deselecting press.
        anchor: Option<i64>,
    },
}

/// Availability of the bar's mutation actions, projected each frame by the shell
/// from its file-ops machine. The link keeps one mutation in flight and the
/// file-ops machine ignores new requests while `Pending`, so the bar draws those
/// actions disabled rather than letting a second press do nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionActions {
    Ready,
    Pending,
}

/// How much of one day is selected, for the date-row checkbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaySelection {
    None,
    Partial,
    All,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionEvent {
    /// Tile body press while selecting (the view routes presses here only in
    /// `Selecting`; in `None` a tile press opens the viewer instead).
    TilePressed { id: i64, shift: bool },
    /// The tile's checkbox: enters selection from `None`, toggles in `Selecting`.
    CheckboxPressed { id: i64, shift: bool },
    /// Date-row checkbox: select the whole day, or clear it when fully selected.
    DayTogglePressed { day: Date },
    /// Select every item (Ctrl/Cmd+A, or the action bar's All toggle).
    SelectAll,
    /// Escape, or the action bar's close button.
    ClearRequested,
    /// Action bar: move the selection to trash.
    ActionMoveToTrash,
    /// Action bar: archive the selection.
    ActionArchive,
    /// Action bar: hide the selection (All, album and search views,
    /// `utils/file-actions.ts:87,99,165,179`).
    ActionHide,
    /// The timeline changed: prune gone files and a gone anchor.
    ItemsChanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionEffect {
    /// The view must run again (selection membership or the bar changed).
    Rebuild,
    /// Host intent: run the file-ops machine's MoveToTrash over these files.
    MoveToTrash { files: Vec<SelectionFile> },
    /// Host intent: archive these files.
    Archive { files: Vec<SelectionFile> },
    /// Host intent: hide these files through the hidden-ops machine.
    Hide { files: Vec<SelectionFile> },
}

impl SelectionState {
    pub fn is_selecting(&self) -> bool {
        matches!(self, SelectionState::Selecting { .. })
    }

    pub fn count(&self) -> usize {
        match self {
            SelectionState::None => 0,
            SelectionState::Selecting { files, .. } => files.len(),
        }
    }

    pub fn contains(&self, id: i64) -> bool {
        match self {
            SelectionState::None => false,
            SelectionState::Selecting { files, .. } => files.iter().any(|f| f.id == id),
        }
    }

    /// Selected files in timeline order; empty in `None`.
    pub fn files(&self) -> &[SelectionFile] {
        match self {
            SelectionState::None => &[],
            SelectionState::Selecting { files, .. } => files,
        }
    }

    /// Selected files belonging to `user_id` (the count label's "yours").
    pub fn own_count(&self, user_id: i64) -> usize {
        self.files().iter().filter(|f| f.owner_id == user_id).count()
    }

    /// Every item selected (drives the bar's All toggle, `GalleryMedia.tsx:209`).
    pub fn all_selected(&self, items: &[Item]) -> bool {
        !items.is_empty() && self.count() == items.len()
    }

    /// Selection coverage of `day`'s items.
    pub fn day_selection(&self, items: &[Item], day: Date) -> DaySelection {
        let mut total = 0usize;
        let mut picked = 0usize;
        for item in items {
            if item.day == day {
                total += 1;
                picked += usize::from(self.contains(item.id));
            }
        }
        match (total, picked) {
            (_, 0) => DaySelection::None,
            (total, picked) if picked == total => DaySelection::All,
            _ => DaySelection::Partial,
        }
    }
}

fn index_map(items: &[Item]) -> HashMap<i64, usize> {
    items.iter().enumerate().map(|(i, item)| (item.id, i)).collect()
}

fn index_of(items: &[Item], id: i64) -> Option<usize> {
    items.iter().position(|item| item.id == id)
}

fn id_set(files: &[SelectionFile]) -> HashSet<i64> {
    files.iter().map(|f| f.id).collect()
}

/// Rebuild `files` as the timeline-ordered members of `keep`. Bulk membership
/// changes (range, day, reconcile) go through here so they cost O(n + k)
/// instead of rescanning the growing selection per file.
fn rebuild(files: &mut Vec<SelectionFile>, items: &[Item], keep: &HashSet<i64>) -> bool {
    let next: Vec<SelectionFile> = items
        .iter()
        .filter(|item| keep.contains(&item.id))
        .map(SelectionFile::from)
        .collect();
    let changed = next != *files;
    *files = next;
    changed
}

/// Insert in timeline order or remove `item`; true when membership changed.
/// `index` maps id → timeline position, built once per event.
fn set_membership(files: &mut Vec<SelectionFile>, index: &HashMap<i64, usize>, item: &Item, select: bool) -> bool {
    if select {
        if files.iter().any(|f| f.id == item.id) {
            return false;
        }
        let at = index.get(&item.id).copied().unwrap_or(usize::MAX);
        let pos = files
            .iter()
            .position(|f| index.get(&f.id).copied().unwrap_or(usize::MAX) > at)
            .unwrap_or(files.len());
        files.insert(pos, SelectionFile::from(item));
        true
    } else if let Some(pos) = files.iter().position(|f| f.id == item.id) {
        files.remove(pos);
        true
    } else {
        false
    }
}

/// Plain toggle with official anchor semantics (`handleSelectCreator`): a
/// selecting press anchors on the file; any deselecting press clears the anchor
/// (`utils/photoFrame/index.ts:18-24` clears `rangeStartIndex` on every uncheck,
/// not only the anchor tile's).
fn toggle(
    files: &mut Vec<SelectionFile>,
    anchor: &mut Option<i64>,
    index: &HashMap<i64, usize>,
    item: &Item,
    select: bool,
) -> bool {
    let changed = set_membership(files, index, item, select);
    if select {
        *anchor = Some(item.id);
    } else {
        *anchor = None;
    }
    changed
}

/// Shift-click range (`handleRangeSelect`): when the whole inclusive range is
/// selected, deselect it; otherwise select it. Interior files keep the anchor;
/// the endpoint re-anchors (selecting) or clears it (deselecting), exactly as
/// the endpoint's own `handleSelect` call does upstream. No-op without an
/// anchor, on the anchor itself, or when either end left the timeline.
fn range_toggle(
    files: &mut Vec<SelectionFile>,
    anchor: &mut Option<i64>,
    index: &HashMap<i64, usize>,
    items: &[Item],
    target: &Item,
) -> bool {
    let Some(anchor_id) = *anchor else {
        return false;
    };
    if anchor_id == target.id {
        return false;
    }
    let (Some(&from), Some(&to)) = (index.get(&anchor_id), index.get(&target.id)) else {
        return false;
    };
    let (lo, hi) = (from.min(to), from.max(to));
    let selected = id_set(files);
    let in_range: HashSet<i64> = items[lo..=hi].iter().map(|item| item.id).collect();
    let select = !in_range.iter().all(|id| selected.contains(id));
    let next: HashSet<i64> = if select {
        selected.union(&in_range).copied().collect()
    } else {
        selected.difference(&in_range).copied().collect()
    };
    let changed = rebuild(files, items, &next);
    *anchor = select.then_some(target.id);
    changed
}

/// Plain or Shift press on one file inside `Selecting`.
fn press(
    files: &mut Vec<SelectionFile>,
    anchor: &mut Option<i64>,
    items: &[Item],
    index: &HashMap<i64, usize>,
    id: i64,
    shift: bool,
) -> bool {
    let Some(item) = items.iter().find(|item| item.id == id).copied() else {
        return false;
    };
    if shift {
        range_toggle(files, anchor, index, items, &item)
    } else {
        let select = !files.iter().any(|f| f.id == item.id);
        toggle(files, anchor, index, &item, select)
    }
}

fn all_of_day(items: &[Item], day: Date) -> Vec<SelectionFile> {
    items
        .iter()
        .filter(|item| item.day == day)
        .map(SelectionFile::from)
        .collect()
}

/// Collapse an emptied selection back to `None` (its only legal empty form).
fn finish(files: Vec<SelectionFile>, anchor: Option<i64>) -> SelectionState {
    if files.is_empty() {
        SelectionState::None
    } else {
        SelectionState::Selecting { files, anchor }
    }
}

/// The total transition table: every state × event pair is written out;
/// unhandled pairs change nothing and emit no effects. The state is taken out
/// for the match and stored back through [`finish`], so an emptied selection
/// always collapses to `None`.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut SelectionState, event: SelectionEvent, items: &[Item]) -> Vec<SelectionEffect> {
    let mut fx = Vec::new();
    let (mut files, mut anchor) = match std::mem::take(state) {
        SelectionState::None => (Vec::new(), None),
        SelectionState::Selecting { files, anchor } => (files, anchor),
    };
    let was_selecting = !files.is_empty();
    match (was_selecting, event) {
        (false, SelectionEvent::TilePressed { .. }) => {
            // The view opens the viewer instead; written out so the pair is explicit.
        }
        (false, SelectionEvent::CheckboxPressed { id, .. }) => {
            if let Some(item) = items.iter().find(|item| item.id == id) {
                files = vec![SelectionFile::from(item)];
                anchor = Some(item.id);
                fx.push(SelectionEffect::Rebuild);
            }
        }
        (false, SelectionEvent::DayTogglePressed { day }) => {
            files = all_of_day(items, day);
            if !files.is_empty() {
                fx.push(SelectionEffect::Rebuild);
            }
        }
        (false, SelectionEvent::SelectAll) => {
            files = items.iter().map(SelectionFile::from).collect();
            if !files.is_empty() {
                fx.push(SelectionEffect::Rebuild);
            }
        }
        (false, SelectionEvent::ClearRequested) => {}
        (false, SelectionEvent::ActionMoveToTrash) => {}
        (false, SelectionEvent::ActionArchive) => {}
        (false, SelectionEvent::ActionHide) => {}
        (false, SelectionEvent::ItemsChanged) => {}
        (true, SelectionEvent::TilePressed { id, shift } | SelectionEvent::CheckboxPressed { id, shift }) => {
            let index = index_map(items);
            if press(&mut files, &mut anchor, items, &index, id, shift) {
                fx.push(SelectionEffect::Rebuild);
            }
        }
        (true, SelectionEvent::DayTogglePressed { day }) => {
            let selected = id_set(&files);
            let day_ids: HashSet<i64> = items
                .iter()
                .filter(|item| item.day == day)
                .map(|item| item.id)
                .collect();
            let select = !day_ids.iter().all(|id| selected.contains(id));
            let next: HashSet<i64> = if select {
                selected.union(&day_ids).copied().collect()
            } else {
                selected.difference(&day_ids).copied().collect()
            };
            if rebuild(&mut files, items, &next) {
                fx.push(SelectionEffect::Rebuild);
            }
        }
        (true, SelectionEvent::SelectAll) => {
            let all: Vec<SelectionFile> = items.iter().map(SelectionFile::from).collect();
            if all != files {
                files = all;
                fx.push(SelectionEffect::Rebuild);
            }
        }
        (true, SelectionEvent::ClearRequested) => {
            files.clear();
            anchor = None;
            fx.push(SelectionEffect::Rebuild);
        }
        (true, SelectionEvent::ActionMoveToTrash) => {
            fx.push(SelectionEffect::MoveToTrash { files: files.clone() });
        }
        (true, SelectionEvent::ActionArchive) => {
            fx.push(SelectionEffect::Archive { files: files.clone() });
        }
        (true, SelectionEvent::ActionHide) => {
            fx.push(SelectionEffect::Hide { files: files.clone() });
        }
        (true, SelectionEvent::ItemsChanged) => {
            let before = (files.len(), anchor);
            let selected = id_set(&files);
            files = items
                .iter()
                .filter(|item| selected.contains(&item.id))
                .map(SelectionFile::from)
                .collect();
            if anchor.is_some_and(|a| index_of(items, a).is_none()) {
                anchor = None;
            }
            if (files.len(), anchor) != before {
                fx.push(SelectionEffect::Rebuild);
            }
        }
    }
    *state = finish(files, anchor);
    fx
}

#[cfg(test)]
mod hide_tests {
    use super::*;
    use crate::FileKind;
    use jiff::civil::Date;

    fn item(id: i64) -> Item {
        Item {
            id,
            owner_id: 7,
            creation_time: 0,
            day: Date::constant(2024, 1, 1),
            kind: FileKind::Image,
        }
    }

    /// All, album and search share this bar, so the one selecting state stands for all three
    /// (`utils/file-actions.ts:87,99,165,179`). Idle presses emit nothing.
    #[test]
    fn hide_is_offered_while_selecting() {
        let items = [item(1), item(2)];
        let mut state = SelectionState::None;
        assert!(step(&mut state, SelectionEvent::ActionHide, &items).is_empty());
        step(&mut state, SelectionEvent::SelectAll, &items);
        let fx = step(&mut state, SelectionEvent::ActionHide, &items);
        assert!(matches!(fx.as_slice(), [SelectionEffect::Hide { files }] if files.len() == 2));
    }
}
