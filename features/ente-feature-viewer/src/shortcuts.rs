//! The keyboard Shortcuts overlay: dialog rows, toolbar entry and dismissal wiring.
//!
//! Official contract: the `Shortcuts` dialog (`FileViewer.tsx:1956-1960,1968-2043`,
//! rev `82415ed`) with its title, close button and two-column rows, opened from the
//! (`photoswipe-core.ts:1774-1775`) and the `⋯` menu's Shortcuts entry
//! (`FileViewer.tsx:1920-1923`, `KeyboardIcon` + `t("shortcuts")`). This client has no
//! more-menu, so the toolbar carries a `?` entry point with the same label; the dialog
//! itself matches the official rows, order and backdrop (`blur(30px)` at
//! `FileViewer.tsx:1978`), restricted to the S4 photo-only key subset the machine maps.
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

/// The toolbar entry: the native stand-in for the official `⋯` menu row. The `?` face
/// matches the keyboard shortcut it documents; label and help carry the menu's words.
pub fn toolbar_button<S: 'static>(lens: Lens<S>, p: &Palette) -> El {
    button("viewer-shortcuts", "?", None, || ViewerEvent::OpenShortcuts, lens, p)
        .label("Shortcuts")
        .help("Show shortcuts")
}

/// The overlay itself: a dimmed, blurred full-window backdrop centring the dialog
/// panel. Dismissal (Esc, outside click) routes through the normal close event so
/// focus returns through the same commit path as the close button.
pub fn overlay<S: 'static>(lens: Lens<S>, w: f32, h: f32, p: &Palette) -> El {
    let dismiss = lens.clone();
    let mut rows = col().gap(14.0);
    for (action, keys) in ROWS {
        rows = rows.child(
            row()
                .gap(16.0)
                .child(text(*action).font(type_::SMALL_LINE).color(p.text_muted).w(ACTION_W))
                .child(text(*keys).font(type_::SMALL_LINE).color(p.text)),
        );
    }
    let title = row()
        .items_center()
        .child(text("Shortcuts").font(type_::H6).color(p.text))
        .child(el().grow(1.0))
        .child(button(
            "viewer-shortcuts-close",
            "Close",
            Some(&crate::view::CLOSE),
            || ViewerEvent::CloseShortcuts,
            lens,
            p,
        ));
    let panel = col()
        .key("viewer-shortcuts-dialog")
        .role("dialog")
        .label("Shortcuts")
        .modal_tx(true, move |s: &mut S, tx: &mut Tx| {
            dismiss(s).input(ViewerEvent::CloseShortcuts, tx);
        })
        .shrink()
        .w((460.0_f32).min((w - 48.0).max(0.0)))
        .radius(20.0)
        .fill(p.paper)
        .padding(20.0)
        .gap(16.0)
        .child(title)
        .child(rows);
    el().absolute(0.0, 0.0)
        .size(w, h)
        .fill(Color::BLACK.alpha(0.5))
        .backdrop_blur(30.0)
        .center()
        .child(panel)
}
