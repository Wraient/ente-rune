//! Slice 3c-1 journeys through real Rune input: a fixture library (no engine, no account), the
//! real gallery, viewer machine, source machine and Fit host. Headless frames have no GPU, so the
//! Fit host is checked up to its source (`Pending`); `ente-feature-viewer`'s fit tests cover the
//! GPU half with a fake device.
use super::shell_tests::{runtime, settle_gallery};
use super::*;
use ente_feature_gallery::machine::GalleryEvent;
use ente_feature_viewer::fit::FitShow;
use ente_feature_viewer::source::SourcePhase;
use ente_feature_viewer::{ViewerProgress, ViewerState, fit::FitState};
use ente_sync::{Event as EngineEvent, RemovedFiles};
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

/// A fixture-only runtime over `items` files, for list-end journeys that need short lists.
fn runtime_with(items: usize) -> rune::Runtime<State> {
    let env = rune::Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = configure_app(
        App::new(spec()).init(move || {
            let mut state = State::new(
                Gallery::fixture(items),
                Report::Off,
                MidnightState::Fixed,
                Arc::new(|| jiff::Timestamp::UNIX_EPOCH),
                EngineConfig::Fixture,
            );
            state.auth = LoginView::new(AuthState::SignedIn(SignedInSession {
                user_id: 7,
                resumed: true,
                storage: None,
            }));
            state
        }),
        Duration::from_secs(30),
    )
    .headless_runtime(space::WINDOW, env);
    rt.frame(0.0);
    rt
}

fn current(rt: &rune::Runtime<State>) -> i64 {
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    open.current_item().id
}

fn showing(rt: &rune::Runtime<State>, id: i64) -> bool {
    matches!(rt.state.viewer_source.phase(), SourcePhase::Showing { file, .. } if file == id)
}

fn press_tile_by_keys(rt: &mut rune::Runtime<State>, id: i64, key: KeyEvent) {
    let name = format!("tile-{id}");
    rt.update(|_, tx| tx.focus(&name, true));
    rt.frame(1.0);
    assert_eq!(
        rt.presented_focus_key(),
        Some(name.as_str()),
        "tiles take keyboard focus"
    );
    rt.key(key);
    rt.frame(1.0);
}

fn press_tile(rt: &mut rune::Runtime<State>, id: i64, by_keys: bool) {
    if by_keys {
        press_tile_by_keys(rt, id, KeyEvent::from(Key::Enter));
    } else {
        let (x, y) = rt.find(&format!("tile-{id}")).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0);
    }
}

/// Opens the viewer through the app path (no tile press needed for list-end journeys).
fn open_file(rt: &mut rune::Runtime<State>, id: i64) {
    rt.state.gallery.open(id);
    rt.frame(1.0);
}

fn deliver_gallery(rt: &mut rune::Runtime<State>, event: EngineEvent) -> bool {
    let changed = rt.state.gallery.handle(GalleryEvent::Engine(event), None);
    rt.update(|_, tx| tx.request_poll());
    rt.frame(1.0);
    changed
}

/// The attempt the source is fetching `id` under, for an engine answer's token.
fn live_token(rt: &rune::Runtime<State>, id: i64) -> u64 {
    rt.state
        .viewer_source
        .fetch_attempt(id)
        .expect("the source is fetching this file")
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
        assert!(showing(&rt, id));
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
        assert_eq!(rt.state.viewer_source.phase(), SourcePhase::Idle);
        assert!(matches!(rt.state.fit.borrow().state, FitState::Off));
    }
}

#[test]
fn space_on_a_focused_tile_opens_the_viewer() {
    let (mut rt, id) = grid();
    press_tile_by_keys(&mut rt, id, KeyEvent::from(Key::Text(" ".into())));
    assert_eq!(rt.state.root(), Root::Viewer);
    assert_eq!(current(&rt), id, "Space opens on the focused file");
    assert!(showing(&rt, id));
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
    assert!(showing(&rt, items[at + 1]));
    rt.key(KeyEvent::from(Key::Left));
    rt.key(KeyEvent::from(Key::Left));
    rt.frame(1.0);
    assert_eq!(current(&rt), items[at - 1]);
    assert!(showing(&rt, items[at - 1]));
    // Closing after moving still returns focus to the tile that opened the viewer.
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0);
    assert_eq!(rt.presented_focus_key(), Some(format!("tile-{id}").as_str()));
}

#[test]
fn list_ends_wrap_with_three_files_and_clamp_below_three() {
    // PhotoSwipe loops only with 3+ slides (`machine.rs:step_next/step_prev`).
    let mut rt = runtime_with(3);
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    open_file(&mut rt, items[0]);
    assert_eq!(current(&rt), items[0]);
    rt.key(KeyEvent::from(Key::Left));
    rt.frame(1.0);
    assert_eq!(current(&rt), items[2], "Left from the first wraps to the last");
    assert!(showing(&rt, items[2]));
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(1.0);
    assert_eq!(current(&rt), items[0], "Right from the last wraps to the first");
    assert!(showing(&rt, items[0]));

    let mut rt = runtime_with(2);
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    open_file(&mut rt, items[1]);
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(1.0);
    assert_eq!(current(&rt), items[1], "two files clamp at the end");
    assert!(showing(&rt, items[1]));
    open_file(&mut rt, items[0]);
    rt.key(KeyEvent::from(Key::Left));
    rt.frame(1.0);
    assert_eq!(current(&rt), items[0], "two files clamp at the start");
    assert!(showing(&rt, items[0]));
}

#[test]
fn deleting_the_current_file_remaps_the_viewer_and_the_source() {
    let (mut rt, id) = grid();
    press_tile(&mut rt, id, false);
    let generation = rt.state.gallery.model.tiles.generation();
    deliver_gallery(
        &mut rt,
        EngineEvent::FilesRemoved {
            generation,
            files: RemovedFiles::Ids(vec![id]),
        },
    );
    assert!(rt.state.viewer.state().is_open(), "a non-empty list keeps the viewer");
    assert_ne!(current(&rt), id, "the deleted file cannot stay current");
    assert_eq!(
        rt.state.viewer.state().items().len(),
        rt.state.gallery.model.items.len(),
        "the viewer took the forwarded list"
    );
    assert!(showing(&rt, current(&rt)), "the Fit host follows the remapped current");
}

#[test]
fn restoring_a_file_before_the_current_remaps_its_index() {
    let (mut rt, id) = grid();
    press_tile(&mut rt, id, false);
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let at = items.iter().position(|item| *item == id).unwrap();
    let before = items[at - 1];
    let generation = rt.state.gallery.model.tiles.generation();
    deliver_gallery(
        &mut rt,
        EngineEvent::FilesRemoved {
            generation,
            files: RemovedFiles::Ids(vec![before]),
        },
    );
    assert_eq!(current(&rt), id);
    assert_eq!(rt.state.viewer.state().items().len(), items.len() - 1);
    let generation = rt.state.gallery.model.tiles.generation();
    deliver_gallery(
        &mut rt,
        EngineEvent::FilesRestored {
            generation,
            ids: vec![before],
        },
    );
    assert_eq!(current(&rt), id);
    assert_eq!(
        rt.state.viewer.state().items().len(),
        items.len(),
        "the viewer took the restored list"
    );
    assert_eq!(
        rt.state.viewer.state().items()[at - 1].id,
        before,
        "the restored file is back before the current one, so the index remapped"
    );
    assert!(showing(&rt, id));
}

#[test]
fn emptying_the_timeline_closes_the_viewer_and_its_fit_host() {
    let (mut rt, id) = grid();
    press_tile(&mut rt, id, false);
    let generation = rt.state.gallery.model.tiles.generation();
    let ids: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    deliver_gallery(
        &mut rt,
        EngineEvent::FilesRemoved {
            generation,
            files: RemovedFiles::Ids(ids),
        },
    );
    assert!(!rt.state.viewer.state().is_open(), "an empty list closes the viewer");
    assert_eq!(rt.state.viewer_mount, ViewerMount::Hidden);
    assert_eq!(rt.state.viewer_source.phase(), SourcePhase::Idle);
    assert!(matches!(rt.state.fit.borrow().state, FitState::Off));
}

#[test]
fn a_refused_full_file_retries_then_shows_the_retryable_failure() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    // The fixture gallery has no engine: an engine-sourced viewer request is refused.
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    assert!(
        matches!(rt.state.viewer_source.phase(), SourcePhase::Retrying { file, .. } if file == id),
        "a refused request waits on its backoff timer: {:?}",
        rt.state.viewer_source.phase()
    );
    // Each due retry is refused again; the fourth failure is the retryable terminal state.
    for delay in [0.5, 1.0, 2.0] {
        rt.frame(delay);
        assert!(
            matches!(
                rt.state.viewer_source.phase(),
                SourcePhase::Retrying { .. } | SourcePhase::Failed { .. }
            ),
            "retry sequence continues: {:?}",
            rt.state.viewer_source.phase()
        );
    }
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Failed {
            file: id,
            retryable: true
        }
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        matches!(
            open.current_progress(),
            Some(ViewerProgress::Failed { retryable: true, .. })
        ),
        "the viewer shows the retryable failure: {:?}",
        open.current_progress()
    );
    let (x, y) = rt.find("viewer-retry").expect("the Retry button is shown");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert!(
        matches!(rt.state.viewer_source.phase(), SourcePhase::Retrying { file, retries: 1, .. } if file == id),
        "Retry starts a fresh bounded sequence: {:?}",
        rt.state.viewer_source.phase()
    );
}

#[test]
fn an_admitted_full_file_that_fails_retries_then_shows_the_retryable_failure() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    // The fixture runtime has no engine; stage the admission and answer through test events.
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    assert!(
        matches!(rt.state.viewer_source.phase(), SourcePhase::Fetching { file, retries: 0, .. } if file == id),
        "the request is admitted and awaits its first answer: {:?}",
        rt.state.viewer_source.phase()
    );
    let fail = |rt: &mut rune::Runtime<State>, retries: u8, delay: f64| {
        let token = live_token(rt, id);
        rt.state.test_event = Some(EngineEvent::FullFileFailed {
            id,
            token,
            retryable: true,
        });
        rt.update(|_, tx| tx.request_poll());
        rt.frame(0.1);
        assert!(
            matches!(
                rt.state.viewer_source.phase(),
                SourcePhase::Retrying { file, retries: pending, .. } if file == id && pending == retries
            ),
            "failure {retries} waits on its backoff: {:?}",
            rt.state.viewer_source.phase()
        );
        rt.frame(delay);
        assert!(
            matches!(
                rt.state.viewer_source.phase(),
                SourcePhase::Fetching { file, retries: next, .. } if file == id && next == retries
            ),
            "the backoff re-admits the file: {:?}",
            rt.state.viewer_source.phase()
        );
    };
    fail(&mut rt, 1, 0.5);
    fail(&mut rt, 2, 1.0);
    fail(&mut rt, 3, 2.0);
    // The fourth failure exhausts the bounded sequence and reaches the viewer's Retry.
    let token = live_token(&rt, id);
    rt.state.test_event = Some(EngineEvent::FullFileFailed {
        id,
        token,
        retryable: true,
    });
    rt.update(|_, tx| tx.request_poll());
    rt.frame(0.1);
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Failed {
            file: id,
            retryable: true
        }
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        matches!(
            open.current_progress(),
            Some(ViewerProgress::Failed { retryable: true, .. })
        ),
        "the viewer shows the retryable failure: {:?}",
        open.current_progress()
    );
    let (x, y) = rt.find("viewer-retry").expect("the Retry button is shown");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert!(
        matches!(rt.state.viewer_source.phase(), SourcePhase::Fetching { file, retries: 0, .. } if file == id),
        "Retry starts a fresh bounded sequence: {:?}",
        rt.state.viewer_source.phase()
    );
}

#[test]
fn a_non_retryable_full_file_failure_is_terminal_and_offers_no_retry() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    // A file sync hid/archived/trashed mid-download publishes this terminal failure; a
    // retry would hit the same visibility refusal, so the viewer must stop loading at once.
    let token = live_token(&rt, id);
    rt.state.test_event = Some(EngineEvent::FullFileFailed {
        id,
        token,
        retryable: false,
    });
    rt.update(|_, tx| tx.request_poll());
    rt.frame(0.1);
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Failed {
            file: id,
            retryable: false
        }
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        matches!(
            open.current_progress(),
            Some(ViewerProgress::Failed { retryable: false, .. })
        ),
        "the viewer shows the permanent failure: {:?}",
        open.current_progress()
    );
    assert!(
        rt.find("viewer-retry").is_none(),
        "a permanent failure must not offer a retry that cannot succeed"
    );
}

#[test]
fn a_full_file_failure_for_a_file_the_source_is_not_fetching_changes_nothing() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (id, other) = (items[0], items[1]);
    open_file(&mut rt, id);
    let before = rt.state.viewer_source.phase();
    assert!(
        matches!(before, SourcePhase::Fetching { file, attempt: 1, retries: 0 } if file == id),
        "the request is admitted: {before:?}"
    );
    // The engine can answer a request the viewer already left; it must not fail the live one.
    rt.state.test_event = Some(EngineEvent::FullFileFailed {
        id: other,
        token: 1,
        retryable: true,
    });
    rt.update(|_, tx| tx.request_poll());
    rt.frame(0.1);
    assert_eq!(
        rt.state.viewer_source.phase(),
        before,
        "a failure for a file the source is not fetching changes nothing"
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        !matches!(open.current_progress(), Some(ViewerProgress::Failed { .. })),
        "the live file keeps fetching: {:?}",
        open.current_progress()
    );
}

#[test]
fn a_stale_answer_for_a_refetched_file_changes_nothing() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, b) = (items[0], items[1]);
    open_file(&mut rt, a);
    let first = live_token(&rt, a);
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Fetching {
            file: a,
            attempt: first,
            retries: 0
        }
    );
    // A → B → A: the return request fetches A under a new attempt, while the first A
    // download may still answer after the return poll drained.
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(1.0);
    assert_eq!(current(&rt), b);
    rt.key(KeyEvent::from(Key::Left));
    rt.frame(1.0);
    assert_eq!(current(&rt), a);
    let live = live_token(&rt, a);
    assert!(live > first, "the return request owns a new attempt: {live}");
    // The first request's plaintext and failure both answer `first`, not the return.
    rt.state.test_event = Some(EngineEvent::FullFileReady {
        id: a,
        token: first,
        path: ente_feature_viewer::fixture::FIT_FIXTURE.into(),
    });
    rt.update(|_, tx| tx.request_poll());
    rt.frame(0.1);
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Fetching {
            file: a,
            attempt: live,
            retries: 0
        },
        "a stale success must not show over the return request"
    );
    rt.state.test_event = Some(EngineEvent::FullFileFailed {
        id: a,
        token: first,
        retryable: false,
    });
    rt.update(|_, tx| tx.request_poll());
    rt.frame(0.1);
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Fetching {
            file: a,
            attempt: live,
            retries: 0
        },
        "a stale terminal failure must not fail the return request"
    );
    // The live attempt's own answer still lands.
    rt.state.test_event = Some(EngineEvent::FullFileFailed {
        id: a,
        token: live,
        retryable: true,
    });
    rt.update(|_, tx| tx.request_poll());
    rt.frame(0.1);
    assert!(
        matches!(
            rt.state.viewer_source.phase(),
            SourcePhase::Retrying { file, attempt, retries: 1, .. } if file == a && attempt == live
        ),
        "the live failure backs off: {:?}",
        rt.state.viewer_source.phase()
    );
}

#[test]
fn signing_out_closes_the_viewer_and_clears_its_return_focus() {
    let (mut rt, id) = grid();
    press_tile(&mut rt, id, false);
    assert!(rt.state.viewer.return_focus().is_some(), "a tile open names its opener");
    rt.state.auth = LoginView::default();
    rt.update(|_, tx| tx.request_poll());
    rt.frame(1.0);
    assert!(!rt.state.viewer.state().is_open());
    assert_eq!(rt.state.viewer_mount, ViewerMount::Hidden);
    assert_eq!(rt.state.root(), Root::Auth);
    assert_eq!(rt.state.viewer_source.phase(), SourcePhase::Idle);
    assert!(matches!(rt.state.fit.borrow().state, FitState::Off));
    assert_eq!(
        rt.state.viewer.return_focus(),
        None,
        "a logout close must not leave a stale opener for the next session"
    );
}
