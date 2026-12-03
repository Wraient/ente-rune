//! The scrubber's months and tick markers, ported from the official date scrubber.
//!
//! Source: web/apps/photos/src/components/date-scrubber/timeline.ts at ente 82415ed
//! (`createTimeline`, `indexAtOffset`, `adjacentMonthOffset`, `timelineMarkers`) and
//! web/apps/photos/src/components/date-scrubber/DateScrubber.tsx (`monthAt`, `seek`).
//! Offsets are content points from the list's top; the strip maps them through the live
//! maximum and height exactly as `position()` (DateScrubber.tsx:39-41) does.

#![forbid(unsafe_code)]

use std::collections::HashSet;

use crate::Item;
use crate::layout::Row;
use crate::machine::Layout;

/// One month on the timeline, newest first: its content offset and labels. The offsets are
/// ascending, like `monthOffsets` (timeline.ts:43-46): the newest month sits nearest the top.
#[derive(Clone, Debug, PartialEq)]
pub struct MonthMark {
    /// Content offset of the row that introduces the month (`totalHeight` at that row,
    /// timeline.ts:22-31).
    pub offset: f32,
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
    /// `position / trackHeight`: the tick's place along the track, so a resize only
    /// re-multiplies instead of recomputing months.
    pub frac: f32,
    pub year: i32,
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
/// one row shares the row's starting offset.
pub fn build_months(items: &[Item], layout: &Layout) -> (Vec<MonthMark>, f32) {
    let mut months = Vec::new();
    let mut seen_months = HashSet::new();
    let mut seen_years = HashSet::new();
    let mut top = 0.0;
    for row in &layout.rows {
        if let Row::Dates(cells) = row {
            for cell in cells {
                if let Some(item) = items.get(cell.first) {
                    let year = item.day.year() as i32;
                    let month = item.day.month() as u8;
                    if seen_months.insert((year, month)) {
                        months.push(MonthMark {
                            offset: top,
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

/// The row holding `offset` (timeline.ts:65-69). Offsets ascend, newest first.
pub fn index_at_offset(offsets: &[f32], offset: f32) -> usize {
    let end = offsets.partition_point(|v| *v <= offset);
    if end == 0 {
        return 0;
    }
    let pivot = offsets[end - 1];
    offsets.partition_point(|v| *v < pivot)
}

/// The month to seek with the keyboard (timeline.ts:71-94): `older` is ArrowDown/Right,
/// `newer` ArrowUp/Left (DateScrubber.tsx:279-289). `bottom` is the floored maximum.
/// `None` means the key does nothing, as `seek(undefined)` returns early upstream.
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
/// is the oldest month.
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
pub fn timeline_markers(months: &[MonthMark], max_offset: f32, track: f32) -> Vec<Marker> {
    if max_offset <= 0.0 || track <= 0.0 {
        return Vec::new();
    }
    let mut placed: Vec<(f32, bool)> = Vec::new();
    let mut out = Vec::new();
    for mark in months
        .iter()
        .filter(|m| m.year_start)
        .chain(months.iter().filter(|m| !m.year_start))
    {
        let position = mark.offset.min(max_offset) / max_offset * track;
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
            .any(|(at, year_start)| (at - position).abs() < gap(*year_start))
        {
            continue;
        }
        placed.push((position, mark.year_start));
        out.push(Marker {
            frac: position / track,
            year: mark.year,
            year_start: mark.year_start,
            label: mark.label.clone(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn mark(offset: f32, year: i32, year_start: bool) -> MonthMark {
        MonthMark {
            offset,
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
        // (timeline.ts:103-106, :109-120).
        let months = vec![
            mark(0.0, 2026, true),
            mark(20.0, 2026, false),
            mark(40.0, 2026, false),
            mark(1000.0, 2025, true),
        ];
        let markers = timeline_markers(&months, 1000.0, 500.0);
        assert_eq!(markers.len(), 2);
        assert!(markers.iter().all(|m| m.year_start));
        assert_eq!((markers[0].frac, markers[1].frac), (0.0, 1.0));
    }

    #[test]
    fn markers_keep_spread_month_ticks() {
        let months = vec![
            mark(0.0, 2026, true),
            mark(300.0, 2026, false),
            mark(700.0, 2026, false),
            mark(1000.0, 2025, true),
        ];
        let markers = timeline_markers(&months, 1000.0, 1000.0);
        assert_eq!(markers.len(), 4, "{markers:?}");
    }

    #[test]
    fn markers_vanish_without_something_to_scroll() {
        let months = vec![mark(0.0, 2026, true)];
        assert!(timeline_markers(&months, 0.0, 500.0).is_empty());
        assert!(timeline_markers(&months, 1000.0, 0.0).is_empty());
    }

    #[test]
    fn build_months_groups_by_date_row_top() {
        use crate::layout::Grid;

        // Five photos on one day fill a 5-column row, so November lands in its own date
        // row below December: different offsets, newest first.
        let items = vec![
            Item {
                id: 6,
                day: date(2026, 12, 1),
            },
            Item {
                id: 5,
                day: date(2026, 12, 1),
            },
            Item {
                id: 4,
                day: date(2026, 12, 1),
            },
            Item {
                id: 3,
                day: date(2026, 12, 1),
            },
            Item {
                id: 2,
                day: date(2026, 12, 1),
            },
            Item {
                id: 1,
                day: date(2026, 11, 30),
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
    }
}
