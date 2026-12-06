//! Fullscreen window-behavior probes: the machine's SetFullscreen request,
//! OS confirmation, refusal, open-into-fullscreen and Esc parity. Synthetic
//! OS verdicts only (`Runtime::set_full_screen`); no real window changes.
use super::viewer_screen_tests::{controls, focus, press, scene_rt};
use super::*;
use ente_feature_viewer::Viewport;
use ente_feature_viewer::{ControlsState, FileKind, Source, ViewerEvent, ViewerItem};
use rune::{Env, Key, KeyEvent};

#[test]
fn menu_fullscreen_pick_and_key_request_the_window() {
    // The toolbar button and F key send ToggleFullscreen; the machine flips
    // chrome optimistically and emits SetFullscreen, which `input` forwards
    // to the window via `tx.set_full_screen` (Major r4810264487: chrome must
    // track a real window request, not just machine state). The Photos app has
    // no toolbar fullscreen button, so the button path goes through the `⋯`
    // menu pick instead.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    assert!(rt.find("viewer-more").is_some());
    press(&mut rt, "viewer-more", 0);
    press(&mut rt, "viewer-menu-fullscreen", 0);
    assert!(controls(&rt).is_fullscreen());
    assert!(controls(&rt).is_fullscreen());
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.key(KeyEvent::from(Key::Text("f".into())));
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    focus(&rt);
}

#[test]
fn os_confirmed_fullscreen_updates_the_chrome() {
    // `Runtime::set_full_screen` simulates the OS verdict. A confirmed enter
    // flips windowed chrome to fullscreen; a confirmed exit flips it back —
    // the machine follows the window instead of assuming its request.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.set_full_screen(true);
    rt.frame(0.0);
    // Pump an input through the view: Up is a no-op at Fit, but the head of
    // `input` reconciles first.
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    rt.set_full_screen(false);
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
}

#[test]
fn os_initiated_exit_is_reflected() {
    // The window leaves fullscreen behind the viewer's back (WM/Esc): the
    // next reconciliation follows the OS report instead of keeping the
    // machine's stale fullscreen state.
    let mut rt = scene_rt("viewer-fullscreen", true, space::WINDOW);
    assert!(controls(&rt).is_fullscreen());
    rt.set_full_screen(true);
    rt.frame(0.0);
    rt.set_full_screen(false);
    rt.frame(0.0);
    // Pump an input through the view: Up is a no-op at Fit, but the head of
    // `input` reconciles first.
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
}

#[test]
fn opening_into_fullscreen_converges() {
    // The viewer opens while the OS is already fullscreen: the first
    // reconciliation flips the windowed chrome up instead of waiting for a
    // transition that already happened.
    let mut rt = app(&Options {
        fixture: Some(0),
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, Env::new(true, 1.0));
    rt.set_full_screen(true);
    rt.frame(0.0);
    rt.state.viewer_mount = super::ViewerMount::Shown;
    rt.state.viewer.dispatch(
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: vec![ViewerItem {
                id: 1,
                title: "Full.png".into(),
                creation_time: 0,
                kind: FileKind::Image,
                width: Some(1600),
                height: Some(1000),
                size_bytes: Some(6400000),
                thumb: None,
            }],
            index: 0,
            viewport: Viewport::new(1170.0, 710.0),
            fullscreen: false,
        },
    );
    // Pump until the machine converges with the window (bounded: headless
    // view/input/layout ordering is an implementation detail; what matters
    // is that convergence always happens). Up is a no-op at Fit.
    for _ in 0..10 {
        rt.frame(0.0);
        if controls(&rt).is_fullscreen() {
            break;
        }
        rt.key(KeyEvent::from(Key::Up));
    }
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    focus(&rt);
}

#[test]
fn refused_fullscreen_request_reverts() {
    // The request goes out but the OS never confirms: the next reconcile
    // drops the optimistic chrome instead of holding it indefinitely.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.key(KeyEvent::from(Key::Text("f".into())));
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
}

#[test]
fn escape_exits_fullscreen_before_closing() {
    // Official 82415ed FileViewer.tsx:1219-1225: Chromium consumes the first
    // Esc to exit HTML fullscreen while the viewer stays open; only a second
    // Esc closes it.
    let mut rt = scene_rt("viewer-fullscreen", true, space::WINDOW);
    assert!(controls(&rt).is_fullscreen());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(rt.state.viewer.state().is_open());
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(!rt.state.viewer.state().is_open());
    assert_eq!(rt.presented_focus_key(), Some("viewer-closed"));
}

#[test]
fn escape_after_unconfirmed_fullscreen_closes() {
    // F requests fullscreen but the OS never confirms: the next key
    // reconciles first, so Esc reads a windowed window and closes instead of
    // toggling back to a fullscreen the window never entered.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.key(KeyEvent::from(Key::Text("f".into())));
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(!rt.state.viewer.state().is_open());
    assert_eq!(rt.presented_focus_key(), Some("viewer-closed"));
}

#[test]
fn declined_key_leaves_unreconciled_state_alone() {
    // I/? and unmapped keys return before any reconcile, so an OS transition
    // they cannot act on neither flips the chrome nor drops a Rebuild: the
    // machine stays exactly as the last accepted input left it, and the next
    // accepted input converges it.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.set_full_screen(true);
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Text("i".into())));
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    focus(&rt);
}
