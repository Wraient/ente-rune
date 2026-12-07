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
fn more_menu_opens_and_closes() {
    // The `⋯` menu is an explicit overlay state with the same open/close shape
    // as the dialog: removing either arm breaks the menu open or its dismissal.
    let (mut state, _) = opened(3, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::OpenMoreMenu);
    assert!(matches!(open_state(&state).overlay, OverlayState::MoreMenu));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    // Opening twice is a silent no-op; the machine never stacks the menu.
    let fx = step(&mut state, 0.0, ViewerEvent::OpenMoreMenu);
    assert!(fx.is_empty());
    let fx = step(&mut state, 0.0, ViewerEvent::CloseMoreMenu);
    assert!(matches!(open_state(&state).overlay, OverlayState::None));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    // Closing from any other overlay state is silent.
    let (mut state, _) = opened(3, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::CloseMoreMenu);
    assert!(fx.is_empty());
    assert!(matches!(open_state(&state).overlay, OverlayState::None));
}

#[test]
fn viewer_keys_are_silent_while_the_menu_is_open() {
    // Navigation, zoom, pan, fullscreen and help keys are swallowed while the
    // menu is open: no effects, no state movement. Only Esc answers.
    let (mut state, _) = opened(3, 1);
    let _ = step(&mut state, 0.0, ViewerEvent::OpenMoreMenu);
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
        assert!(fx.is_empty(), "{key:?} answered while the menu is open");
    }
    assert!(matches!(open_state(&state).overlay, OverlayState::MoreMenu));
    assert_eq!(open_state(&state).index, 1);
    // `Esc` is swallowed at the keymap: Rune's modal takes it first and
    // dismisses through the `CloseMoreMenu` event (pinned by the runtime Esc
    // probes), so the key path itself must stay silent here.
    let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(plain(ViewerKey::Escape)));
    assert!(fx.is_empty(), "Esc answered while the menu is open");
    assert!(matches!(open_state(&state).overlay, OverlayState::MoreMenu));
}

#[test]
fn fullscreen_hide_waits_for_the_menu_to_close() {
    // The auto-hide deadline must not unmount the toolbar while the `⋯` menu
    // is open: the menu's anchor and its Esc focus return live in that
    // toolbar. Opening the menu drops the pending hide wait; firing its stale
    // wake stays silent; closing the menu re-arms the still-pending hide.
    let (mut state, _) = opened(3, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    assert!(open_state(&state).controls.is_fullscreen());
    let (_, timer) = wake_armed(&fx);
    let fx = step(&mut state, 1.0, ViewerEvent::OpenMoreMenu);
    assert!(
        fx.iter().any(|e| matches!(e, ViewerEffect::CancelWake { .. })),
        "opening the menu must drop the hide wait: {fx:?}"
    );
    let fx = step(&mut state, 3.5, ViewerEvent::Wake { timer });
    assert!(fx.is_empty(), "stale hide wake must stay silent: {fx:?}");
    assert!(open_state(&state).controls.is_fullscreen());
    assert!(matches!(open_state(&state).overlay, OverlayState::MoreMenu));
    let fx = step(&mut state, 3.5, ViewerEvent::CloseMoreMenu);
    assert!(matches!(open_state(&state).overlay, OverlayState::None));
    // Closing the menu restarts the hide from the close, so the toolbar the
    // focus just returned to stays up until the new deadline.
    let (deadline, timer) = wake_armed(&fx);
    assert!(
        (deadline - 6.5).abs() < 1e-9,
        "close restarts the hide from here: {deadline}"
    );
    let fx = step(&mut state, 6.0, ViewerEvent::Wake { timer });
    assert!(
        !fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)),
        "nothing hides before the new deadline: {fx:?}"
    );
    assert!(open_state(&state).controls.is_visible());
    let (_, timer) = wake_armed(&fx);
    let fx = step(&mut state, 6.6, ViewerEvent::Wake { timer });
    assert!(matches!(
        open_state(&state).controls,
        ControlsState::FullscreenAutoHidden
    ));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
}

#[test]
fn menu_open_drops_the_hide_wait_for_the_backoff_due() {
    // With a backoff due and a hide due both pending, opening the menu must
    // re-arm the backoff due — not keep the hide one. Without the `next_wake`
    // exclusion the earlier hide due stays armed instead.
    let (mut state, fx) = opened(3, 1);
    let attempt = fetch_attempt(&fx, 1);
    let _ = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    let _ = step(
        &mut state,
        2.96,
        ViewerEvent::FetchFailed {
            file_id: 1,
            attempt,
            failure: crate::FetchFailure::Transient("offline".into()),
        },
    );
    assert!(matches!(
        open_state(&state).controls,
        ControlsState::FullscreenVisible { .. }
    ));
    let fx = step(&mut state, 2.96, ViewerEvent::OpenMoreMenu);
    assert!(
        fx.iter().any(|e| matches!(
            e,
            ViewerEffect::WakeAt { deadline, .. } if (*deadline - 3.01).abs() < 1e-9
        )),
        "opening the menu must re-arm the backoff due, not keep the hide: {fx:?}"
    );
    let (deadline, _) = wake_armed(&fx);
    assert!(
        (deadline - 3.01).abs() < 1e-9,
        "re-armed for the backoff due, not the hide: {deadline}"
    );
}

#[test]
fn backoff_wake_past_the_hide_deadline_leaves_chrome_up_under_the_menu() {
    // A fresh backoff wake firing past the hide deadline with the menu open
    // must admit the retry without hiding: without the Wake-arm gate the chrome
    // flips to windowed and requests the window exit.
    let (mut state, fx) = opened(3, 1);
    let attempt = fetch_attempt(&fx, 1);
    let _ = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    let _ = step(
        &mut state,
        2.96,
        ViewerEvent::FetchFailed {
            file_id: 1,
            attempt,
            failure: crate::FetchFailure::Transient("offline".into()),
        },
    );
    let _ = step(&mut state, 2.96, ViewerEvent::OpenMoreMenu);
    let timer = armed_timer(&state);
    let fx = step(&mut state, 3.01, ViewerEvent::Wake { timer });
    assert!(
        open_state(&state).controls.is_visible(),
        "hide must wait for the menu: {fx:?}"
    );
    assert!(matches!(open_state(&state).overlay, OverlayState::MoreMenu));
}

#[test]
fn menu_picks_replace_the_menu() {
    // Picking Shortcuts swaps the menu for the dialog; picking fullscreen
    // toggles the chrome and closes the menu in the same transition.
    let (mut state, _) = opened(3, 1);
    let _ = step(&mut state, 0.0, ViewerEvent::OpenMoreMenu);
    let fx = step(&mut state, 0.0, ViewerEvent::OpenShortcuts);
    assert!(matches!(open_state(&state).overlay, OverlayState::Shortcuts));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    let (mut state, _) = opened(3, 1);
    let _ = step(&mut state, 0.0, ViewerEvent::OpenMoreMenu);
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    assert!(matches!(open_state(&state).overlay, OverlayState::None));
    assert!(open_state(&state).controls.is_fullscreen());
    assert!(
        fx.iter().any(|e| matches!(e, ViewerEffect::SetFullscreen(true))),
        "the menu pick must request the window: {fx:?}"
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    // The plain `?`/`F` keys keep working with no menu open: they reach the same
    // transitions without replacing anything.
    let (mut state, _) = opened(3, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(plain(ViewerKey::Question)));
    assert!(matches!(open_state(&state).overlay, OverlayState::Shortcuts));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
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
    fit_presented: bool,
}

fn host_view(s: &Host, cx: &mut Cx<Host>) -> El {
    crate::view::view(
        &s.viewer,
        |s: &mut Host| &mut s.viewer,
        cx.touch_controls(),
        cx.is_full_screen(),
        cx.system_dark(),
        if s.fit_presented {
            crate::fit::FitShow::Presented
        } else {
            crate::fit::FitShow::Off
        },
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

fn menu_open(rt: &rune::Runtime<Host>) {
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(matches!(open.overlay, OverlayState::MoreMenu));
}

fn menu_closed(rt: &rune::Runtime<Host>) {
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(matches!(open.overlay, OverlayState::None));
}

/// The currently armed timer id. Reads machine state directly (in-crate probe):
/// every wake under test is armed through `step`, never written by hand.
fn armed_timer(state: &ViewerState) -> u64 {
    match open_state(state).wake {
        WakeTracker::Armed { timer, .. } => timer,
        WakeTracker::Unarmed => panic!("no timer armed"),
    }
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
fn more_button_opens_the_menu_and_parks_focus_on_it() {
    // The pointer/touch affordance for the official toolbar `more` button
    // (`photoswipe-core.ts:1393-1411`, order 16): removing the button (or its
    // event) leaves no menu and this fails.
    let mut rt = host_rt("viewer-ready-fit");
    assert!(rt.find("viewer-menu").is_none());
    press(&mut rt, "viewer-more");
    menu_open(&rt);
    assert!(rt.find("viewer-menu").is_some());
    // Initial focus lands on the first item (Rune's first-Tab-stop rule).
    assert_eq!(rt.presented_focus_key(), Some("viewer-menu-fullscreen"));
    // The S4 rows render: fullscreen toggle, divider, Shortcuts. The official
    // file-action rows stay pending S4-external work (ledger).
    let rendered = texts(&rt);
    for row in ["Go fullscreen", "Shortcuts"] {
        assert!(rendered.iter().any(|s| s == row), "{row} missing from {rendered:?}");
    }
}

#[test]
fn escape_closes_the_menu_and_returns_focus_to_the_more_button() {
    // Removing the CloseMoreMenu focus return (or the keymap Esc arm) fails this.
    let mut rt = host_rt("viewer-ready-fit");
    press(&mut rt, "viewer-more");
    rt.frame(0.0);
    menu_open(&rt);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    menu_closed(&rt);
    assert!(rt.find("viewer-menu").is_none());
    assert_eq!(rt.presented_focus_key(), Some("viewer-more"));
    // The viewer answers keys again: arrows navigate, Esc closes.
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(0.0);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert_eq!(open.index, 1);
}

#[test]
fn outside_click_closes_the_menu_and_returns_focus() {
    // The official `Menu onClose` fires on outside clicks
    // (`FileViewer.tsx:1854-1859`): a click clear of the menu and the toolbar
    // dismisses without closing the viewer. Trap-only (no outside dismissal)
    // fails this.
    let mut rt = host_rt("viewer-ready-fit");
    press(&mut rt, "viewer-more");
    rt.frame(0.0);
    menu_open(&rt);
    rt.pointer_down(60.0, 650.0);
    rt.pointer_up(60.0, 650.0);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    menu_closed(&rt);
    assert!(rt.state.viewer.state().is_open());
    assert_eq!(rt.presented_focus_key(), Some("viewer-more"));
}

#[test]
fn menu_anchors_below_the_more_button_right_aligned() {
    // The MUI Menu default the ContextMenu inherits: below the anchor, its
    // right edge under the button's right edge, 4 pt below the button (the
    // island `marginTop`). If the toolbar constants change without the menu
    // anchor following, this fails.
    let mut rt = host_rt("viewer-ready-fit");
    press(&mut rt, "viewer-more");
    rt.frame(0.0);
    let Some(([bx, by, bw, bh], _)) = rt.presented("viewer-more") else {
        panic!("more button rect");
    };
    let Some(([mx, my, mw, _], _)) = rt.presented("viewer-menu") else {
        panic!("menu rect");
    };
    assert!((mx + mw - (bx + bw)).abs() < 0.5, "menu right must meet button right");
    assert!((my - (by + bh + 4.0)).abs() < 0.5, "menu sits 4 pt below the button");
    assert!((mw - 260.0).abs() < 0.5, "island minWidth 260");
}

#[test]
fn arrows_move_within_the_menu_and_never_reach_the_viewer() {
    // Rune's menu role moves focus between items natively; the machine must
    // swallow the same keys so the slide underneath never navigates or zooms.
    let mut rt = host_rt("viewer-ready-fit");
    press(&mut rt, "viewer-more");
    rt.frame(0.0);
    menu_open(&rt);
    assert_eq!(rt.presented_focus_key(), Some("viewer-menu-fullscreen"));
    rt.key(KeyEvent::from(Key::Down));
    rt.frame(0.0);
    assert_eq!(rt.presented_focus_key(), Some("viewer-menu-shortcuts"));
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert_eq!(rt.presented_focus_key(), Some("viewer-menu-fullscreen"));
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert_eq!(open.index, 0);
    assert!(matches!(open.zoom, crate::ZoomState::Fit));
    menu_open(&rt);
}

#[test]
fn menu_stays_anchored_past_the_hide_deadline() {
    // End to end for the auto-hide/anchor regression: request fullscreen, let
    // the OS confirm it (an unconfirmed request reconciles back to windowed on
    // the menu-open input, which would make this test vacuous), open the menu,
    // let the hide deadline pass, then Esc. The chrome must still be up (the
    // ⋯ button mounted) so focus returns to it. The toggle is dispatched at
    // machine-time 100 to keep the stale wait distinct; the exact restarted
    // deadline is pinned by the machine tests, which control `now` absolutely.
    let mut rt = host_rt("viewer-ready-fit");
    let fx = rt.state.viewer.dispatch(100.0, ViewerEvent::ToggleFullscreen);
    let (_, timer) = wake_armed(&fx);
    rt.set_full_screen(true);
    rt.frame(0.0);
    press(&mut rt, "viewer-more");
    rt.frame(0.0);
    menu_open(&rt);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(open.controls.is_fullscreen());
    rt.state.viewer.dispatch(103.5, ViewerEvent::Wake { timer });
    rt.invalidate();
    rt.frame(0.0);
    menu_open(&rt);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(open.controls.is_visible(), "hide must wait for the menu");
    assert!(rt.find("viewer-more").is_some(), "anchor must stay mounted");
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    menu_closed(&rt);
    assert_eq!(rt.presented_focus_key(), Some("viewer-more"));
    // Closing the menu restarted the hide from the close: firing the re-armed
    // wait keeps the toolbar up until its deadline, then auto-hides as usual.
    let (deadline, timer) = match &open_state(rt.state.viewer.state()).wake {
        WakeTracker::Armed { deadline, timer } => (*deadline, *timer),
        WakeTracker::Unarmed => panic!("close must re-arm the hide"),
    };
    rt.state.viewer.dispatch(deadline - 0.5, ViewerEvent::Wake { timer });
    rt.invalidate();
    rt.frame(0.0);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(open.controls.is_visible());
    assert!(rt.find("viewer-more").is_some());
    let timer = match &open_state(rt.state.viewer.state()).wake {
        WakeTracker::Armed { timer, .. } => *timer,
        WakeTracker::Unarmed => panic!("hide wait must re-arm after firing early"),
    };
    rt.state.viewer.dispatch(deadline + 0.1, ViewerEvent::Wake { timer });
    rt.invalidate();
    rt.frame(0.0);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(!open.controls.is_visible());
    assert!(rt.find("viewer-more").is_none());
}

#[test]
fn menu_shortcuts_pick_opens_the_dialog() {
    // Picking Shortcuts replaces the menu with the dialog; closing the dialog
    // returns focus to the viewer, not the menu. Removing the replacement
    // transition fails this.
    let mut rt = host_rt("viewer-ready-fit");
    press(&mut rt, "viewer-more");
    rt.frame(0.0);
    press(&mut rt, "viewer-menu-shortcuts");
    overlay_open(&rt);
    assert!(rt.find("viewer-menu").is_none());
    assert_eq!(rt.presented_focus_key(), Some("viewer-shortcuts-close"));
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    overlay_closed(&rt);
    assert_eq!(rt.presented_focus_key(), Some("viewer"));
}

#[test]
fn menu_fullscreen_pick_toggles_and_the_label_follows() {
    // The pick toggles the chrome and closes the menu; reopening shows the
    // flipped label, which tracks the real window state. Headless runs confirm
    // the window like the OS would: an unconfirmed request reverts on the next
    // reconcile (`refused_fullscreen_request_reverts`), so without the verdict
    // below the reopened menu would honestly read "Go fullscreen" again.
    // Focus returns to the `⋯` button (it stays mounted: windowed chrome
    // never auto-hides), not the viewer root.
    let mut rt = host_rt("viewer-ready-fit");
    press(&mut rt, "viewer-more");
    rt.frame(0.0);
    press(&mut rt, "viewer-menu-fullscreen");
    menu_closed(&rt);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(open.controls.is_fullscreen());
    assert_eq!(rt.presented_focus_key(), Some("viewer-more"));
    rt.set_full_screen(true);
    rt.frame(0.0);
    press(&mut rt, "viewer-more");
    rt.frame(0.0);
    assert!(texts(&rt).iter().any(|s| s == "Exit fullscreen"));
    press(&mut rt, "viewer-menu-fullscreen");
    menu_closed(&rt);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(!open.controls.is_fullscreen());
    rt.set_full_screen(false);
    rt.frame(0.0);
    press(&mut rt, "viewer-more");
    rt.frame(0.0);
    assert!(texts(&rt).iter().any(|s| s == "Go fullscreen"));
}

#[test]
fn auto_hide_moves_menu_button_focus_back_to_the_viewer() {
    // The fullscreen pick parks focus on the `⋯` button; when the hide
    // deadline unmounts the toolbar under it, Rune's focus rescue must leave
    // keyboard users on a mounted target (the viewer root), not a dead key
    // or nothing. Pinning the rescue target keeps the pick's focus return
    // honest past the auto-hide.
    let mut rt = host_rt("viewer-ready-fit");
    press(&mut rt, "viewer-more");
    rt.frame(0.0);
    press(&mut rt, "viewer-menu-fullscreen");
    menu_closed(&rt);
    assert_eq!(rt.presented_focus_key(), Some("viewer-more"));
    rt.set_full_screen(true);
    rt.frame(0.0);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(open.controls.is_fullscreen());
    let (deadline, timer) = match &open_state(rt.state.viewer.state()).wake {
        WakeTracker::Armed { deadline, timer } => (*deadline, *timer),
        WakeTracker::Unarmed => panic!("entering fullscreen must arm the hide"),
    };
    rt.state.viewer.dispatch(deadline + 0.1, ViewerEvent::Wake { timer });
    rt.invalidate();
    rt.frame(0.0);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(!open.controls.is_visible(), "hide must have fired");
    assert!(rt.find("viewer-more").is_none(), "toolbar must be unmounted");
    assert_eq!(rt.presented_focus_key(), Some("viewer"));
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
fn zoom_hands_the_photo_back_from_the_fit_texture_slot() {
    let mut rt = host_rt("viewer-ready-fit");
    rt.state.fit_presented = true;
    rt.invalidate();
    rt.frame(0.0);
    assert!(rt.find("viewer-fit").is_some());
    rt.key(KeyEvent::from(Key::Text("z".into())));
    rt.frame(0.0);
    let crate::ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(matches!(open.zoom, crate::ZoomState::Zoomed { .. }));
    // The Fit slot has no zoom geometry; the zoomed image path draws instead.
    assert!(rt.find("viewer-fit").is_none());
    assert!(rt.find("viewer-image").is_some());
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
