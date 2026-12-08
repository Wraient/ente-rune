//! The keyboard Shortcuts overlay: dialog rows and dismissal wiring.
//!
//! Official contract: the `Shortcuts` dialog (`FileViewer.tsx:1956-1960,1968-2043`,
//! rev `82415ed`) with its title, close button and two-column rows, opened from the
//! `?` key (`photoswipe-core.ts:1774-1775`) and the `⋯` menu's Shortcuts entry
//! (`FileViewer.tsx:1920-1923`, `KeyboardIcon` + `t("shortcuts")`). The dialog is
//! an MUI `Dialog` rendered in a portal, so it takes the app theme, not the
//! island's dark-only scheme (`colorSchemeSelector: "class"`, `theme.ts:12`).
//! Backdrop: theme `backdrop.muted` (`rgba(0,0,0,0.65)` dark,
//! `rgba(255,255,255,0.75)` light, `theme.ts` `dark.backdrop`/`light.backdrop`)
//! with `backdropFilter: blur(30px)` at `FileViewer.tsx:1978` (`MuiDialog`
//! backdrop override at `theme.ts:511-513`). Width: MUI `fullWidth` `sm` (600,
//! 32 margins each side), `fullScreen` below the `sm` breakpoint (600,
//! `useIsSmallWidth`). Title block `pt: 2, px: 2.5` (16 top, 20 sides) and
//! content `pt: 1, pb: 5, px: 5` (8 top, 40 bottom, 40 sides) from the
//! `SpacedRow`/`ShortcutsContent` slot props. Restricted to the S4 photo-only
//! key subset the machine maps.
//!
//! Focus is Rune's modal machine, not a second state here: the panel mounts with
//! `.modal_tx` (background inert, Esc/outside-click dismissal), whose `FocusInitial`
//! parks keyboard focus on the close button (with the focus-visible ring only when
//! the keyboard opened it) and whose `Return` hands focus back where it was on close
//! (`crates/rune/src/runtime/input/modal_focus.rs:1-33,110,221-233` at rev `45e2375`).
//! Overlay open/closed stays in the machine's [`OverlayState`]; this module only renders
//! it and routes dismissal through the normal close event.

use ente_ui::tokens::{Palette, type_};
use rune::{Color, El, Tx, col, el, row, text};

use crate::ViewerEvent;
use crate::view::{Lens, button};

/// The dialog rows: `(action, shortcut)` in the official order
/// (`FileViewer.tsx:1985-2043`). Strings are the official `en-US` labels:
/// `t("close")`/`ut("Esc")`, the previous/next arrows with `(Option/Alt)`, `t("zoom")`
/// with `mouse_scroll`/`pinch`, `zoom_preset`, `toggle_controls`, `pan`,
/// `toggle_fullscreen` and `show_shortcuts` (`web/packages/base/locales/en-US/translation.json`).
///
/// Dropped official rows need keys S4 never maps: video seek/play (`←`/`→` seek,
/// `Space`), audio (`↑`/`↓`, `M`), `toggle_live`, favourite/download/delete/archive/
/// copy (`L`, `K`, `Delete`, `X`, `^C`/`⌘C`). `View info` (`I`) waits for the Info
/// panel slice: listing it while `I` is inert would promise a dead shortcut.
pub const ROWS: &[(&str, &str)] = &[
    ("Close", "Esc"),
    ("Previous, Next", "←, → (Option/Alt)"),
    ("Zoom", "Mouse scroll, Pinch"),
    ("Zoom preset", "Z, Tap inside image"),
    ("Toggle controls", "H, Tap outside image"),
    // Stills `↑`/`↓` pan (upstream PhotoSwipe's own `keyboard.js` handler; the official
    // `Audio` row owns them for video volume, which S4 has no player for).
    ("Pan", "W A S D, ↑, ↓, Drag"),
    ("Toggle fullscreen", "F"),
    ("Show shortcuts", "?"),
];

/// Width of the action column, in points: the longest action (`Toggle fullscreen`)
/// fits at `SMALL_LINE` with room left for the shortcut column at narrow widths.
const ACTION_W: f32 = 160.0;

/// The overlay itself: a dimmed, blurred full-window backdrop centring the dialog
/// panel. Dismissal (Esc, outside click) routes through the normal close event so
/// focus returns through the same commit path as the close button.
///
/// `dark` picks the backdrop: theme `backdrop.muted`, black 0.65 dark and white
/// 0.75 light. `pa` is the app palette for the panel and rows.
pub fn overlay<S: 'static>(lens: Lens<S>, w: f32, h: f32, dark: bool, pa: &Palette) -> El {
    let dismiss = lens.clone();
    let mut rows = col().gap(14.0);
    for (action, keys) in ROWS {
        rows = rows.child(
            row()
                .gap(16.0)
                .child(text(*action).font(type_::SMALL_LINE).color(pa.text_muted).w(ACTION_W))
                .child(text(*keys).font(type_::SMALL_LINE).color(pa.text)),
        );
    }
    let title = row()
        .items_center()
        .child(text("Shortcuts").font(type_::H6).color(pa.text))
        .child(el().grow(1.0))
        .child(button(
            "viewer-shortcuts-close",
            "Close",
            Some(&crate::icons::CLOSE),
            || ViewerEvent::CloseShortcuts,
            lens,
            pa,
        ));
    // MUI `fullWidth` `sm`: 600 wide with 32 margins; `fullScreen` below the
    // `sm` breakpoint, where the paper fills the window squarely.
    let full_bleed = w < 600.0;
    let panel_w = if full_bleed {
        w
    } else {
        600.0_f32.min((w - 64.0).max(0.0))
    };
    let mut panel = col()
        .key("viewer-shortcuts-dialog")
        .role("dialog")
        .label("Shortcuts")
        .modal_tx(true, move |s: &mut S, tx: &mut Tx| {
            dismiss(s).input(ViewerEvent::CloseShortcuts, tx);
        })
        .radius(if full_bleed { 0.0 } else { 20.0 })
        .fill(pa.paper);
    if full_bleed {
        panel = panel.size(w, h);
    } else {
        panel = panel.shrink().w(panel_w);
    }
    // Title block `pt: 2, px: 2.5`; content `pt: 1, pb: 5, px: 5`.
    let inset = |child: El, side: f32| {
        row()
            .w_full()
            .child(el().w(side))
            .child(child.grow(1.0))
            .child(el().w(side))
    };
    panel = panel
        .child(el().h(16.0))
        .child(inset(title, 20.0))
        .child(el().h(8.0))
        .child(inset(rows, 40.0))
        .child(el().h(40.0));
    let dim = if dark {
        Color::BLACK.alpha(0.65)
    } else {
        Color {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.75,
        }
    };
    el().absolute(0.0, 0.0)
        .size(w, h)
        .fill(dim)
        .backdrop_blur(30.0)
        .center()
        .child(panel)
}
