//! The timeline grid as a pure function: container width → column count and tile size, and
//! date-sorted items → rows of date headers and tiles.
//!
//! Ported from web/packages/new/photos/components/utils/thumbnail-grid-layout.ts
//! (`computeThumbnailGridLayoutParams`) and web/apps/photos/src/components/FileList.tsx (the
//! `items` effect: `splitByDate`, multi-date row packing, `FileListRow`'s grid template).

use std::ops::Range;

/// `thumbnailGap`: between tiles, and below each tile row.
pub const GAP: f32 = 4.0;
/// `thumbnailGridPadding`: inline padding of every row.
pub const PADDING: f32 = 24.0;
/// `thumbnailMaxWidth` / `thumbnailMaxHeight`: the unshrunk tile edge.
pub const TILE_MAX: f32 = 180.0;
/// `thumbnailLayoutMinColumns`.
pub const MIN_COLUMNS: usize = 4;
/// `dateListItemHeight`.
pub const DATE_ROW: f32 = 48.0;
/// The "All / N memories" list header: the first date row starts 96 px under the card's inner
/// top at 1170×710 and 600×710 (docs/reference/web-ui README, 02 and 08), 72 of them this row
/// and 24 the list's own top inset inside the card (GallerySectionLayout.tsx `pt`, measured 36
/// from the card's edge at md+).
pub const TITLE_ROW: f32 = 72.0;
/// `FileListRow`'s `gridTemplateColumns` joins date groups with a 44 px column; with the 4 px
/// column gap either side, groups sit 52 px apart.
pub const GROUP_SPACER: f32 = 44.0;
/// `spaceBetweenDatesToImageContainerWidthRatio`: each extra group on a row costs this many
/// columns of room.
const GROUP_COST: f64 = 0.244;

/// Grid parameters for one container width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub columns: usize,
    /// Tile edge in points (tiles are square).
    pub tile: f32,
    pub padding: f32,
    /// Several dates may share a row (`!isSmallerLayout`, container wider than 720).
    pub packed: bool,
}

impl Grid {
    pub fn for_width(width: f32) -> Grid {
        let width = width.max(0.0);
        let packed = width > MIN_COLUMNS as f32 * TILE_MAX;
        let padding = PADDING;
        let fittable = (width - 2.0 * padding + GAP) / (TILE_MAX + GAP);
        let columns = (fittable.floor().max(0.0) as usize).max(MIN_COLUMNS);
        let shrink = (width - 2.0 * padding - (columns - 1) as f32 * GAP) / (columns as f32 * TILE_MAX);
        Grid {
            columns,
            tile: (TILE_MAX * shrink).max(1.0),
            padding,
            packed,
        }
    }

    /// Width of `span` tile columns including the gaps between them.
    pub fn span_width(&self, span: usize) -> f32 {
        span as f32 * self.tile + span.saturating_sub(1) as f32 * GAP
    }

    /// Height of a tile row: the tile plus the gap below it (`fileItemHeight`).
    pub fn tile_row(&self) -> f32 {
        self.tile + GAP
    }
}

/// A date group's header cell: the group's first item and how many columns it spans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateCell {
    pub first: usize,
    pub span: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// "All" and the memory count.
    Title,
    Dates(Vec<DateCell>),
    /// Item index ranges, one per date group, left to right.
    Tiles(Vec<Range<usize>>),
}

impl Row {
    pub fn height(&self, grid: &Grid) -> f32 {
        match self {
            Row::Title => TITLE_ROW,
            Row::Dates(_) => DATE_ROW,
            Row::Tiles(_) => grid.tile_row(),
        }
    }

    /// Items this row shows, left to right.
    pub fn items(&self) -> impl Iterator<Item = usize> + '_ {
        let groups: &[Range<usize>] = match self {
            Row::Tiles(groups) => groups,
            _ => &[],
        };
        groups.iter().flat_map(Clone::clone)
    }
}

/// Rows for `days` (one per item, newest first, equal days adjacent) on `grid`.
pub fn rows<D: PartialEq>(days: &[D], grid: &Grid) -> Vec<Row> {
    let mut rows = vec![Row::Title];
    let columns = grid.columns;
    let mut pending: Vec<Range<usize>> = Vec::new();
    for split in split_by_day(days) {
        let filled: usize = pending.iter().map(ExactSizeIterator::len).sum();
        let room = (pending.len() as f64 * GROUP_COST).ceil() as usize;
        if grid.packed && filled + split.len() + room <= columns {
            pending.push(split);
            continue;
        }
        flush(&mut rows, std::mem::take(&mut pending), columns);
        pending.push(split);
    }
    flush(&mut rows, pending, columns);
    rows
}

/// `pushItemsFromSplits`: several groups share one header row and one tile row; a lone group
/// gets a full-width header and as many tile rows as it needs.
fn flush(rows: &mut Vec<Row>, splits: Vec<Range<usize>>, columns: usize) {
    match splits.as_slice() {
        [] => {}
        [one] => {
            rows.push(Row::Dates(vec![DateCell {
                first: one.start,
                span: columns,
            }]));
            let mut start = one.start;
            while start < one.end {
                let end = (start + columns).min(one.end);
                rows.push(Row::Tiles(std::iter::once(start..end).collect()));
                start = end;
            }
        }
        many => {
            rows.push(Row::Dates(
                many.iter()
                    .map(|s| DateCell {
                        first: s.start,
                        span: s.len(),
                    })
                    .collect(),
            ));
            rows.push(Row::Tiles(splits));
        }
    }
}

fn split_by_day<D: PartialEq>(days: &[D]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (i, day) in days.iter().enumerate() {
        match out.last_mut() {
            Some(last) if days[last.start] == *day => last.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

/// Scroll direction: the ring fills rows on this side first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollDir {
    Down,
    Up,
}

/// Ordered `(visible, ring)` item id lists from layout rows: visible top-to-bottom, then
/// outside rows by row distance with `dir` first at each step, stopping once the active byte
/// and entry budgets for `target_px` are filled.
pub fn candidates(
    rows: &[Row],
    items: &[crate::Item],
    visible: &Range<usize>,
    dir: ScrollDir,
    target_px: u32,
) -> (Vec<i64>, Vec<i64>) {
    use crate::tiles::ENTRY_BUDGET;
    use ente_media::ACTIVE_BYTES;
    let vis = visible.start.min(rows.len())..visible.end.min(rows.len());
    let vis_ids: Vec<i64> = vis.clone().flat_map(|r| rows[r].items()).map(|i| items[i].id).collect();
    let cost = pixel_cost(target_px);
    let visible_count = vis_ids.len().min(ENTRY_BUDGET);
    let visible_bytes = visible_count.saturating_mul(cost);
    let ring_cap = (ACTIVE_BYTES.saturating_sub(visible_bytes) / cost).min(ENTRY_BUDGET.saturating_sub(visible_count));
    let mut ring = Vec::with_capacity(ring_cap);
    for d in 1..=rows.len() {
        if ring.len() >= ring_cap {
            break;
        }
        let above = vis.start.checked_sub(d);
        let below = vis.end.checked_add(d - 1).filter(|&r| r < rows.len());
        if above.is_none() && below.is_none() {
            break;
        }
        let pair = match dir {
            ScrollDir::Down => [below, above],
            ScrollDir::Up => [above, below],
        };
        for row in pair.into_iter().flatten() {
            ring.extend(rows[row].items().map(|i| items[i].id));
        }
    }
    (vis_ids, ring)
}

fn pixel_cost(target_px: u32) -> usize {
    let side = target_px.max(1) as usize;
    side.saturating_mul(side).saturating_mul(4).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn grid_matches_the_measured_web_app() {
        // List widths inside the content card (card width minus its 12 px inset at md+, or the
        // whole card below md), from docs/reference/web-ui README.
        let g = Grid::for_width(1063.0); // 1170×710 window
        assert_eq!(g.columns, 5);
        assert!(close(g.tile, 199.8), "{}", g.tile);
        assert!(g.packed);
        let g = Grid::for_width(1813.0); // 1920×1080
        assert_eq!(g.columns, 9);
        assert!(close(g.tile, 192.55), "{}", g.tile);
        let g = Grid::for_width(517.0); // 600×710: four columns minimum, no packing
        assert_eq!(g.columns, 4);
        assert!(close(g.tile, 114.25), "{}", g.tile);
        assert!(!g.packed);
    }

    #[test]
    fn tiny_widths_still_get_four_columns_and_positive_tiles() {
        let g = Grid::for_width(0.0);
        assert_eq!(g.columns, 4);
        assert!(g.tile >= 1.0);
    }

    fn shape(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::Title => "T".into(),
                Row::Dates(cells) => format!("D{:?}", cells.iter().map(|c| (c.first, c.span)).collect::<Vec<_>>()),
                Row::Tiles(groups) => format!("I{groups:?}"),
            })
            .collect()
    }

    #[test]
    fn small_dates_pack_onto_one_row_with_room_for_the_gaps() {
        // 5 columns: groups of 1,1,1 fit (3 + ceil(2*0.244)=1 → 4 ≤ 5) but a fourth single
        // needs 4 + ceil(3*0.244)=1 → 5 ≤ 5, so it fits too; a fifth would need 5+1 > 5.
        let days = [1, 2, 3, 4, 5];
        let rows = rows(&days, &Grid::for_width(1063.0));
        assert_eq!(
            shape(&rows),
            vec![
                "T",
                "D[(0, 1), (1, 1), (2, 1), (3, 1)]",
                "I[0..1, 1..2, 2..3, 3..4]",
                "D[(4, 5)]",
                "I[4..5]"
            ]
        );
    }

    #[test]
    fn matches_the_reference_screenshot_top_rows() {
        // 02-gallery-top: Nov 21, Nov 15, Oct 28, Oct 22 (one photo each) share a row; Oct 12
        // (12 photos) gets its own header and wraps over rows of five.
        let mut days = vec![21, 15, 28, 22];
        days.extend(std::iter::repeat_n(12, 12));
        let rows = rows(&days, &Grid::for_width(1063.0));
        assert_eq!(
            shape(&rows),
            vec![
                "T",
                "D[(0, 1), (1, 1), (2, 1), (3, 1)]",
                "I[0..1, 1..2, 2..3, 3..4]",
                "D[(4, 5)]",
                "I[4..9]",
                "I[9..14]",
                "I[14..16]",
            ]
        );
    }

    #[test]
    fn narrow_layouts_never_pack() {
        let rows = rows(&[1, 2], &Grid::for_width(517.0));
        assert_eq!(shape(&rows), vec!["T", "D[(0, 4)]", "I[0..1]", "D[(1, 4)]", "I[1..2]"]);
    }

    #[test]
    fn a_group_that_fills_a_row_is_not_packed_with_the_next() {
        let days = [1, 1, 1, 1, 1, 2];
        let rows = rows(&days, &Grid::for_width(1063.0));
        assert_eq!(shape(&rows), vec!["T", "D[(0, 5)]", "I[0..5]", "D[(5, 5)]", "I[5..6]"]);
    }

    #[test]
    fn every_item_appears_exactly_once_in_order() {
        let days: Vec<u32> = (0..500u32).map(|i| (i * 7919 % 13) / 3 + i / 9).collect();
        let mut sorted = days.clone();
        sorted.sort_unstable();
        for width in [400.0, 517.0, 1063.0, 1813.0] {
            let grid = Grid::for_width(width);
            let rows = rows(&sorted, &grid);
            let shown: Vec<usize> = rows.iter().flat_map(Row::items).collect();
            assert_eq!(shown, (0..sorted.len()).collect::<Vec<_>>(), "width {width}");
            for row in &rows {
                if let Row::Tiles(groups) = row {
                    let cols: usize = groups.iter().map(ExactSizeIterator::len).sum();
                    assert!(cols <= grid.columns, "row overflows at width {width}: {row:?}");
                }
            }
        }
    }

    #[test]
    fn empty_library_has_only_the_title() {
        assert_eq!(rows::<u8>(&[], &Grid::for_width(1063.0)), vec![Row::Title]);
    }

    #[test]
    fn row_heights() {
        let g = Grid::for_width(1063.0);
        assert_eq!(Row::Title.height(&g), 72.0);
        assert_eq!(Row::Dates(vec![]).height(&g), 48.0);
        assert!(close(Row::Tiles(vec![]).height(&g), 203.8));
        assert!(close(g.span_width(2), 403.6));
    }
}
