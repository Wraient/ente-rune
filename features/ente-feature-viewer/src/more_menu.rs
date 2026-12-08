//! The `⋯` more menu: Go fullscreen/Exit fullscreen, divider, Shortcuts.
//!
//! Official contract: the toolbar `more` button (`photoswipe-core.ts:1393-1411`,
//! order 16, title `t("more")`, `aria-haspopup`) and its ContextMenu
//! (`FileViewer.tsx:1854-1925`): the fullscreen toggle with its swapping
//! FullScreen/MinimizeScreen icons and `t("go_fullscreen")`/`t("exit_fullscreen")`,
//! a Divider, and the Shortcuts row with its KeyboardIcon. The Photos app never
//! shows the toolbar fullscreen button (`showFullscreenButton` is only set by the
//! embed and public-album apps, `photoswipe-core.ts:1414`), so this client has no
//! `viewer-fullscreen` toolbar button either — fullscreen lives here and on `F`.
//!
//! The listed file-action rows (Download, Send link, Delete, Archive, Add to
//! album, Copy as PNG, Edit image) need mutations/download the S4 stills scope
//! has no keys or effects for; they stay pending work, recorded in the ledger.
//! Styling follows the Photos island override (`FileViewer.tsx:2112-2125`):
//! 20 pt radius paper, 260 min width, 6 pt list padding, 44 pt rows at 14 pt
//! radius and 14/500 labels, icon 20 + gap 12, hover `fill.faintHover`.
//! Placement is the MUI Menu default the ContextMenu inherits: below the anchor
//! button, right-aligned, 4 pt below it.
//!
//! Focus is Rune's menu machine: the panel mounts with `role("menu")`,
//! `focus_group` and `.modal` (background inert, Esc/outside-click dismissal).
//! Initial focus lands on the first item (Rune's first-Tab-stop rule,
//! `modal_initial_focus` at `modal_focus.rs:239-252`) rather than the menu
//! itself — the WAI-ARIA menu-button pattern; the official menu instead sets
//! `disableAutoFocusItem`, recorded as an intentional difference in the ledger.
//! Arrows/Home/End/typeahead move between the `menuitem` rows natively from
//! there. Esc closes through `ViewerEvent::CloseMoreMenu` (the view returns
//! focus to the `⋯` button); picking Shortcuts replaces the menu with the
//! dialog, whose own modal then owns focus. Overlay open/closed stays in the
//! machine's [`OverlayState`]; this module only renders the menu.

use ente_ui::tokens::{Palette, type_};
use rune::{Color, El, HasPopup, Icon, Shadow, Tx, col, el, icon, row, text};

use crate::ViewerEvent;
use crate::view::{Lens, button};

/// `@mui/icons-material/MoreHoriz`: three dots, 24-unit fill. The PhotoSwipe
/// transcription (`icons.tsx`, `more`) adds a `translate(0, 4.5)` canvas
/// alignment that is not part of the MUI path, so it is not copied here.
pub(crate) static MORE: Icon = Icon {
    name: "viewer-more",
    view: 24.0,
    body: r#"<path d="M6 10c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2m12 0c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2m-6 0c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2" fill="currentColor"/>"#,
};

/// Hugeicons `KeyboardIcon` (`@hugeicons/core-free-icons` 4.4.0, MIT), drawn at
/// ente's `stroke-width 1.8` like the rail glyphs (`crates/ente-ui/src/icons.rs`).
/// Paths transcribed from the published package (key body, cable, two key rows
/// and the spacebar), 24-unit viewBox.
static KEYBOARD: Icon = Icon {
    name: "viewer-menu-keyboard",
    view: 24.0,
    body: r#"<path d="M14.5 7H9.5C6.21252 7 4.56878 7 3.46243 7.90796C3.25989 8.07418 3.07418 8.25989 2.90796 8.46243C2 9.56878 2 11.2125 2 14.5C2 17.7875 2 19.4312 2.90796 20.5376C3.07418 20.7401 3.25989 20.9258 3.46243 21.092C4.56878 22 6.21252 22 9.5 22H14.5C17.7875 22 19.4312 22 20.5376 21.092C20.7401 20.9258 20.9258 20.7401 21.092 20.5376C22 19.4312 22 17.7875 22 14.5C22 11.2125 22 9.56878 21.092 8.46243C20.9258 8.25989 20.7401 8.07418 20.5376 7.90796C19.4312 7 17.7875 7 14.5 7Z" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/><path d="M12 7V5C12 4.44772 12.4477 4 13 4C13.5523 4 14 3.55228 14 3V2" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/><path d="M7 12L8 12" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/><path d="M11.5 12L12.5 12" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/><path d="M16 12L17 12" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/><path d="M7 17L17 17" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/>"#,
};

/// Toolbar `⋯` button: `t("more")` with `aria-haspopup="menu"`, opening the menu
/// for its labelled button (`FileViewer.tsx:1854-1858`, `aria-labelledby`).
/// `expanded` mirrors the official `aria-expanded` on the trigger.
pub fn more_button<S: 'static>(lens: Lens<S>, expanded: bool, p: &Palette) -> El {
    button(
        "viewer-more",
        "More",
        Some(&MORE),
        || ViewerEvent::OpenMoreMenu,
        lens,
        p,
    )
    .has_popup(HasPopup::Menu)
    .controls("viewer-menu")
    .expanded(expanded)
}

/// Menu width: the official island `minWidth: 260` (`FileViewer.tsx:2115`).
const MENU_W: f32 = 260.0;
/// Row height: the official island `minHeight: 44` (`FileViewer.tsx:2121`).
const ITEM_H: f32 = 44.0;

/// The menu panel, anchored below the `⋯` button and right-aligned with it (the
/// MUI Menu default the ContextMenu keeps, `FileViewer.tsx:1854-1859`), 4 pt
/// below the button. Island styling for the Photos app (`FileViewer.tsx:2112-2125`,
/// over `ContextMenu.styles.ts`): `elevatedPaper` surface, 20 pt radius, 260 min
/// width, 6 pt list padding, 44 pt rows at 14 pt radius, the island
/// `0 24px 60px rgba(0, 0, 0, .25)` shadow. Rows have no gap (a MUI list has
/// none); the divider carries 8 pt margins (17 total).
pub fn menu<S: 'static>(lens: Lens<S>, w: f32, fullscreen: bool, pa: &Palette) -> El {
    let geo = crate::view::toolbar_geometry(w);
    // Toolbar flow: [... spacer, ⋯ (38), gap (8), close (38)] right-aligned, the
    // ⋯ button centred in the 44 pt row — the same 38/8 constants as `button()`.
    let more_right = geo.content_right - 38.0 - 8.0;
    let (menu_x, menu_y) = (more_right - MENU_W, geo.row_y + 3.0 + 38.0 + 4.0);
    let dismiss = lens.clone();
    let mut list = col()
        .key("viewer-menu")
        .role("menu")
        .labelled_by("viewer-more")
        .modal_tx(true, move |s: &mut S, tx: &mut Tx| {
            dismiss(s).input(ViewerEvent::CloseMoreMenu, tx);
        })
        .focus_group()
        .focusable(true)
        .tab_index(-1)
        .shrink()
        .w(MENU_W)
        .radius(20.0)
        .fill(pa.elevated)
        .box_shadow(Shadow {
            x: 0.0,
            y: 24.0,
            blur: 60.0,
            spread: 0.0,
            color: Color::BLACK.alpha(0.25),
            inset: false,
        })
        .padding(6.0);
    let (icon, label) = if fullscreen {
        (&crate::icons::FULLSCREEN_EXIT, "Exit fullscreen")
    } else {
        (&crate::icons::FULLSCREEN, "Go fullscreen")
    };
    list = list.child(menu_item(
        "viewer-menu-fullscreen",
        label,
        icon,
        || ViewerEvent::ToggleFullscreen,
        lens.clone(),
        pa,
    ));
    // The official `Divider` between the fullscreen toggle and Shortcuts
    // (`FileViewer.tsx:1919`), 8 pt margins around the 1 pt rule.
    list = list.child(el().h(17.0).center().child(el().h(1.0).w_full().fill(pa.divider)));
    list = list.child(menu_item(
        "viewer-menu-shortcuts",
        "Shortcuts",
        &KEYBOARD,
        || ViewerEvent::OpenShortcuts,
        lens,
        pa,
    ));
    list.absolute(menu_x, menu_y)
}

/// One menu row: 20 pt icon, 12 pt gap, 14/500 label
/// (`FileViewer.tsx:2120-2124`, `ContextMenuItem`: `size={20}`, `gap: 12`,
/// `fontSize: 14`), 44 pt tall at 14 pt radius, hover `fill.faintHover`.
fn menu_item<S: 'static>(
    key: &'static str,
    label: &str,
    glyph: &'static Icon,
    make: fn() -> ViewerEvent,
    lens: Lens<S>,
    p: &Palette,
) -> El {
    row()
        .key(key)
        .role("menuitem")
        .label(label)
        .help(label)
        .focusable(true)
        .press_on_return()
        .size(MENU_W - 12.0, ITEM_H)
        .radius(14.0)
        .hover_fill(p.fill_faint_hover)
        .focus_ring(1.0, 2.0, p.accent)
        .items_center()
        // Leading inset 16: the 4 pt spacer plus the 12 pt gap below, matching
        // the island's 16 pt horizontal item padding (`ContextMenuItem`
        // `padding: theme.spacing(1.5, 2)`).
        .child(el().w(4.0))
        .child(icon(glyph, 20.0).color(p.text))
        .gap(12.0)
        .child(text(label).font(type_::SMALL).color(p.text))
        .on_press_tx(move |s: &mut S, tx| lens(s).input(make(), tx))
}
