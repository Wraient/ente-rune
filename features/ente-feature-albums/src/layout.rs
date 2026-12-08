//! The measured overview grid: section rows over tile rows at the official card shape.
//!
//! Rows are built per section (`AlbumsOverview.tsx`, `AlbumTile.tsx` at ente rev `82415ed`):
//! a header row, then tile rows of `columns` albums, or one `no_results` status row when the
//! section is empty.

#![forbid(unsafe_code)]

use super::machine::{Section, SectionList};

/// Chromium's classic vertical scrollbar, which `AlbumsOverview.tsx:191-196` subtracts from
/// `AutoSizer`'s width (`offsetWidth - clientWidth`) before it divides columns. Rune's scroll
/// bar overlays the viewport, so the view subtracts this same official width to keep the
/// column breakpoints identical to Electron's (finding F8).
pub const SCROLLBAR_WIDTH: f32 = 15.0;

/// Grid rows. Section headers and empty-section statuses have their own rows because tiles
/// and headers differ in height; `virtual_rows` measures each row by key.
pub enum AlbumRow {
    SectionHeader(Section),
    TileRow(Vec<usize>),
    SectionEmpty(Section),
}

/// The measured grid: rows, column count and the tile edge both derive from one measure so
/// the view's tiles always match the layout's columns.
pub struct Layout {
    pub rows: Vec<AlbumRow>,
    pub columns: usize,
    /// Tile edge in points (140, or 104 compact).
    pub tile: f32,
}

/// Section header height in points, wide and compact (`docs/design/albums.md`: 48/44).
pub const HEADER_HEIGHT: (f32, f32) = (48.0, 44.0);
/// One empty section's `no_results` status row (`AlbumsOverview.tsx:169-175`).
pub const EMPTY_HEIGHT: (f32, f32) = (44.0, 40.0);
/// The cover's text block: 8 pt gap, 20 pt name line, 2 pt stack gap, 16 pt count line
/// (`AlbumTile.tsx:37,77-118`; `AlbumsOverview.tsx:86` cardHeight is `tileWidth + 8 + 20 +
/// 2 + 16`). The row adds the grid's row gap below it.
pub const CARD_TEXT_HEIGHT: f32 = 46.0;

impl AlbumRow {
    /// Measured height: headers and empty statuses have their own rows; tile rows carry the
    /// official card shape plus the grid's row gap.
    pub fn height(&self, tile: f32, row_gap: f32, narrow: bool) -> f32 {
        let pick = |(wide, compact): (f32, f32)| if narrow { compact } else { wide };
        match self {
            AlbumRow::SectionHeader(_) => pick(HEADER_HEIGHT),
            AlbumRow::SectionEmpty(_) => pick(EMPTY_HEIGHT),
            AlbumRow::TileRow(_) => tile + CARD_TEXT_HEIGHT + row_gap,
        }
    }
}

/// The viewport the list last reported; layout waits for it. `width` is the tiles' content
/// width: the scroll viewport minus the scrollbar (`AlbumsOverview.tsx:191-196`) and the
/// row's side padding, so columns divide what the tiles can actually use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub scale: f32,
    pub narrow: bool,
}

pub enum LayoutState {
    Unmeasured,
    Measured(Layout),
}

/// Points and gaps per width class (`AlbumsOverview.tsx:83-86`: 140/22/24, compact 104/12/16
/// below the `md` breakpoint).
pub fn tile_metrics(narrow: bool) -> (f32, f32, f32) {
    if narrow {
        (104.0, 12.0, 16.0)
    } else {
        (140.0, 22.0, 24.0)
    }
}

pub(crate) fn columns_for(content_width: f32, tile: f32, gap: f32) -> usize {
    // `content_width` is the net width after the scrollbar (`AlbumsOverview.tsx:191-196`):
    // callers subtract it before reporting `Resized`, never here.
    (1.0f32).max((content_width + gap) / (tile + gap)).floor() as usize
}

pub(crate) fn build_rows(sections: &[SectionList], columns: usize) -> Vec<AlbumRow> {
    let mut rows = Vec::new();
    for list in sections {
        rows.push(AlbumRow::SectionHeader(list.section));
        if list.indices.is_empty() {
            rows.push(AlbumRow::SectionEmpty(list.section));
        } else {
            rows.extend(
                list.indices
                    .chunks(columns)
                    .map(|chunk| AlbumRow::TileRow(chunk.to_vec())),
            );
        }
    }
    rows
}
