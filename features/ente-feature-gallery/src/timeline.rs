//! The scrubber's months and tick markers, ported from the official date scrubber.
//!
//! Source: web/apps/photos/src/components/date-scrubber/timeline.ts at ente 82415ed
//! (`createTimeline`, `indexAtOffset`, `adjacentMonthOffset`, `timelineMarkers`) and
//! web/apps/photos/src/components/date-scrubber/DateScrubber.tsx (`monthAt`, `seek`).
//! Offsets are exact content points used for overflow and month grouping. With a distinct
//! tail row, ticks use row-index fractions (`min(row / last_reachable_row, 1)`) in the track's
//! space so every scrubber computation shares one space with the thumb; with zero or one
//! reachable tail row they use Electron's clamped offset fraction instead. Rune 45e2375 has
//! no exact per-row-height API (`virtual_rows` estimates every unmeasured row with one
//! height), so offset-based ticks drift from the viewport's scroll maximum; seeks go by row
//! key (`Tx::scroll_key_to`) and the pill reads the viewport's presented first row, which
//! provably lands on the right year even as estimates shift.

#![forbid(unsafe_code)]

use std::collections::HashSet;

use crate::Item;
use crate::layout::Row;
use crate::machine::Layout;

/// One month on the timeline, newest first: its content offset and labels. The offsets are
/// ascending, like `monthOffsets` (timeline.ts:43-46): the newest month sits nearest the top.
/// `row` is the date row that introduces the month, for row-key seeks and row-fraction ticks
/// (single space with the thumb; Rune has no exact per-row-height API).
#[derive(Clone, Debug, PartialEq)]
pub struct MonthMark {
    /// Content offset of the row that introduces the month (`totalHeight` at that row,
    /// timeline.ts:22-31).
    pub offset: f32,
    /// Index into `Layout::rows` of the date row that introduces the month.
    pub row: usize,
    pub year: i32,
    /// 1-12.
    pub month: u8,
    /// `"June 2024"`: `Intl.DateTimeFormat` month-long/year-numeric (DateScrubber.tsx:51-59).
    pub label: String,
    /// First month of its year seen newest-first (`yearStart`, timeline.ts:29).
    pub year_start: bool,
}

/// A drawn tick: a year button (`yearStart`) or a month dot.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    /// `min(row / last_reachable_row, 1)`: the tick's place along the track, so a resize only
    /// re-multiplies instead of recomputing months. Row fractions share the thumb's
    /// track space without needing Rune's exact per-row heights; with zero or one reachable
    /// tail row the tick uses `min(offset, max) / max`, the thumb's offset space there.
    pub frac: f32,
    /// Index into `Layout::rows` of the month's introducing row, for row-key seeks.
    pub row: usize,
    pub year: i32,
    /// 1-12, for the year button's own-month pill preview on packed rows.
    pub month: u8,
    pub year_start: bool,
    /// The month's `"June 2024"` label (the year button's accessible name).
    pub label: String,
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// `"June 2024"`, as the official month pill and year-button names print it.
pub fn month_label(year: i32, month: u8) -> String {
    format!("{} {year}", MONTHS[(month as usize).clamp(1, 12) - 1])
}

/// Months from the laid-out rows, newest first. A month's offset is the top of the date row
/// that first shows it, matching `createTimeline` (timeline.ts:18-35), where every date in
/// one row shares the row's starting offset. `row` is that date row's index, for row-key
/// seeks and row-fraction ticks in the thumb's single space.
pub fn build_months(items: &[Item], layout: &Layout) -> (Vec<MonthMark>, f32) {
    let mut months = Vec::new();
    let mut seen_months = HashSet::new();
    let mut seen_years = HashSet::new();
    let mut top = 0.0;
    for (row_idx, row) in layout.rows.iter().enumerate() {
        if let Row::Dates(cells) = row {
            for cell in cells {
                if let Some(item) = items.get(cell.first) {
                    let year = item.day.year() as i32;
                    let month = item.day.month() as u8;
                    if seen_months.insert((year, month)) {
                        months.push(MonthMark {
                            offset: top,
                            row: row_idx,
                            year,
                            month,
                            label: month_label(year, month),
                            year_start: seen_years.insert(year),
                        });
                    }
                }
            }
        }
        top += row.height(&layout.grid);
    }
    (months, top)
}

/// Test reference oracle for the upstream offset index (timeline.ts:65-69). Production
/// seeks in row space; kept to check the row mapping against the ported offset model.
#[cfg(test)]
pub fn index_at_offset(offsets: &[f32], offset: f32) -> usize {
    let end = offsets.partition_point(|v| *v <= offset);
    if end == 0 {
        return 0;
    }
    let pivot = offsets[end - 1];
    offsets.partition_point(|v| *v < pivot)
}

/// The month to seek with the keyboard (timeline.ts:71-94): `older` is ArrowDown/Right,
/// `newer` ArrowUp/Left (DateScrubber.tsx:279-289). `bottom` is the floored maximum scroll
/// offset: at or past it, newer goes to the last month at or under it (timeline.ts:77-83).
/// `None` means the key does nothing, as `seek(undefined)` returns early upstream.
/// Test reference only: `ScrollLive::seek_key` is the production row-space path.
#[cfg(test)]
pub fn adjacent_month_offset(offsets: &[f32], offset: f32, older: bool, bottom: f32) -> Option<f32> {
    if !older && offset > 0.0 && offset >= bottom {
        let first = offsets.partition_point(|v| *v < bottom);
        return Some(first.checked_sub(1).map_or(0.0, |i| offsets[i]));
    }
    let rounded = offset + 1.0;
    if older {
        let boundary = rounded.max(offsets.first().copied().unwrap_or(0.0));
        let i = offsets.partition_point(|v| *v <= boundary);
        return offsets.get(i).copied();
    }
    let current = index_at_offset(offsets, rounded);
    let previous = index_at_offset(offsets, offsets.get(current).copied().unwrap_or(0.0) - 1.0);
    if previous == current {
        Some(0.0)
    } else {
        offsets.get(previous).copied()
    }
}

/// The month `offset` sits in (DateScrubber.tsx:60-64): past the floored maximum everything
/// is the oldest month. Test reference only; the pill seeks months by row.
#[cfg(test)]
pub fn month_at(months: &[MonthMark], offset: f32, bottom: f32) -> Option<&MonthMark> {
    if months.is_empty() {
        return None;
    }
    if offset > 0.0 && offset >= bottom {
        return months.last();
    }
    let mut probe = Vec::with_capacity(months.len());
    probe.extend(months.iter().map(|m| m.offset));
    Some(&months[index_at_offset(&probe, offset + 1.0).min(months.len() - 1)])
}

/// Which months draw ticks (timeline.ts:96-124): year starts first, then the rest, each kept
/// only when no kept tick sits within its gap (48 year-year, 24 year-month, 12 month-month).
/// `last_reachable_row` is the first visible row at End, derived from the laid-out
/// tail heights and viewport. Every marker and the thumb use this row-space endpoint;
/// months below it clamp to 1, like upstream `Math.min(month.offset, maxOffset)`.
/// `max_offset` only determines whether the library overflows.
pub fn timeline_markers(months: &[MonthMark], last_reachable_row: usize, track: f32, max_offset: f32) -> Vec<Marker> {
    if last_reachable_row == 0 || track <= 0.0 || max_offset <= 0.0 {
        return Vec::new();
    }
    let total = last_reachable_row as f32;
    place_markers(months, track, |mark| mark.row as f32 / total * track)
}

/// Electron's own `timelineMarkers` space (`position = min(offset, max) / max * track`,
/// timeline.ts:96-124), used when the rows have no distinct tail endpoint: with zero or one
/// reachable tail row the row fractions have only one or two stops, so the thumb, pill and
/// ticks share the clamped offset fraction instead (DateScrubber.tsx:46-48).
pub fn timeline_markers_by_offset(months: &[MonthMark], track: f32, max_offset: f32) -> Vec<Marker> {
    if track <= 0.0 || max_offset <= 0.0 {
        return Vec::new();
    }
    place_markers(months, track, |mark| mark.offset.min(max_offset) / max_offset * track)
}

/// The shared year-first ordering and 48/24/12 point gap suppression. `position` maps a
/// month to its track point; the marker keeps the month's introducing row for row-key seeks.
fn place_markers(months: &[MonthMark], track: f32, position: impl Fn(&MonthMark) -> f32) -> Vec<Marker> {
    let mut placed: Vec<(f32, bool)> = Vec::new();
    let mut out = Vec::new();
    for mark in months
        .iter()
        .filter(|m| m.year_start)
        .chain(months.iter().filter(|m| !m.year_start))
    {
        let at = position(mark).clamp(0.0, track);
        let gap = |other_year_start: bool| {
            if mark.year_start && other_year_start {
                48.0
            } else if mark.year_start || other_year_start {
                24.0
            } else {
                12.0
            }
        };
        if placed
            .iter()
            .any(|(other, year_start)| (other - at).abs() < gap(*year_start))
        {
            continue;
        }
        placed.push((at, mark.year_start));
        out.push(Marker {
            frac: at / track,
            row: mark.row,
            year: mark.year,
            month: mark.month,
            year_start: mark.year_start,
            label: mark.label.clone(),
        });
    }
    out
}

/// The month at a live clamped offset, matching `monthAt` (DateScrubber.tsx:60-64): at or
/// past the floored maximum everything is the oldest month; otherwise the first month whose
/// introducing row starts at the highest offset at or before `offset + 1` (the rounding
/// already sits inside the next month's row, and equal packed-row offsets keep the first
/// month, like `month_at`).
pub fn month_at_offset(months: &[MonthMark], offset: f32, max_offset: f32) -> Option<MonthMark> {
    if months.is_empty() {
        return Option::None;
    }
    if offset > 0.0 && offset >= max_offset.floor() {
        return months.last().cloned();
    }
    let probe = offset + 1.0;
    let mut at = 0;
    for (i, month) in months.iter().enumerate() {
        if month.offset > probe {
            break;
        }
        if month.offset > months[at].offset {
            at = i;
        }
    }
    months.get(at).cloned()
}

/// The month holding layout row `row`: the last month whose introducing row sits strictly
/// before it, or the first month introducing exactly this row. Rows between date headers
/// (tile rows) belong to the preceding date row's month; when several months share one
/// packed date row, the first wins, matching `index_at_offset` which selects the first
/// equal-position month (timeline.ts:65-69).
pub fn month_for_row(months: &[MonthMark], row: usize) -> Option<&MonthMark> {
    if months.is_empty() {
        return None;
    }
    let mut at: Option<&MonthMark> = None;
    for m in months {
        if m.row < row {
            // Keep the first month of each row group: later months sharing the same
            // introducing row do not displace it, so following tile rows hold the
            // group's first month like `index_at_offset` does for equal offsets.
            if at.is_none_or(|a: &MonthMark| a.row < m.row) {
                at = Some(m);
            }
        } else if m.row == row {
            // First month introducing this row wins; later months sharing the row do not
            // displace it.
            return Some(m);
        } else {
            break;
        }
    }
    Some(at.unwrap_or(&months[0]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn mark(offset: f32, year: i32, year_start: bool) -> MonthMark {
        MonthMark {
            offset,
            row: 0,
            year,
            month: 6,
            label: month_label(year, 6),
            year_start,
        }
    }

    fn row_mark(row: usize, year: i32, year_start: bool) -> MonthMark {
        MonthMark {
            offset: row as f32 * 250.0,
            row,
            year,
            month: 6,
            label: month_label(year, 6),
            year_start,
        }
    }

    #[test]
    fn month_labels_use_long_month_and_year() {
        assert_eq!(month_label(2024, 6), "June 2024");
        assert_eq!(month_label(2026, 12), "December 2026");
        assert_eq!(month_label(2017, 1), "January 2017");
    }

    #[test]
    fn index_at_offset_finds_the_row_holding_the_offset() {
        let offsets = [0.0, 72.0, 200.0, 200.0, 350.0];
        assert_eq!(index_at_offset(&offsets, -5.0), 0);
        assert_eq!(index_at_offset(&offsets, 0.0), 0);
        assert_eq!(index_at_offset(&offsets, 71.0), 0);
        assert_eq!(index_at_offset(&offsets, 72.0), 1);
        assert_eq!(index_at_offset(&offsets, 200.0), 2);
        assert_eq!(index_at_offset(&offsets, 349.0), 2);
        assert_eq!(index_at_offset(&offsets, 350.0), 4);
        assert_eq!(index_at_offset(&offsets, 1e9), 4);
    }

    #[test]
    fn adjacent_month_moves_one_month_and_stops_at_the_ends() {
        let offsets = [72.0, 500.0, 900.0];
        // From the top the `+1` rounding already sits inside the first month's row, so
        // older goes to the second month (timeline.ts:85-89).
        assert_eq!(adjacent_month_offset(&offsets, 0.0, true, 1000.0), Some(500.0));
        assert_eq!(adjacent_month_offset(&offsets, 72.0, true, 1000.0), Some(500.0));
        assert_eq!(adjacent_month_offset(&offsets, 500.0, true, 1000.0), Some(900.0));
        assert_eq!(adjacent_month_offset(&offsets, 900.0, true, 1000.0), None);
        assert_eq!(adjacent_month_offset(&offsets, 900.0, false, 1000.0), Some(500.0));
        assert_eq!(adjacent_month_offset(&offsets, 500.0, false, 1000.0), Some(72.0));
        assert_eq!(adjacent_month_offset(&offsets, 72.0, false, 1000.0), Some(0.0));
        assert_eq!(adjacent_month_offset(&offsets, 0.0, false, 1000.0), Some(0.0));
    }

    #[test]
    fn adjacent_month_past_the_bottom_goes_to_the_oldest_month() {
        // At or past the floored maximum, newer goes to the last month at or under it
        // (timeline.ts:77-83).
        let offsets = [72.0, 500.0, 900.0];
        assert_eq!(adjacent_month_offset(&offsets, 1000.0, false, 1000.0), Some(900.0));
        assert_eq!(adjacent_month_offset(&offsets, 1200.0, false, 1000.0), Some(900.0));
    }

    #[test]
    fn month_at_picks_the_month_for_an_offset() {
        let months = vec![mark(0.0, 2026, true), mark(500.0, 2025, true), mark(900.0, 2024, true)];
        assert_eq!(month_at(&months, 0.0, 1000.0).unwrap().year, 2026);
        // The `+1` rounding already sits inside the next month's row (DateScrubber.tsx:61-64).
        assert_eq!(month_at(&months, 499.0, 1000.0).unwrap().year, 2025);
        assert_eq!(month_at(&months, 500.0, 1000.0).unwrap().year, 2025);
        assert_eq!(month_at(&months, 1000.0, 1000.0).unwrap().year, 2024);
        assert_eq!(month_at(&months, 5000.0, 1000.0).unwrap().year, 2024);
        assert!(month_at(&[], 0.0, 0.0).is_none());
    }

    #[test]
    fn markers_keep_year_starts_first_and_suppress_close_ticks() {
        // Year starts sort before month ticks however close, and close ticks collapse
        // (timeline.ts:103-106, :109-120). Rows 0-2 sit within 24 px on a 500 pt track
        // over 100 rows (5 px per row), so the two month dots collapse; row 90 sits
        // 440 px down, past the 48 px year-year gap.
        let months = vec![
            row_mark(0, 2026, true),
            row_mark(1, 2026, false),
            row_mark(2, 2026, false),
            row_mark(90, 2025, true),
        ];
        let markers = timeline_markers(&months, 100, 500.0, 1e9);
        assert_eq!(markers.len(), 2);
        assert!(markers.iter().all(|m| m.year_start));
        assert_eq!((markers[0].frac, markers[1].frac), (0.0, 0.9));
        assert_eq!((markers[0].row, markers[1].row), (0, 90));
    }

    #[test]
    fn markers_keep_spread_month_ticks() {
        // Four months spread 30 rows apart (150 px on a 500 pt track over 100 rows)
        // clear the 24 px year-month and 12 px month-month gaps.
        let months = vec![
            row_mark(0, 2026, true),
            row_mark(30, 2026, false),
            row_mark(60, 2026, false),
            row_mark(90, 2025, true),
        ];
        let markers = timeline_markers(&months, 100, 500.0, 1e9);
        assert_eq!(markers.len(), 4, "{markers:?}");
    }

    #[test]
    fn markers_vanish_without_something_to_scroll() {
        let months = vec![row_mark(0, 2026, true)];
        assert!(timeline_markers(&months, 0, 500.0, 1e9).is_empty());
        assert!(timeline_markers(&months, 100, 0.0, 1e9).is_empty());
    }

    #[test]
    fn oldest_tick_sits_at_the_endpoint_when_its_row_cannot_reach_the_top() {
        // Like upstream clamping at the maximum: the last reachable top row is 80.
        // A marker at row 90 seeks the end, so it shares the thumb's endpoint.
        let mut old = row_mark(90, 2025, true);
        old.offset = 950.0;
        let months = vec![row_mark(0, 2026, true), old];
        let markers = timeline_markers(&months, 80, 500.0, 900.0);
        assert_eq!(markers.len(), 2, "{markers:?}");
        assert_eq!(markers[0].frac, 0.0);
        assert_eq!(markers[1].frac, 1.0, "clamped to the endpoint: {markers:?}");
        assert_eq!(markers[1].row, 90);
    }

    #[test]
    fn month_for_row_holds_tile_rows_in_their_date_month() {
        let months = vec![row_mark(1, 2026, true), row_mark(5, 2025, true)];
        assert_eq!(month_for_row(&months, 0).unwrap().year, 2026);
        assert_eq!(month_for_row(&months, 1).unwrap().year, 2026);
        assert_eq!(month_for_row(&months, 4).unwrap().year, 2026);
        assert_eq!(month_for_row(&months, 5).unwrap().year, 2025);
        assert_eq!(month_for_row(&months, 99).unwrap().year, 2025);
        assert!(month_for_row(&[], 3).is_none());
    }

    #[test]
    fn month_for_row_keeps_the_first_month_when_a_packed_row_shares_years() {
        // One packed date row introduces January 2026 and December 2025 together (same
        // `row`, timeline.ts:22-31 shares the row's starting offset). `index_at_offset`
        // selects the first equal-position month, so the retained 2026 tick and the pill
        // agree on January, not December.
        let jan = MonthMark {
            offset: 100.0,
            row: 7,
            year: 2026,
            month: 1,
            label: month_label(2026, 1),
            year_start: true,
        };
        let dec = MonthMark {
            offset: 100.0,
            row: 7,
            year: 2025,
            month: 12,
            label: month_label(2025, 12),
            year_start: true,
        };
        let months = vec![jan, dec];
        assert_eq!(month_for_row(&months, 7).unwrap().label, "January 2026");
        // The tile row right after the packed date row still holds the group's first
        // month, like `index_at_offset` holding the first equal offset.
        assert_eq!(month_for_row(&months, 8).unwrap().label, "January 2026");
        let markers = timeline_markers(&months, 100, 500.0, 1e9);
        assert_eq!(
            markers.len(),
            1,
            "same-row year ticks collapse to the first: {markers:?}"
        );
        assert_eq!(markers[0].label, "January 2026");
    }

    #[test]
    fn build_months_groups_by_date_row_top() {
        use crate::layout::Grid;

        // Five photos on one day fill a 5-column row, so November lands in its own date
        // row below December: different offsets, newest first.
        let items = vec![
            Item {
                owner_id: 0,
                id: 6,
                creation_time: 6,
                day: date(2026, 12, 1),
                kind: crate::FileKind::Image,
            },
            Item {
                owner_id: 0,
                id: 5,
                creation_time: 5,
                day: date(2026, 12, 1),
                kind: crate::FileKind::Image,
            },
            Item {
                owner_id: 0,
                id: 4,
                creation_time: 4,
                day: date(2026, 12, 1),
                kind: crate::FileKind::Image,
            },
            Item {
                owner_id: 0,
                id: 3,
                creation_time: 3,
                day: date(2026, 12, 1),
                kind: crate::FileKind::Image,
            },
            Item {
                owner_id: 0,
                id: 2,
                creation_time: 2,
                day: date(2026, 12, 1),
                kind: crate::FileKind::Image,
            },
            Item {
                owner_id: 0,
                id: 1,
                creation_time: 1,
                day: date(2026, 11, 30),
                kind: crate::FileKind::Image,
            },
        ];
        let grid = Grid::for_width(1063.0);
        let days: Vec<jiff::civil::Date> = items.iter().map(|i| i.day).collect();
        let rows = crate::layout::rows(&days, &grid);
        let layout = Layout {
            width: 1063.0,
            scale: 1.0,
            grid,
            rows,
            version: 0,
            target_px: 200,
        };
        let (months, total) = build_months(&items, &layout);
        assert!(total > 0.0);
        assert_eq!(months.len(), 2, "{months:?}");
        assert_eq!(months[0].label, "December 2026");
        assert!(months[0].year_start);
        assert_eq!(months[1].label, "November 2026");
        assert!(!months[1].year_start, "same year as December");
        assert!(months[1].offset > months[0].offset);
        assert!(months[1].row > months[0].row, "rows ascend newest-first");
    }
}
