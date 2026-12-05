//! Row-key and pill lookups plus keyboard seeking for the scrubber, split out of
//! `scrubber.rs` to keep each file under the 800-line cap.
#![forbid(unsafe_code)]

use rune::{Key, Live};

use crate::timeline::{Marker, month_for_row};
use crate::view::VIEWPORT;

use super::ScrollLive;

impl ScrollLive {
    pub(crate) fn ticks(&self) -> Vec<(Marker, Live<[f32; 2]>)> {
        let markers = self.markers.borrow();
        let tops = self.tick_tops.borrow();
        markers.iter().cloned().zip(tops.iter().cloned()).collect()
    }

    /// A marker's row key for `Tx::scroll_key_to`: the year button seeks exactly what the
    /// pill previews for the same tick, in the viewport's own space.
    pub(crate) fn marker_key(&self, marker: &Marker) -> Option<String> {
        self.row_keys.borrow().get(marker.row).cloned()
    }

    fn month_key(&self, row: usize) -> Option<String> {
        self.row_keys.borrow().get(row).cloned()
    }

    /// Keyboard seeking on the focused thumb (DateScrubber.tsx:273-295): arrows move one
    /// month, Home and End jump to the ends. Unknown keys are left for focus navigation.
    /// Months step by INDEX in row space: the current month is the viewport's presented
    /// first row (`month_for_row`), Down seeks the next month's row key and Up the
    /// previous one via `Tx::scroll_key_to` (the same row-key mechanism as year ticks).
    /// Months sharing one packed date row are a single stop: like upstream
    /// `adjacentMonthOffset`/`indexAtOffset`, which group equal offsets, stepping skips to
    /// the next month on a different row, so every seek visibly moves. At End the first
    /// Up aligns the last month header above the viewport (upstream's End branch,
    /// timeline.ts:77-83); the presented row already belongs to that month, so the
    /// ordinary previous-month step would skip it. Exact content offsets are never mixed
    /// with Rune's estimated live offset/maximum, which drift by tens of thousands of
    /// points; Home and End keep their instant offset jumps to the ends.
    pub(crate) fn seek_key(&self, key: &Key, tx: &mut rune::Tx) -> bool {
        enum Seek {
            Offset(f32),
            Row(String),
        }
        let target = {
            let months = self.months.borrow();
            if months.is_empty() {
                return false;
            }
            let start = self.visible_start().unwrap_or(0);
            // At End the viewport's first row already belongs to the last reachable
            // month, so the ordinary previous-month step would skip that month's own
            // header. Upstream handles End separately (timeline.ts:77-83).
            let at_end = self.at_end();
            let current = month_for_row(&months, start)
                .and_then(|m| months.iter().position(|x| x == m))
                .unwrap_or(0);
            let current_row = months.get(current).map(|m| m.row);
            // Adjacent months on other rows, skipping packed same-row months (a seek to
            // the current row would not move).
            let next_on_other_row = months
                .iter()
                .enumerate()
                .skip(current + 1)
                .find(|(_, m)| Some(m.row) != current_row)
                .map(|(_, m)| m);
            let prev_on_other_row = months
                .iter()
                .enumerate()
                .take(current)
                .rev()
                .find(|(_, m)| Some(m.row) != current_row)
                .map(|(_, m)| m);
            match key {
                Key::Home => Some(Seek::Offset(0.0)),
                Key::End => Some(Seek::Offset(self.at.get()[1].max(0.0))),
                Key::Down | Key::Right => next_on_other_row
                    .and_then(|m| self.month_key(m.row))
                    .map(Seek::Row)
                    .or_else(|| Some(Seek::Offset(self.at.get()[1].max(0.0)))),
                Key::Up | Key::Left if at_end => {
                    let offset = self.at.get()[0];
                    months
                        .iter()
                        .rev()
                        .find(|m| m.row < start || (m.row == start && m.offset < offset - 0.5))
                        .and_then(|m| self.month_key(m.row))
                        .map(Seek::Row)
                        .or(Some(Seek::Offset(0.0)))
                }
                Key::Up | Key::Left => {
                    if current == 0 {
                        Some(Seek::Offset(0.0))
                    } else {
                        prev_on_other_row.and_then(|m| self.month_key(m.row)).map(Seek::Row)
                    }
                }
                _ => None,
            }
        };
        let Some(target) = target else {
            return false;
        };
        // The web clears the hover so the pill follows the sought scroll (DateScrubber.tsx:293).
        // The pill text rebuilds in the view, so keyboard seeks run it. A held drag's
        // requested row belongs to the pointer's old gesture: retire it so a later Move
        // inside that stale row's interval seeks the pointer's row again (#86).
        self.clear_hover();
        self.drag_target.set(None);
        self.refresh();
        match target {
            Seek::Offset(at) => tx.scroll_to_instant(VIEWPORT, 0.0, at),
            Seek::Row(key) => tx.scroll_key_to(key, 0.0),
        }
        true
    }

    /// The pill's month label for the current preview, if the pill draws.
    pub(crate) fn pill_label(&self) -> Option<String> {
        self.pill_month().map(|m| m.label)
    }

    /// Whether the pill text the view built still matches the current preview: moves that
    /// stay inside one month publish positions through lives and skip the view.
    pub(crate) fn pill_text_current(&self) -> bool {
        self.pill_label().as_deref().unwrap_or("") == self.built_label.borrow().as_str()
    }

    /// Record the label the view just built the pill with.
    pub(crate) fn mark_pill_built(&self, label: &str) {
        *self.built_label.borrow_mut() = label.to_owned();
    }
}
