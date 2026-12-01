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
    /// The shell behind the rail, top bar and content card (PhotosNavigationShell.tsx: `#161616`
    /// dark, `#F4F4F4` light).
    pub shell: Color,
    /// The rounded content card the gallery sits on (measured `rgb(33,33,33)` dark, white light;
    /// docs/reference/web-ui README).
    pub card: Color,
    /// Resting fill of rail buttons (measured `rgb(43,43,43)` dark; `#FFFFFF` light, from the
    /// shell's `--mui-palette-secondary-main` override).
    pub rail_button: Color,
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
            shell: srgb(0x161616),
            card: srgb(0x212121),
            rail_button: srgb(0x2b2b2b),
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
            shell: srgb(0xf4f4f4),
            card: srgb(0xffffff),
            rail_button: srgb(0xffffff),
        }
    }

    pub fn for_dark(dark: bool) -> Palette {
        if dark { Palette::dark() } else { Palette::light() }
    }
}

/// Spacing and sizes in points.
pub mod space {
    /// Padding around page content (`thumbnailGridPadding`); the grid's own numbers live in
    /// `ente-feature-gallery`'s layout module.
    pub const GRID_PADDING: f32 = 24.0;
    /// Navigation rail at the web app's `sm`+ size (PhotosNavigationShell.tsx `width={{ xs: 56,
    /// sm: 72 }}`; the 1170 px desktop window is `sm`+), its buttons, their gap and top inset.
    pub const RAIL_WIDTH: f32 = 72.0;
    pub const RAIL_BUTTON: f32 = 38.0;
    pub const RAIL_GAP: f32 = 12.0;
    pub const RAIL_TOP: f32 = 4.0;
    /// Top bar at `sm`+ (`flexBasis: { xs: "60px", sm: "76px" }`) and its inline padding.
    pub const TOP_BAR: f32 = 76.0;
    pub const TOP_BAR_PADDING: f32 = 16.0;
    /// Gap between the content card and the window's right and bottom edges (`p: "0 11px 11px 0"`).
    pub const CARD_MARGIN: f32 = 11.0;
    /// Inset of the scrolling list inside the card from the `md` (900 pt) window width up;
    /// measured, docs/reference/web-ui README (list 1063 wide in a 1087 card at 1170×710).
    pub const CARD_INSET: f32 = 12.0;
    pub const CARD_INSET_MIN_WINDOW: f32 = 900.0;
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
    /// The content card (measured `border-radius: 20px`).
    pub const CARD: f32 = 20.0;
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
    /// Gallery title ("All"): the web app sets it in Outfit 24/32 600; Inter stands in until
    /// Outfit is bundled (docs/parity/ledger.md).
    pub const H3_GALLERY: TextStyle = inter(24.0, 600.0, 32.0);
    /// The memory count under the title: 14 px, 500, on a 20 px line.
    pub const SMALL_LINE: TextStyle = inter(14.0, 500.0, 20.0);
    /// Timeline date headers: Inter 16/24, 500 (measured).
    pub const DATE_HEADER: TextStyle = inter(16.0, 500.0, 24.0);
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
