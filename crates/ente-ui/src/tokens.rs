//! Ente Photos design tokens, transcribed from the Electron/web app (`docs/research/ux-inventory.md` §0).
//!
//! Colours: ente `web/packages/base/components/utils/theme.ts:63-411`. Layout numbers:
//! `web/apps/photos/src/components/gallery/navigation/PhotosNavigationShell.tsx` and
//! `web/packages/new/photos/components/utils/thumbnail-grid-layout.ts`.

use rune::Color;
use rune::TextStyle;
use rune::color::srgb_decode;

/// An opaque sRGB colour written `0xRRGGBB`, as the web theme writes it.
fn srgb(rgb: u32) -> Color {
    let channel = |shift: u32| srgb_decode(f32::from(((rgb >> shift) & 0xff) as u8) / 255.0);
    Color {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    }
}

/// Semantic colours for one appearance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// `background.default`: the window behind everything.
    pub bg: Color,
    /// `background.paper`: rails, bars, cards.
    pub paper: Color,
    /// `background.paper2`: surfaces raised over paper (menus, dialogs).
    pub paper2: Color,
    /// `text.base`, `text.muted`, `text.faint`.
    pub text: Color,
    pub text_muted: Color,
    pub text_faint: Color,
    /// `fill.faint`: resting fill of quiet controls; `fill.faint_hover` under the pointer.
    pub fill_faint: Color,
    pub fill_faint_hover: Color,
    /// `stroke.faint`: dividers.
    pub divider: Color,
    /// `accent.main` (Photos green) and the text drawn on it (`accent.contrastText`).
    pub accent: Color,
    pub on_accent: Color,
    /// `critical.main`: destructive actions and errors.
    pub danger: Color,
}

impl Palette {
    /// Dark appearance (`_colors.dark`).
    pub fn dark() -> Palette {
        let white = srgb(0xffffff);
        Palette {
            bg: srgb(0x000000),
            paper: srgb(0x1b1b1b),
            paper2: srgb(0x252525),
            text: white,
            text_muted: white.alpha(0.70),
            text_faint: white.alpha(0.50),
            fill_faint: white.alpha(0.12),
            fill_faint_hover: white.alpha(0.16),
            divider: white.alpha(0.16),
            accent: srgb(0x1db954),
            on_accent: white,
            danger: srgb(0xea3f3f),
        }
    }

    /// Light appearance (`_colors.light`).
    pub fn light() -> Palette {
        let black = srgb(0x000000);
        Palette {
            bg: srgb(0xffffff),
            paper: srgb(0xffffff),
            paper2: srgb(0xfbfbfb),
            text: black,
            text_muted: black.alpha(0.60),
            text_faint: black.alpha(0.50),
            fill_faint: black.alpha(0.04),
            fill_faint_hover: black.alpha(0.08),
            divider: black.alpha(0.12),
            accent: srgb(0x1db954),
            on_accent: srgb(0xffffff),
            danger: srgb(0xea3f3f),
        }
    }

    pub fn for_dark(dark: bool) -> Palette {
        if dark { Palette::dark() } else { Palette::light() }
    }
}

/// Spacing and sizes in points.
pub mod space {
    /// Gap between grid thumbnails (`thumbnailGap`).
    pub const GRID_GAP: f32 = 4.0;
    /// Padding around the thumbnail grid (`thumbnailGridPadding`).
    pub const GRID_PADDING: f32 = 24.0;
    /// Largest thumbnail tile edge (`thumbnailMaxWidth`/`Height`).
    pub const TILE_MAX: f32 = 180.0;
    /// Date header row height (`dateListItemHeight`).
    pub const DATE_HEADER: f32 = 48.0;
    /// Navigation rail at the web app's `xs` size (`sm`+ is 72pt; docs/parity/ledger.md) and its buttons.
    pub const RAIL_WIDTH: f32 = 56.0;
    pub const RAIL_BUTTON: f32 = 38.0;
    pub const RAIL_GAP: f32 = 12.0;
    /// Top bar at the web app's `xs` size (`sm`+ is 76pt; docs/parity/ledger.md), its buttons and icons.
    pub const TOP_BAR: f32 = 60.0;
    pub const ICON_BUTTON: f32 = 44.0;
    pub const ICON: f32 = 22.0;
    /// Desktop window on first launch (`desktop/src/main.ts`).
    pub const WINDOW: (f32, f32) = (1170.0, 710.0);
}

/// Corner radii in points.
pub mod radius {
    pub const TILE: f32 = 4.0;
    pub const THUMB: f32 = 6.0;
    pub const BUTTON: f32 = 12.0;
    pub const DIALOG: f32 = 20.0;
}

/// Type scale: Inter, `letter-spacing: -0.011em`, Ente's regular weight is 500.
pub mod type_ {
    use super::TextStyle;

    const fn inter(size: f32, weight: f32, line_height: f32) -> TextStyle {
        TextStyle::new(size, weight).lh(line_height).tracking(size * -0.011)
    }

    pub const H3: TextStyle = inter(24.0, 600.0, 29.0);
    pub const H5: TextStyle = inter(20.0, 600.0, 25.0);
    pub const H6: TextStyle = inter(18.0, 600.0, 22.0);
    pub const BODY: TextStyle = inter(16.0, 500.0, 20.0);
    pub const SMALL: TextStyle = inter(14.0, 500.0, 17.0);
    pub const MINI: TextStyle = inter(12.0, 500.0, 15.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colours_are_srgb_not_linear() {
        // A linear-vs-sRGB mix-up would shift every token; Rune stores linear and prints sRGB.
        assert_eq!(Palette::dark().accent.hex(), "#1db954ff");
        assert_eq!(Palette::dark().paper.hex(), "#1b1b1bff");
        assert_eq!(Palette::light().text_muted.hex(), "#00000099");
    }
}
