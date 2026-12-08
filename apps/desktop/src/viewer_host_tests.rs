//! Slice 3c-1 journeys through real Rune input: a fixture library (no engine, no account), the
//! real gallery, viewer machine, source machine and Fit host. Headless frames have no GPU, so the
//! Fit host is checked up to its source (`Pending`); `ente-feature-viewer`'s fit tests cover the
//! GPU half with a fake device.
use super::shell_tests::{runtime, settle_gallery};
use super::*;
use ente_feature_viewer::fit::FitShow;
use ente_feature_viewer::source::SourceState;
use ente_feature_viewer::{ViewerState, fit::FitState};
use rune::{Key, KeyEvent};

/// A settled grid scrolled away from the top, and a fully visible tile in it.
fn grid() -> (rune::Runtime<State>, i64) {
    let mut rt = runtime();
    rt.state.fit.borrow_mut().spawn = std::rc::Rc::new(|job: ente_feature_viewer::fit::Job| job());
    rt.state.gallery.jump_to(0.42);
    settle_gallery(&mut rt);
    let (w, h) = space::WINDOW;
    let id = rt
        .state
        .gallery
        .model
        .items
        .iter()
        .map(|item| item.id)
        .find(|id| {
            rt.find(&format!("tile-{id}"))
                .is_some_and(|(x, y)| x > 200.0 && x < w - 200.0 && y > 200.0 && y < h - 200.0)
        })
        .expect("a tile in the middle of the window");
    (rt, id)
}

fn current(rt: &rune::Runtime<State>) -> i64 {
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    open.current_item().id
}

fn press_tile(rt: &mut rune::Runtime<State>, id: i64, by_keys: bool) {
    let key = format!("tile-{id}");
    if by_keys {
        rt.update(|_, tx| tx.focus(&key, true));
        rt.frame(1.0);
        assert_eq!(
            rt.presented_focus_key(),
            Some(key.as_str()),
            "tiles take keyboard focus"
        );
        rt.key(KeyEvent::from(Key::Enter));
    } else {
        let (x, y) = rt.find(&key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
    }
    rt.frame(1.0);
}

#[test]
fn a_tile_opens_the_viewer_and_escape_returns_to_it_with_the_scroll_kept() {
    for by_keys in [false, true] {
        let (mut rt, id) = grid();
        let tile = format!("tile-{id}");
        let before = rt.find(&tile);
        press_tile(&mut rt, id, by_keys);
        assert_eq!(rt.state.root(), Root::Viewer);
        assert_eq!(current(&rt), id, "opens on the pressed file");
        assert_eq!(rt.presented_focus_key(), Some("viewer"));
        assert_eq!(rt.state.viewer_source, SourceState::Showing { file: id });
        assert_eq!(rt.state.fit.borrow().show_state(), FitShow::Loading);
        rt.key(KeyEvent::from(Key::Escape));
        rt.frame(1.0);
        assert_eq!(rt.state.root(), Root::Main);
        assert_eq!(
            rt.presented_focus_key(),
            Some(tile.as_str()),
            "focus returns to the opener"
        );
        assert_eq!(rt.find(&tile), before, "the grid kept its scroll position");
        assert_eq!(rt.state.viewer_source, SourceState::Idle);
        assert!(matches!(rt.state.fit.borrow().state, FitState::Off));
    }
}

#[test]
fn the_close_button_returns_focus_to_the_opened_tile() {
    let (mut rt, id) = grid();
    press_tile(&mut rt, id, false);
    let (x, y) = rt.find("viewer-close").expect("close button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert_eq!(rt.state.root(), Root::Main);
    assert_eq!(rt.presented_focus_key(), Some(format!("tile-{id}").as_str()));
}

#[test]
fn arrows_move_between_files_and_feed_the_fit_host_the_new_current() {
    let (mut rt, id) = grid();
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let at = items.iter().position(|item| *item == id).unwrap();
    press_tile(&mut rt, id, true);
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(1.0);
    assert_eq!(current(&rt), items[at + 1]);
    assert_eq!(rt.state.viewer_source, SourceState::Showing { file: items[at + 1] });
    rt.key(KeyEvent::from(Key::Left));
    rt.key(KeyEvent::from(Key::Left));
    rt.frame(1.0);
    assert_eq!(current(&rt), items[at - 1]);
    assert_eq!(rt.state.viewer_source, SourceState::Showing { file: items[at - 1] });
    // Closing after moving still returns focus to the tile that opened the viewer.
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0);
    assert_eq!(rt.presented_focus_key(), Some(format!("tile-{id}").as_str()));
}

#[test]
fn signing_out_closes_the_viewer_and_its_fit_host() {
    let (mut rt, id) = grid();
    press_tile(&mut rt, id, false);
    rt.state.auth = LoginView::default();
    rt.update(|_, tx| tx.request_poll());
    rt.frame(1.0);
    assert!(!rt.state.viewer.state().is_open());
    assert_eq!(rt.state.viewer_mount, ViewerMount::Hidden);
    assert_eq!(rt.state.root(), Root::Auth);
    assert_eq!(rt.state.viewer_source, SourceState::Idle);
    assert!(matches!(rt.state.fit.borrow().state, FitState::Off));
}
