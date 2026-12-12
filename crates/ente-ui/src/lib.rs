//! Ente's UI foundation for Rune: design tokens, bundled fonts and vector icons.

#![forbid(unsafe_code)]

pub mod fonts;
pub mod icons;
pub mod tokens;

/// A virtual photo grid borrows its host's live pixel handles. Only Rune's visible
/// rows request work, never the whole loaded page or the overscan rows.
pub trait GridThumbnails: 'static {
    fn show_tiles(&mut self, ids: Vec<i64>, tile: f32, scale: f32) -> bool;
    fn tile_pixels(&self, id: i64) -> Option<&rune::Pixels>;
}
