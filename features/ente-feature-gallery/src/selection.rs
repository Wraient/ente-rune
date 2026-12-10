//! Gallery multi-selection, matching Electron's `FileList` selection at rev 82415edd:
//! hover checkbox (`FileList.tsx:1288,1334` `Check`), click-to-toggle while
//! selecting (`FileList.tsx:1246-1253` `handleClick` with `selectOnClick`),
//! Shift-click range select (`FileList.tsx:534-559` `handleRangeSelect`,
//! anchor set by `utils/photoFrame/index.ts:7` `handleSelectCreator`),
//! per-day select-all checkbox (`FileList.tsx:477-499,749`), Escape clears
//! (`gallery/media/use-selection-shortcuts.ts:62`), Ctrl/Cmd+A selects all
//! (`use-selection-shortcuts.ts:63-68`).
//!
//! The machine owns no I/O: `step` returns effects the caller runs. Action-bar
//! presses emit intent effects carrying [`SelectionFile`]s (id + owner); the
//! trash machine owns the owner filter (design doc, "Only owned files").
//! `SelectionFile` mirrors `ente_feature_trash::SelectionFile` field for field;
//! features never depend on each other (AGENTS.md tier rules), so the shell
//! maps between them when T4 wires the machines together.

use std::collections::HashMap;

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
        /// keeps it pointing at the same photo. Set when a file is selected by
        /// a plain press, cleared when that press deselects it.
        anchor: Option<i64>,
    },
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
/// selecting press anchors on the file; a deselecting press of the anchor
/// clears the anchor.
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
    } else if *anchor == Some(item.id) {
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
    let fully = items[lo..=hi].iter().all(|item| files.iter().any(|f| f.id == item.id));
    let select = !fully;
    let mut changed = false;
    for item in &items[lo..=hi] {
        if item.id != target.id {
            changed |= set_membership(files, index, item, select);
        }
    }
    changed |= set_membership(files, index, target, select);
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
        (false, SelectionEvent::ItemsChanged) => {}
        (true, SelectionEvent::TilePressed { id, shift }) | (true, SelectionEvent::CheckboxPressed { id, shift }) => {
            let index = index_map(items);
            if press(&mut files, &mut anchor, items, &index, id, shift) {
                fx.push(SelectionEffect::Rebuild);
            }
        }
        (true, SelectionEvent::DayTogglePressed { day }) => {
            let day_files = all_of_day(items, day);
            let select = !day_files.iter().all(|f| files.iter().any(|g| g.id == f.id));
            let index = index_map(items);
            let mut changed = false;
            for f in &day_files {
                if let Some(item) = items.iter().find(|item| item.id == f.id) {
                    changed |= set_membership(&mut files, &index, item, select);
                }
            }
            if changed {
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
        (true, SelectionEvent::ItemsChanged) => {
            let before = (files.len(), anchor);
            files = items
                .iter()
                .filter(|item| files.iter().any(|f| f.id == item.id))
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
mod tests {
    use jiff::civil::date;

    use super::*;
    use crate::FileKind;

    fn item(id: i64, owner_id: i64, day: Date) -> Item {
        Item {
            id,
            owner_id,
            creation_time: id,
            day,
            kind: FileKind::Image,
        }
    }

    /// Six photos: ids 10..13 on day one (owner 7), 14..15 on day two (owner 9).
    fn items() -> Vec<Item> {
        let (d1, d2) = (date(2026, 12, 1), date(2026, 11, 30));
        vec![
            item(10, 7, d1),
            item(11, 7, d1),
            item(12, 7, d1),
            item(13, 7, d1),
            item(14, 9, d2),
            item(15, 9, d2),
        ]
    }

    fn ids(state: &SelectionState) -> Vec<i64> {
        state.files().iter().map(|f| f.id).collect()
    }

    fn press(state: &mut SelectionState, event: SelectionEvent, items: &[Item]) {
        step(state, event, items);
    }

    #[test]
    fn checkbox_enters_selection_and_tile_toggles_while_selecting() {
        let items = items();
        let mut state = SelectionState::None;
        press(
            &mut state,
            SelectionEvent::CheckboxPressed { id: 11, shift: false },
            &items,
        );
        assert_eq!(ids(&state), [11]);
        press(&mut state, SelectionEvent::TilePressed { id: 13, shift: false }, &items);
        assert_eq!(ids(&state), [11, 13], "insertion keeps timeline order");
        press(&mut state, SelectionEvent::TilePressed { id: 11, shift: false }, &items);
        assert_eq!(ids(&state), [13]);
        press(&mut state, SelectionEvent::TilePressed { id: 13, shift: false }, &items);
        assert_eq!(state, SelectionState::None, "toggling the last file exits selection");
    }

    #[test]
    fn tile_press_in_none_changes_nothing() {
        let items = items();
        let mut state = SelectionState::None;
        let fx = step(&mut state, SelectionEvent::TilePressed { id: 10, shift: false }, &items);
        assert_eq!(state, SelectionState::None);
        assert!(fx.is_empty());
    }

    #[test]
    fn shift_press_selects_the_range_and_reanchors_on_the_endpoint() {
        let items = items();
        let mut state = SelectionState::None;
        press(
            &mut state,
            SelectionEvent::CheckboxPressed { id: 10, shift: false },
            &items,
        );
        press(&mut state, SelectionEvent::TilePressed { id: 12, shift: true }, &items);
        assert_eq!(ids(&state), [10, 11, 12]);
        // Anchor moved to 12: a second shift-press ranges 12..14.
        press(&mut state, SelectionEvent::TilePressed { id: 14, shift: true }, &items);
        assert_eq!(ids(&state), [10, 11, 12, 13, 14]);
    }

    #[test]
    fn shift_press_over_a_fully_selected_range_deselects_it_and_clears_anchor() {
        let items = items();
        let mut state = SelectionState::None;
        press(
            &mut state,
            SelectionEvent::CheckboxPressed { id: 10, shift: false },
            &items,
        );
        press(&mut state, SelectionEvent::TilePressed { id: 12, shift: true }, &items);
        // Anchor is 12 now; range 12..10 is fully selected, so the whole
        // inclusive range deselects upstream (loop plus endpoint), emptying
        // the selection (FileList.tsx:549-557).
        press(&mut state, SelectionEvent::TilePressed { id: 10, shift: true }, &items);
        assert_eq!(state, SelectionState::None);
        // Anchor cleared upstream: a further shift-press does nothing.
        press(&mut state, SelectionEvent::TilePressed { id: 14, shift: true }, &items);
        assert_eq!(state, SelectionState::None);
    }

    #[test]
    fn deselecting_the_anchor_by_plain_press_clears_it() {
        let items = items();
        let mut state = SelectionState::None;
        press(
            &mut state,
            SelectionEvent::CheckboxPressed { id: 10, shift: false },
            &items,
        );
        press(&mut state, SelectionEvent::TilePressed { id: 11, shift: false }, &items);
        // Anchor is 11 (last selecting press). Deselect it, then shift-press: no range.
        press(&mut state, SelectionEvent::TilePressed { id: 11, shift: false }, &items);
        assert_eq!(ids(&state), [10]);
        press(&mut state, SelectionEvent::TilePressed { id: 13, shift: true }, &items);
        assert_eq!(ids(&state), [10], "no anchor, no range (FileList.tsx:536)");
    }

    #[test]
    fn day_toggle_selects_then_clears_the_day() {
        let items = items();
        let d1 = date(2026, 12, 1);
        let mut state = SelectionState::None;
        press(&mut state, SelectionEvent::DayTogglePressed { day: d1 }, &items);
        assert_eq!(ids(&state), [10, 11, 12, 13]);
        assert_eq!(state.day_selection(&items, d1), DaySelection::All);
        press(&mut state, SelectionEvent::TilePressed { id: 12, shift: false }, &items);
        assert_eq!(state.day_selection(&items, d1), DaySelection::Partial);
        // Partial: the day checkbox selects the rest instead of clearing.
        press(&mut state, SelectionEvent::DayTogglePressed { day: d1 }, &items);
        assert_eq!(state.day_selection(&items, d1), DaySelection::All);
        press(&mut state, SelectionEvent::DayTogglePressed { day: d1 }, &items);
        assert_eq!(state, SelectionState::None);
    }

    #[test]
    fn clear_and_select_all_round_trip() {
        let items = items();
        let mut state = SelectionState::None;
        step(&mut state, SelectionEvent::SelectAll, &items);
        assert_eq!(ids(&state), [10, 11, 12, 13, 14, 15]);
        assert!(state.all_selected(&items));
        assert_eq!(state.own_count(7), 4);
        assert_eq!(state.own_count(9), 2);
        step(&mut state, SelectionEvent::ClearRequested, &items);
        assert_eq!(state, SelectionState::None);
        step(&mut state, SelectionEvent::ClearRequested, &items);
        assert_eq!(state, SelectionState::None, "clear in None is a no-op");
    }

    #[test]
    fn actions_emit_intents_with_owners_and_keep_the_selection() {
        let items = items();
        let mut state = SelectionState::None;
        press(
            &mut state,
            SelectionEvent::CheckboxPressed { id: 14, shift: false },
            &items,
        );
        press(&mut state, SelectionEvent::TilePressed { id: 10, shift: false }, &items);
        let fx = step(&mut state, SelectionEvent::ActionMoveToTrash, &items);
        assert_eq!(
            fx,
            [SelectionEffect::MoveToTrash {
                files: vec![
                    SelectionFile { id: 10, owner_id: 7 },
                    SelectionFile { id: 14, owner_id: 9 },
                ],
            }]
        );
        assert_eq!(ids(&state), [10, 14], "the trash machine owns clearing, not the press");
        let fx = step(&mut state, SelectionEvent::ActionArchive, &items);
        assert!(matches!(fx.as_slice(), [SelectionEffect::Archive { .. }]));
        let mut none = SelectionState::None;
        assert!(step(&mut none, SelectionEvent::ActionMoveToTrash, &items).is_empty());
    }

    #[test]
    fn items_changed_prunes_files_anchor_and_refreshes_owners() {
        let items = items();
        let mut state = SelectionState::None;
        press(
            &mut state,
            SelectionEvent::CheckboxPressed { id: 11, shift: false },
            &items,
        );
        press(&mut state, SelectionEvent::TilePressed { id: 14, shift: false }, &items);
        // 11 and the anchor (14) vanish; survivors keep timeline order.
        let fewer: Vec<Item> = items.iter().filter(|i| i.id != 11 && i.id != 14).copied().collect();
        step(&mut state, SelectionEvent::ItemsChanged, &fewer);
        assert_eq!(state, SelectionState::None);

        press(
            &mut state,
            SelectionEvent::CheckboxPressed { id: 10, shift: false },
            &items,
        );
        let reowned: Vec<Item> = items
            .iter()
            .map(|i| if i.id == 10 { item(10, 42, i.day) } else { *i })
            .collect();
        step(&mut state, SelectionEvent::ItemsChanged, &reowned);
        assert_eq!(state.files(), [SelectionFile { id: 10, owner_id: 42 }]);
    }

    #[test]
    fn unknown_ids_change_nothing() {
        let items = items();
        let mut state = SelectionState::None;
        step(
            &mut state,
            SelectionEvent::CheckboxPressed { id: 999, shift: false },
            &items,
        );
        assert_eq!(state, SelectionState::None);
        press(
            &mut state,
            SelectionEvent::CheckboxPressed { id: 10, shift: false },
            &items,
        );
        step(&mut state, SelectionEvent::TilePressed { id: 999, shift: true }, &items);
        assert_eq!(ids(&state), [10]);
    }
}
