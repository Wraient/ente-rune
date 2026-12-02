//! Bundled faces. Inter is Rune's own sans (`embedded-fonts`); Outfit sets ente's display
//! headings ("All", album names, empty states), as `"Outfit Variable"` does on the web
//! (web/packages/new/photos/components/gallery/ListHeader.tsx).
//!
//! `fonts/Outfit-ente.ttf` is Outfit 1.100 (google/fonts `ofl/outfit/Outfit[wght].ttf`, SIL OFL
//! 1.1, `fonts/OFL.txt`) cut down to keep the binary small: its `wght` axis limited to 500–700
//! and its glyphs to Latin-1 and common punctuation, family renamed plain `Outfit`. Text outside
//! that set falls back to the sans slot glyph by glyph.

use rune::Family;

/// The family name [`register`] adds.
pub const OUTFIT: Family = Family::Named("Outfit");

static OUTFIT_TTF: &[u8] = include_bytes!("../fonts/Outfit-ente.ttf");

/// Adds the bundled faces to the process's font collection. Parsing is cheap (one 44 KiB face)
/// and repeated calls are free; call it before the first frame that sets Outfit text.
pub fn register() {
    let _ = rune::text::add_font(OUTFIT_TTF);
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_bundled_face_registers_under_the_name_the_tokens_use() {
        let families = rune::text::add_font(super::OUTFIT_TTF);
        assert_eq!(families, ["Outfit"]);
    }
}
