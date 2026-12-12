//! Row metadata for one bounded album window. Only the virtual renderer builds elements.
use crate::page::Tile;
use ente_sync::AlbumSort;
use ente_ui::tokens::space;
use std::ops::Range;

pub const GAP: f32 = 4.0;

#[derive(Clone, Copy)]
pub struct Grid {
    pub columns: usize,
    pub tile: f32,
    pack_dates: bool,
}

impl Grid {
    // 82415edd web/packages/new/photos/components/utils/thumbnail-grid-layout.ts:17-69
    pub fn new(width: f32) -> Self {
        let inner = width - 2.0 * space::GRID_PADDING + GAP;
        let columns = ((inner / (180.0 + GAP)) as usize).max(4);
        Self {
            columns,
            tile: (inner / columns as f32 - GAP).max(1.0),
            pack_dates: width > 720.0,
        }
    }

    pub fn span(self, n: usize) -> f32 {
        n as f32 * (self.tile + GAP) - GAP
    }
}

#[derive(Debug, PartialEq)]
pub enum Row {
    Dates(Vec<(String, usize)>),
    Photos(Vec<Range<usize>>),
}

impl Row {
    pub fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        let groups: &[_] = match self {
            Self::Dates(_) => &[],
            Self::Photos(groups) => groups,
        };
        groups.iter().flat_map(Clone::clone)
    }
}

// 82415edd web/apps/photos/src/components/gallery/sections/albums/AlbumsSection.tsx:395-397
// and web/apps/photos/src/components/FileList.tsx:284-370. Neither mode re-sorts the query.
pub fn rows(tiles: &[Tile], sort: AlbumSort, grid: Grid, day: impl Fn(i64) -> String) -> Vec<Row> {
    let mut result = vec![];
    if sort == AlbumSort::FileName {
        batches(&mut result, 0..tiles.len(), grid.columns);
        return result;
    }

    let mut groups: Vec<(String, Range<usize>)> = vec![];
    for (i, tile) in tiles.iter().enumerate() {
        let label = day(tile.creation_time);
        if let Some((last, range)) = groups.last_mut()
            && *last == label
        {
            range.end += 1;
        } else {
            groups.push((label, i..i + 1));
        }
    }
    let mut pending = vec![];
    let mut used = 0;
    for (label, range) in groups {
        let room = (pending.len() as f64 * 0.244).ceil() as usize;
        if !grid.pack_dates || used + range.len() + room > grid.columns {
            flush(&mut result, std::mem::take(&mut pending), grid.columns);
            used = 0;
        }
        used += range.len();
        pending.push((label, range));
    }
    flush(&mut result, pending, grid.columns);
    result
}

fn flush(rows: &mut Vec<Row>, mut groups: Vec<(String, Range<usize>)>, columns: usize) {
    if groups.len() == 1 {
        let (label, range) = groups.remove(0);
        rows.push(Row::Dates(vec![(label, columns)]));
        batches(rows, range, columns);
    } else if !groups.is_empty() {
        let (dates, photos) = groups
            .into_iter()
            .map(|(label, range)| ((label, range.len()), range))
            .unzip();
        rows.push(Row::Dates(dates));
        rows.push(Row::Photos(photos));
    }
}

fn batches(rows: &mut Vec<Row>, range: Range<usize>, columns: usize) {
    for start in (range.start..range.end).step_by(columns) {
        rows.push(Row::Photos(
            std::iter::once(start..(start + columns).min(range.end)).collect(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiles() -> Vec<Tile> {
        [8, 3, 11, 10, 2]
            .into_iter()
            .enumerate()
            .map(|(i, id)| Tile {
                id,
                creation_time: [7, 7, 5, 4, 4][i],
            })
            .collect()
    }

    #[test]
    fn filename_order_crosses_days_without_breaks() {
        let files = tiles();
        let rows = rows(&files, AlbumSort::FileName, Grid::new(600.0), |_| panic!("date lookup"));
        let ids = rows
            .iter()
            .map(|r| r.indices().map(|i| files[i].id).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        assert_eq!(ids, [vec![8, 3, 11, 10], vec![2]]);
    }

    #[test]
    fn wide_dates_share_a_lane_but_compact_dates_start_new_rows() {
        let files = tiles();
        let layout = |width| rows(&files, AlbumSort::Date, Grid::new(width), |t| t.to_string());
        let wide = layout(1000.0);
        assert_eq!(wide.len(), 4);
        assert_eq!(wide[0], Row::Dates(vec![("7".into(), 2), ("5".into(), 1)]));
        assert_eq!(wide[1], Row::Photos(vec![0..2, 2..3]));
        let compact = layout(600.0);
        assert_eq!(compact.len(), 6);
        assert_eq!(compact[4], Row::Dates(vec![("4".into(), 4)]));
        assert_eq!(
            compact.iter().flat_map(Row::indices).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );
    }
}
