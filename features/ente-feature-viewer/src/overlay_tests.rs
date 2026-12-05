//! Shortcuts overlay probes (PR-3b): the `?` key path through the machine, the keys
//! the open overlay swallows, and — through a minimal headless host — the dialog
//! render, focus moves and pointer dismissal. The machine's overlay states predate
//! this PR; no state × event pair is new here, so the machine half pins the key
//! path (`KeyPressed(?)` → `OpenShortcuts`) while the runtime half pins the view
//! gate, render and focus the task adds.

use super::support::*;
use super::*;
use crate::OverlayState;
use crate::keymap::{KeyInput, Modifiers, ViewerKey};
use rune::{App, AppSpec, Cx, El, Env, Key, KeyEvent, Tx};

use crate::view::ViewerView;

#[test]
fn question_key_opens_the_shortcuts_overlay() {
    // The `?` key (plain, or Shift-held as a real keyboard sends it) steps the
    // machine into the Shortcuts overlay with a redraw. Removing the `?` arm
    // from the key gate leaves the overlay shut and this fails.
    let (mut state, _) = opened(3, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(plain(ViewerKey::Question)));
    assert!(matches!(open_state(&state).overlay, OverlayState::Shortcuts));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    let (mut state, _) = opened(3, 1);
    let shifted = KeyInput {
        key: ViewerKey::Question,
        mods: Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    };
    let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(shifted));
    assert!(matches!(open_state(&state).overlay, OverlayState::Shortcuts));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
}

#[test]
fn escape_key_closes_the_shortcuts_overlay() {
    let (mut state, _) = opened(3, 1);
    let _ = step(&mut state, 0.0, ViewerEvent::OpenShortcuts);
    let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(plain(ViewerKey::Escape)));
    assert!(matches!(open_state(&state).overlay, OverlayState::None));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
}

#[test]
fn viewer_keys_are_silent_while_the_overlay_is_open() {
    // Every navigation/zoom/controls key the machine would otherwise answer is
    // swallowed while Shortcuts is open: no effects, no state movement. Only
    // `?`'s own Esc answers.
    let (mut state, _) = opened(3, 1);
    let _ = step(&mut state, 0.0, ViewerEvent::OpenShortcuts);
    for key in [
        ViewerKey::ArrowLeft,
        ViewerKey::ArrowRight,
        ViewerKey::ArrowUp,
        ViewerKey::ArrowDown,
        ViewerKey::Question,
        ViewerKey::W,
        ViewerKey::A,
        ViewerKey::S,
        ViewerKey::D,
        ViewerKey::Z,
        ViewerKey::H,
        ViewerKey::I,
        ViewerKey::F,
    ] {
        let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(plain(key)));
        assert!(fx.is_empty(), "{key:?} answered while the overlay is open");
    }
    assert!(matches!(open_state(&state).overlay, OverlayState::Shortcuts));
    assert_eq!(open_state(&state).index, 1);
}

#[test]
fn overlay_open_and_close_are_idempotent() {
    // Opening twice, or closing from any other overlay state, is a silent no-op:
    // the machine never stacks overlays and never rebuilds for one.
    let (mut state, _) = opened(3, 1);
    let _ = step(&mut state, 0.0, ViewerEvent::OpenShortcuts);
    let fx = step(&mut state, 0.0, ViewerEvent::OpenShortcuts);
    assert!(fx.is_empty());
    let (mut state, _) = opened(3, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::CloseShortcuts);
    assert!(fx.is_empty());
    assert!(matches!(open_state(&state).overlay, OverlayState::None));
}

#[test]
fn info_key_still_maps_at_the_machine_level() {
    // `I` keeps its machine mapping (the Info slice renders it); the view holds
    // the key inactive, pinned by the runtime probe below.
    let (mut state, _) = opened(3, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(plain(ViewerKey::I)));
    assert!(matches!(open_state(&state).overlay, OverlayState::Info));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
}

#[test]
fn shortcut_rows_follow_the_official_dialog_in_order() {
    // The dialog keeps the official row order
    // (`FileViewer.tsx:1985-2043`); dropping or reordering a row fails this.
    let rows: Vec<(&str, &str)> = crate::shortcuts::ROWS.to_vec();
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[0], ("Close", "Esc"));
    assert_eq!(rows[1], ("Previous, Next", "←, → (Option/Alt)"));
    assert_eq!(rows[7], ("Show shortcuts", "?"));
    assert!(
        rows.iter().any(|(action, keys)| *action == "Pan" && keys.contains("↑")),
        "stills arrows pan: {rows:?}"
    );
}

// --- Headless runtime probes: render, focus and pointer dismissal. ---

#[derive(Default)]
struct Host {
    viewer: ViewerView,
}

fn host_view(s: &Host, cx: &mut Cx<Host>) -> El {
    crate::view::view(
        &s.viewer,
        |s: &mut Host| &mut s.viewer,
        cx.touch_controls(),
        cx.is_full_screen(),
    )
}

fn host_key(s: &mut Host, ev: &KeyEvent, tx: &mut Tx) -> bool {
    s.viewer.key(ev, tx)
}

fn host_rt(scene: &str) -> rune::Runtime<Host> {
    let spec = AppSpec {
        on_key: Some(host_key),
        ..AppSpec::new("viewer-overlay", (1170.0, 710.0), Host::default, host_view)
    };
    let mut rt = App::new(spec).headless_runtime((1170.0, 710.0), Env::new(true, 1.0));
    rt.state.viewer = crate::fixture::scene(scene);
    rt.frame(0.0);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    rt
}

fn overlay_open(rt: &rune::Runtime<Host>) {
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(matches!(open.overlay, OverlayState::Shortcuts));
}

fn overlay_closed(rt: &rune::Runtime<Host>) {
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(matches!(open.overlay, OverlayState::None));
}

fn texts(rt: &rune::Runtime<Host>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|e| e.text).collect()
}

fn press(rt: &mut rune::Runtime<Host>, key: &str) {
    let Some((x, y)) = rt.find(key) else {
        panic!("missing control {key}");
    };
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

#[test]
fn question_opens_the_dialog_and_moves_focus_to_its_close_button() {
    let mut rt = host_rt("viewer-ready-fit");
    rt.key(KeyEvent::from(Key::Text("?".into())));
    rt.frame(0.0);
    overlay_open(&rt);
    assert!(rt.find("viewer-shortcuts-dialog").is_some());
    assert!(rt.find("viewer-shortcuts-close").is_some());
    assert_eq!(rt.presented_focus_key(), Some("viewer-shortcuts-close"));
    // The official rows render inside the dialog.
    let rendered = texts(&rt);
    for row in [
        "Shortcuts",
        "Show shortcuts",
        "Mouse scroll, Pinch",
        "←, → (Option/Alt)",
    ] {
        assert!(rendered.iter().any(|s| s == row), "{row} missing from {rendered:?}");
    }
}

#[test]
fn toolbar_button_opens_the_dialog() {
    // The pointer/touch affordance for the official `⋯` menu entry: removing the
    // button (or its event) leaves no dialog and this fails.
    let mut rt = host_rt("viewer-ready-fit");
    assert!(rt.find("viewer-shortcuts-dialog").is_none());
    press(&mut rt, "viewer-shortcuts");
    overlay_open(&rt);
    assert_eq!(rt.presented_focus_key(), Some("viewer-shortcuts-close"));
}

#[test]
fn keys_do_not_reach_the_viewer_while_the_dialog_is_open() {
    let mut rt = host_rt("viewer-ready-fit");
    rt.key(KeyEvent::from(Key::Text("?".into())));
    rt.frame(0.0);
    overlay_open(&rt);
    // Navigation, pan, zoom and controls keys change nothing and keep focus in
    // the dialog. `?` itself cannot stack a second overlay.
    for key in [
        Key::Right,
        Key::Left,
        Key::Up,
        Key::Down,
        Key::Text("?".into()),
        Key::Text("z".into()),
        Key::Text("f".into()),
        Key::Text("h".into()),
    ] {
        rt.key(KeyEvent::from(key));
        rt.frame(0.0);
    }
    overlay_open(&rt);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert_eq!(open.index, 0);
    assert!(matches!(open.zoom, crate::ZoomState::Fit));
    assert_eq!(rt.presented_focus_key(), Some("viewer-shortcuts-close"));
}

#[test]
fn escape_closes_the_dialog_and_returns_focus_to_the_viewer() {
    let mut rt = host_rt("viewer-ready-fit");
    rt.key(KeyEvent::from(Key::Text("?".into())));
    rt.frame(0.0);
    overlay_open(&rt);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    overlay_closed(&rt);
    assert_eq!(rt.presented_focus_key(), Some("viewer"));
    assert!(rt.find("viewer-shortcuts-dialog").is_none());
    // The viewer answers keys again: arrows navigate, Esc closes.
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(0.0);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert_eq!(open.index, 1);
}

#[test]
fn close_button_closes_the_dialog_and_returns_focus() {
    // Removing the close button's event (or its focus return) fails this.
    let mut rt = host_rt("viewer-ready-fit");
    rt.key(KeyEvent::from(Key::Text("?".into())));
    rt.frame(0.0);
    overlay_open(&rt);
    press(&mut rt, "viewer-shortcuts-close");
    overlay_closed(&rt);
    assert_eq!(rt.presented_focus_key(), Some("viewer"));
}

#[test]
fn backdrop_click_closes_the_dialog_and_keeps_the_viewer_open() {
    // The official `Dialog onClose` fires on backdrop clicks
    // (`FileViewer.tsx:1956-1960`): a click outside the centred panel (picked
    // clear of the toolbar, image and rails) dismisses without closing the viewer.
    // Switching the modal to trap-only (no outside dismissal) fails this.
    let mut rt = host_rt("viewer-ready-fit");
    rt.key(KeyEvent::from(Key::Text("?".into())));
    rt.frame(0.0);
    overlay_open(&rt);
    rt.pointer_down(60.0, 650.0);
    rt.pointer_up(60.0, 650.0);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    overlay_closed(&rt);
    assert!(rt.state.viewer.state().is_open());
    assert_eq!(rt.presented_focus_key(), Some("viewer"));
}

#[test]
fn info_key_stays_inert_until_the_info_slice() {
    // `I` opens no overlay and swallows no keys: arrows still navigate and Esc
    // still closes the viewer. Rendering the Info panel (or wiring `I` through
    // the view gate) changes this behaviour and must update this test.
    let mut rt = host_rt("viewer-ready-fit");
    rt.key(KeyEvent::from(Key::Text("i".into())));
    rt.frame(0.0);
    overlay_closed(&rt);
    assert!(rt.find("viewer-shortcuts-dialog").is_none());
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(0.0);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert_eq!(open.index, 1);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(!rt.state.viewer.state().is_open());
}
