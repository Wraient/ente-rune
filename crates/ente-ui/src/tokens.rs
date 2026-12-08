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

/// Viewer islands keep the dark colour scheme in either appearance (official rev
/// 82415ed, web/packages/gallery/styles/photoswipe.css:803-828).
pub fn viewer_palette() -> Palette {
    Palette {
        bg: srgb(0x000000),
        text_muted: srgb(0xb8b8b8),
        accent: srgb(0x08c225),
        divider: srgb(0x3e3e3e),
        ..Palette::dark()
    }
}

/// The window widths the shell changes at: MUI `sm` (600) and `md` (900).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    /// Under 600: Upload folds to an icon button.
    Narrow,
    /// 600 to 900: no list inset inside the card.
    Medium,
    /// 900 and up: the list sits 12 pt inside the card.
    Wide,
}

impl Width {
    pub fn of(width: f32) -> Width {
        if width >= space::CARD_INSET_MIN_WINDOW {
            Width::Wide
        } else if width >= 600.0 {
            Width::Medium
        } else {
            Width::Narrow
        }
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
    /// `background.elevatedPaper`: floating surfaces (the scrubber's month/year pills).
    /// Dark it is `background.paper`, light `background.paper2` (theme.ts).
    pub elevated: Color,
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
    /// Secondary buttons under the pointer (theme.ts `secondary.hover`: `#373737` dark,
    /// `#e9e9e9` light).
    pub rail_button_hover: Color,
    /// The rule between the rail's Search and Albums buttons: `#3E3E3E` dark, `#E0E0E0` light,
    /// at `opacity: 0.5` (PhotosNavigationShell.tsx `NormalNavigationRail`).
    pub rail_divider: Color,
    /// MUI's tooltip surface, `alpha(grey[700], 0.92)` in both appearances (measured
    /// `rgba(97,97,97,0.92)`, docs/reference/web-ui README).
    pub tooltip: Color,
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
            // Photos dark `background.elevatedPaper` resolves to `colors.dark.background.paper`,
            // #1b1b1b (theme.ts:259,358). (#212121 at :151 is the darkShare palette.)
            // Used by the scrubber's month pill and year labels.
            elevated: srgb(0x1b1b1b),
            divider: white.alpha(0.16),
            accent: srgb(0x1db954),
            on_accent: white,
            danger: srgb(0xea3f3f),
            shell: srgb(0x161616),
            card: srgb(0x212121),
            rail_button: srgb(0x2b2b2b),
            rail_button_hover: srgb(0x373737),
            rail_divider: srgb(0x3e3e3e).alpha(0.5),
            tooltip: srgb(0x616161).alpha(0.92),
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
            elevated: srgb(0xfbfbfb),
            divider: black.alpha(0.12),
            accent: srgb(0x1db954),
            on_accent: srgb(0xffffff),
            danger: srgb(0xea3f3f),
            shell: srgb(0xf4f4f4),
            card: srgb(0xffffff),
            rail_button: srgb(0xffffff),
            rail_button_hover: srgb(0xe9e9e9),
            rail_divider: srgb(0xe0e0e0).alpha(0.5),
            tooltip: srgb(0x616161).alpha(0.92),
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
    /// Settings sits this far above the rail's bottom (`mb: "13px"`).
    pub const RAIL_BOTTOM: f32 = 13.0;
    /// The rule between Search and Albums: 38 × 2.
    pub const RAIL_DIVIDER: (f32, f32) = (38.0, 2.0);
    /// Rail glyphs (`HugeiconsIcon size={20}`) and header glyphs (`headerIconSize = 22`).
    pub const RAIL_ICON: f32 = 20.0;
    pub const HEADER_ICON: f32 = 22.0;
    /// The header's Upload pill from `sm` up: at least 140 wide, 52 tall, `padding: 18px 24px`,
    /// icon and label 8 apart (PhotosNavigationShell.tsx `UploadButton`).
    pub const UPLOAD_MIN_WIDTH: f32 = 140.0;
    pub const UPLOAD_HEIGHT: f32 = 52.0;
    pub const UPLOAD_PAD_X: f32 = 24.0;
    pub const UPLOAD_GAP: f32 = 8.0;
    /// MUI tooltip placed right of its anchor: 14 clear of it (`margin-left: 14px`), `4px 8px`
    /// padding.
    pub const TOOLTIP_GAP: f32 = 14.0;
    pub const TOOLTIP_PAD: (f32, f32) = (8.0, 4.0);
    /// Top bar at `sm`+ (`flexBasis: { xs: "60px", sm: "76px" }`) and its inline padding.
    pub const TOP_BAR: f32 = 76.0;
    pub const TOP_BAR_PADDING: f32 = 16.0;
    /// Gap between the content card and the window's right and bottom edges (`p: "0 11px 11px 0"`).
    pub const CARD_MARGIN: f32 = 11.0;
    /// The list's inset inside the card (GallerySectionLayout.tsx): from the `md` (900 pt)
    /// window width up `pt: 36px`, `px: 12px` (list 1063 wide in a 1087 card at 1170×710,
    /// docs/reference/web-ui README); below it `pt: 24px` (`thumbnailGridPadding`) and no side
    /// inset. Never a bottom inset: rows scroll flush to the card's bottom edge.
    pub const CARD_INSET: f32 = 12.0;
    pub const CARD_TOP: f32 = 36.0;
    pub const CARD_TOP_NARROW: f32 = 24.0;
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
    /// The header's Upload pill (`borderRadius: "20px"`).
    pub const PILL: f32 = 20.0;
    /// MUI tooltips (`border-radius: 4px` themed up to 8, measured).
    pub const TOOLTIP: f32 = 8.0;
}

/// Type scale: Inter, `letter-spacing: -0.011em`, Ente's regular weight is 500.
pub mod type_ {
    use super::TextStyle;
    use crate::fonts::OUTFIT;

    const fn inter(size: f32, weight: f32, line_height: f32) -> TextStyle {
        TextStyle::new(size, weight).lh(line_height).tracking(size * -0.011)
    }

    pub const H3: TextStyle = inter(24.0, 600.0, 29.0);
    pub const H5: TextStyle = inter(20.0, 600.0, 25.0);
    pub const H6: TextStyle = inter(18.0, 600.0, 22.0);
    pub const BODY: TextStyle = inter(16.0, 500.0, 20.0);
    pub const SMALL: TextStyle = inter(14.0, 500.0, 17.0);
    pub const MINI: TextStyle = inter(12.0, 500.0, 15.0);
    /// Gallery title ("All"): Outfit 24/32, 600 (ListHeader.tsx `GalleryItemsSummary`), with
    /// the body's tracking it inherits.
    pub const H3_GALLERY: TextStyle = inter(24.0, 600.0, 32.0).family(OUTFIT);
    /// Empty-state heading: Outfit 36.372, 600, line height 1.333 (AlbumEmptyState.tsx, `sm`+).
    pub const EMPTY_TITLE: TextStyle = inter(36.372, 600.0, 48.5).family(OUTFIT);
    /// Empty-library welcome title: Outfit 700, 36/28 from `sm` up and 28/22 below 600
    /// (ente 82415ed, web/apps/photos/src/components/gallery/sections/albums/
    /// GalleryEmptyState.tsx:94-114, with the wordmark logo inline).
    pub const WELCOME_TITLE: TextStyle = inter(36.0, 700.0, 28.0).family(OUTFIT);
    pub const WELCOME_TITLE_NARROW: TextStyle = inter(28.0, 700.0, 22.0).family(OUTFIT);
    /// Empty-library welcome subtitle: Inter 600, 20/20 from `sm` up and 16/18 below 600
    /// (GalleryEmptyState.tsx `gallery_empty_state_subtitle`).
    pub const WELCOME_SUBTITLE: TextStyle = inter(20.0, 600.0, 20.0);
    pub const WELCOME_SUBTITLE_NARROW: TextStyle = inter(16.0, 600.0, 18.0);
    /// Header Upload label: 14/20, 600.
    pub const BUTTON_SMALL: TextStyle = inter(14.0, 600.0, 20.0);
    /// Tooltips: 11 px, 500 (MUI `pxToRem(11)`, `fontWeightMedium`), on a 1.4 line.
    pub const TOOLTIP: TextStyle = inter(11.0, 500.0, 15.4);
    /// The memory count under the title: 14 px, 500, on a 20 px line.
    pub const SMALL_LINE: TextStyle = inter(14.0, 500.0, 20.0);
    /// Timeline date headers: Inter 16/24, 500 (measured).
    pub const DATE_HEADER: TextStyle = inter(16.0, 500.0, 24.0);
}

/// Login-screen tokens, transcribed from the official auth UI (`AuthPageShell.tsx`,
/// `PhotosAuthShell.tsx`, `web/packages/accounts/components/auth/styles.ts:26-81`).
pub mod auth {
    use rune::Color;

    use super::srgb;
    use crate::fonts::OUTFIT;

    /// Semantic colours for the auth card in one appearance (`styles.ts:26-81`,
    /// `PhotosAuthShell.tsx:13-26`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct AuthPalette {
        /// Page behind the card (`AuthPageShell.tsx:214-215`).
        pub root: Color,
        /// The card itself (`AuthPageShell.tsx:248-250`).
        pub card: Color,
        /// Form column background (`--auth-ui-content-background`).
        pub content: Color,
        /// Text field fill (`--auth-ui-field`).
        pub field: Color,
        /// Disabled field fill (`--auth-ui-fill-hover`, `TextField.tsx:215-217`).
        pub field_disabled: Color,
        /// Field stroke (`--auth-ui-stroke`).
        pub stroke: Color,
        pub text: Color,
        pub text_muted: Color,
        pub text_faint: Color,
        pub text_disabled: Color,
        /// Auth green and its hover/active ramps (`PhotosAuthShell.tsx:14-16`).
        pub primary: Color,
        pub primary_hover: Color,
        pub primary_active: Color,
        /// Secondary button fills (`Button.tsx:80-84 variant="secondary"`,
        /// `--auth-ui-button-secondary*` in `styles.ts:48-53,70-75`).
        pub secondary: Color,
        pub secondary_hover: Color,
        pub secondary_active: Color,
        /// Text links (`--auth-ui-link`).
        pub link: Color,
        /// Inline errors (`--auth-ui-warning`, `Message.tsx:91-92`).
        pub warning: Color,
        /// Caution cards (`--auth-ui-caution`).
        pub caution: Color,
    }

    impl AuthPalette {
        pub fn dark() -> AuthPalette {
            AuthPalette {
                root: srgb(0x0a0a0a),
                card: srgb(0x252525),
                content: srgb(0x252525),
                field: srgb(0x1a1a1a),
                field_disabled: srgb(0x1a1a1a),
                stroke: srgb(0x3e3e3e),
                text: srgb(0xffffff),
                text_muted: srgb(0x999999),
                // `--auth-ui-text-faint` is not overridden for dark (styles.ts:58-80).
                text_faint: srgb(0x969696),
                text_disabled: srgb(0x4d4d4d),
                primary: srgb(0x08c225),
                primary_hover: srgb(0x069d1e),
                primary_active: srgb(0x057c18),
                secondary: srgb(0x1e1e1e),
                secondary_hover: srgb(0x1a1a1a),
                secondary_active: srgb(0x161616),
                link: srgb(0x08c225),
                warning: srgb(0xf63a3a),
                caution: srgb(0xf08a1e),
            }
        }

        pub fn light() -> AuthPalette {
            AuthPalette {
                root: srgb(0xf4f4f4),
                card: srgb(0xffffff),
                content: srgb(0xffffff),
                field: srgb(0xffffff),
                field_disabled: srgb(0xdedede),
                stroke: srgb(0xe0e0e0),
                text: srgb(0x000000),
                text_muted: srgb(0x666666),
                text_faint: srgb(0x969696),
                text_disabled: srgb(0xd6d6d6),
                primary: srgb(0x08c225),
                primary_hover: srgb(0x069d1e),
                primary_active: srgb(0x057c18),
                secondary: srgb(0xeaeaea),
                secondary_hover: srgb(0xdedede),
                secondary_active: srgb(0xd2d2d2),
                link: srgb(0x08c225),
                warning: srgb(0xf63a3a),
                caution: srgb(0xf08a1e),
            }
        }

        pub fn for_dark(dark: bool) -> AuthPalette {
            if dark {
                AuthPalette::dark()
            } else {
                AuthPalette::light()
            }
        }
    }

    /// Auth layout numbers in points (`AuthPageShell.tsx`, `Form.tsx`, `TextField.tsx`).
    pub mod space {
        /// Page padding around the card below 1024 (`AuthPageShell.tsx:216`).
        pub const PAGE_PAD: f32 = 40.0;
        /// Card at 1024+ (`AuthPageShell.tsx:253-257`); height clamps to the window.
        pub const CARD_W: f32 = 1032.0;
        pub const CARD_H: f32 = 780.0;
        pub const CARD_RADIUS: f32 = 24.0;
        /// Brand panel (`AuthPageShell.tsx:268-271,365`).
        pub const BRAND_W: f32 = 440.0;
        pub const BRAND_PAD: f32 = 44.0;
        /// Form column (`AuthPageShell.tsx:316-318`) and its content (`:352`).
        pub const FORM_W: f32 = 592.0;
        pub const FORM_PAD_X: f32 = 96.0;
        pub const COLUMN_W: f32 = 400.0;
        /// Gaps: column, form, fields, footer (`AuthPageShell.tsx:344`, `Form.tsx:18`,
        /// `FormFields.tsx:15`, `FormFooter.tsx:15`).
        pub const COLUMN_GAP: f32 = 24.0;
        pub const FORM_GAP: f32 = 24.0;
        pub const FIELDS_GAP: f32 = 16.0;
        pub const FOOTER_GAP: f32 = 16.0;
        /// Field and button boxes (`TextField.tsx:207-209`, `Button.tsx:69-70`).
        pub const FIELD_H: f32 = 52.0;
        pub const FIELD_RADIUS: f32 = 16.0;
        pub const FIELD_PAD_X: f32 = 16.0;
        pub const BUTTON_H: f32 = 52.0;
        pub const BUTTON_RADIUS: f32 = 20.0;
        /// OTP boxes (`OTPField.tsx:228-244`).
        pub const OTP_GAP: f32 = 8.0;
        pub const OTP_RADIUS: f32 = 16.0;
        /// Below 1024 the brand panel hides and the column centres (S3 targets 1024+
        /// two-column first; `docs/design/auth.md` §1.1).
        pub const TWO_COLUMN_MIN: f32 = 1024.0;
    }

    /// Auth type (`ScreenHeader.tsx:28-48`, `styles.ts:98-108`, `OTPField.tsx:246-250`).
    pub mod type_ {
        use rune::TextStyle;

        use super::OUTFIT;
        use crate::tokens::type_ as base;

        /// Auth copy inherits the theme's `-0.011em` tracking; only the brand headline
        /// overrides it (`AuthPageShell.tsx:433`).
        const fn auth(size: f32, weight: f32, line_height: f32) -> TextStyle {
            TextStyle::new(size, weight).lh(line_height).tracking(size * -0.011)
        }

        /// Screen title: Outfit 30/38, 600 (`ScreenHeader.tsx:31-34`).
        pub const TITLE: TextStyle = auth(30.0, 600.0, 38.0).family(OUTFIT);
        /// Screen subtitle: 16/24, 500 (`ScreenHeader.tsx:42-44`).
        pub const SUBTITLE: TextStyle = auth(16.0, 500.0, 24.0);
        /// Field labels and helper text: 12/16, 500 (`styles.ts:104-108`).
        pub const MINI: TextStyle = auth(12.0, 500.0, 16.0);
        /// OTP digits: Outfit 600, 30 px at desktop widths (`OTPField.tsx:246-250`).
        pub const OTP_DIGIT: TextStyle = auth(30.0, 600.0, 30.0).family(OUTFIT);
        /// Brand headline: Outfit 42/50, 600, `-0.02em` (`AuthPageShell.tsx:424-437`).
        pub const BRAND_HEADLINE: TextStyle = TextStyle::new(42.0, 600.0)
            .lh(50.0)
            .tracking(42.0 * -0.02)
            .family(OUTFIT);
        /// Brand subtitle: 20/28, 500 (`AuthPageShell.tsx:444-446`).
        pub const BRAND_SUBTITLE: TextStyle = auth(20.0, 500.0, 28.0);
        /// Brand bullets: 17/24, 500 (`AuthPageShell.tsx:465-466`).
        pub const BRAND_BULLET: TextStyle = auth(17.0, 500.0, 24.0);
        /// Buttons, links and body copy: 14/20, 500 (`styles.ts:98-102`).
        pub const BODY: TextStyle = base::SMALL_LINE;
        /// Text links: 14/20, 600 (`TextLink.tsx:34,42` `regular ? 500 : 600`).
        /// Signup/Login links pass `regular` for the 500-weight `BODY` instead.
        pub const LINK: TextStyle = auth(14.0, 600.0, 20.0);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn auth_colours_match_the_web_theme() {
            assert_eq!(AuthPalette::dark().primary.hex(), "#08c225ff");
            assert_eq!(AuthPalette::dark().field.hex(), "#1a1a1aff");
            assert_eq!(AuthPalette::light().field.hex(), "#ffffffff");
            assert_eq!(AuthPalette::light().warning.hex(), "#f63a3aff");
            assert_eq!(AuthPalette::dark().secondary.hex(), "#1e1e1eff");
            assert_eq!(AuthPalette::light().secondary.hex(), "#eaeaeaff");
        }
    }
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
