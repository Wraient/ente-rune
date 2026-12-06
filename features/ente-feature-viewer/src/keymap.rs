//! Viewer keyboard map: the S4 photo-only subset of the official shortcuts.
//!
//! Official contract: the `Shortcuts` modal rows (`FileViewer.tsx:1968-2047`) and
//! ente's key dispatch (`photoswipe-core.ts:1688-1810`, `pswp.on("keydown", ...)`).
//! S4 implements navigation, zoom, pan, controls, info, fullscreen and help.
//! Stills Up/Down pan is upstream PhotoSwipe's own handler (5.4.4
//! `src/js/keyboard.js`: arrows pan ±80 when zoomed past fit); ente's handler
//! only consumes Up/Down for video volume (`photoswipe-core.ts:1735-1759`).
//! Video/audio keys (`Space`, `M`, Up/Down volume), favourite/download/delete/
//! archive/copy (`L`, `K`, `Delete`, `X`, `Ctrl/Cmd+C`) and the focus-visible blur
//! are P1/video and mutation scope: see `docs/design/viewer.md` for the list.

use crate::{OverlayState, PanDir};

/// Keys the viewer reacts to; every other key maps to [`ViewerKey::Other`] (ignored).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewerKey {
    Escape,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    Question,
    W,
    A,
    S,
    D,
    Z,
    H,
    I,
    F,
    Other,
}

/// Modifier state at the key press.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
}

/// One key press with its modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyInput {
    pub key: ViewerKey,
    pub mods: Modifiers,
}

/// Actions the overlay/focus gate lets through; the machine applies them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    CloseViewer,
    CloseInfo,
    CloseShortcuts,
    Prev,
    Next,
    ToggleZoom,
    ToggleControls,
    Pan(PanDir),
    OpenInfo,
    ToggleFullscreen,
    OpenShortcuts,
}

/// Keyboard map matched to the `Shortcuts` rows (`FileViewer.tsx:1968-2047`) and
/// ente's key dispatch (`photoswipe-core.ts:1688-1810`).
///
/// `Esc` closes the top overlay (shortcuts, then info, then the viewer).
/// `Alt`+arrows navigate even with Info open (`shouldIgnoreKeyboardEvent` lets exactly
/// that combination through); plain arrows navigate because S4 has no video to seek.
/// Text-input gating lives here in PR-3, when editable info fields land.
#[deny(clippy::wildcard_enum_match_arm)]
pub fn map_key(overlay: OverlayState, input: KeyInput) -> Option<KeyAction> {
    let m = input.mods;
    let plain = !m.shift && !m.alt && !m.ctrl && !m.meta;
    let alt_only = m.alt && !m.shift && !m.ctrl && !m.meta;
    match overlay {
        OverlayState::Shortcuts => match input.key {
            ViewerKey::Escape if plain => Some(KeyAction::CloseShortcuts),
            ViewerKey::Escape
            | ViewerKey::ArrowLeft
            | ViewerKey::ArrowRight
            | ViewerKey::ArrowUp
            | ViewerKey::ArrowDown
            | ViewerKey::Question
            | ViewerKey::W
            | ViewerKey::A
            | ViewerKey::S
            | ViewerKey::D
            | ViewerKey::Z
            | ViewerKey::H
            | ViewerKey::I
            | ViewerKey::F
            | ViewerKey::Other => None,
        },
        // The `⋯` menu moves focus between its items natively (Rune `menu`
        // role + `focus_group`): arrows, Return and typeahead never reach the
        // machine. `Esc` is swallowed here too: Rune's modal takes it first
        // and dismisses through `ViewerEvent::CloseMoreMenu`, so the keymap
        // never produces a close action of its own.
        OverlayState::MoreMenu => match input.key {
            ViewerKey::Escape
            | ViewerKey::ArrowLeft
            | ViewerKey::ArrowRight
            | ViewerKey::ArrowUp
            | ViewerKey::ArrowDown
            | ViewerKey::Question
            | ViewerKey::W
            | ViewerKey::A
            | ViewerKey::S
            | ViewerKey::D
            | ViewerKey::Z
            | ViewerKey::H
            | ViewerKey::I
            | ViewerKey::F
            | ViewerKey::Other => None,
        },
        OverlayState::Info => match input.key {
            ViewerKey::Escape if plain => Some(KeyAction::CloseInfo),
            ViewerKey::ArrowLeft if alt_only => Some(KeyAction::Prev),
            ViewerKey::ArrowRight if alt_only => Some(KeyAction::Next),
            ViewerKey::Escape
            | ViewerKey::ArrowLeft
            | ViewerKey::ArrowRight
            | ViewerKey::ArrowUp
            | ViewerKey::ArrowDown
            | ViewerKey::Question
            | ViewerKey::W
            | ViewerKey::A
            | ViewerKey::S
            | ViewerKey::D
            | ViewerKey::Z
            | ViewerKey::H
            | ViewerKey::I
            | ViewerKey::F
            | ViewerKey::Other => None,
        },
        OverlayState::None => match input.key {
            ViewerKey::Escape if plain => Some(KeyAction::CloseViewer),
            // `?` opens help with `Shift` held (any other modifiers: the shift
            // branch runs before the alt branch, `photoswipe-core.ts:1710-1711`,
            // so Shift+Alt+`?` still helps) or with no modifiers at all (`:1774-1775`).
            ViewerKey::Question if m.shift || plain => Some(KeyAction::OpenShortcuts),
            ViewerKey::ArrowLeft if plain || alt_only => Some(KeyAction::Prev),
            ViewerKey::ArrowRight if plain || alt_only => Some(KeyAction::Next),
            ViewerKey::ArrowUp if plain => Some(KeyAction::Pan(PanDir::Up)),
            ViewerKey::ArrowDown if plain => Some(KeyAction::Pan(PanDir::Down)),
            ViewerKey::W if plain => Some(KeyAction::Pan(PanDir::Up)),
            ViewerKey::A if plain => Some(KeyAction::Pan(PanDir::Left)),
            ViewerKey::S if plain => Some(KeyAction::Pan(PanDir::Down)),
            ViewerKey::D if plain => Some(KeyAction::Pan(PanDir::Right)),
            ViewerKey::Z if plain => Some(KeyAction::ToggleZoom),
            ViewerKey::H if plain => Some(KeyAction::ToggleControls),
            ViewerKey::I if plain => Some(KeyAction::OpenInfo),
            ViewerKey::F if plain => Some(KeyAction::ToggleFullscreen),
            ViewerKey::Escape
            | ViewerKey::Question
            | ViewerKey::ArrowLeft
            | ViewerKey::ArrowRight
            | ViewerKey::ArrowUp
            | ViewerKey::ArrowDown
            | ViewerKey::W
            | ViewerKey::A
            | ViewerKey::S
            | ViewerKey::D
            | ViewerKey::Z
            | ViewerKey::H
            | ViewerKey::I
            | ViewerKey::F
            | ViewerKey::Other => None,
        },
    }
}
