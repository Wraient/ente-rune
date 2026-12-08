//! Albums view behaviour: the rendered sections, counts, tile names, sort menu, empty/loading/
//! failed states, visible-row reports and cover painting. These drive the real `view` in a
//! headless Rune runtime; no engine or network is involved.
#![forbid(unsafe_code)]

use ente_ui::tokens::{Palette, Width, space};
use rune::{App, AppSpec, Env};

use super::Albums;
use super::machine::{AlbumsEvent, SortBy};
use super::view::view;

#[derive(Clone, Copy)]
enum Fixture {
    Mixed,
    Empty,
    Loading,
    Failed,
}

fn runtime(fixture: Fixture, size: (f32, f32)) -> rune::Runtime<Albums> {
    ente_ui::fonts::register();
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let spec = AppSpec {
        setup: Some(|a: &mut Albums, waker| a.start(&waker)),
        poll: Some(|a: &mut Albums, _now, _tx| a.poll()),
        ..AppSpec::new(
            "Albums Test",
            size,
            Albums::loading,
            |a: &Albums, cx: &mut rune::Cx<Albums>| {
                let p = Palette::for_dark(cx.system_dark());
                view(a, &p, |a: &Albums| a, |a: &mut Albums| a, Width::Wide)
            },
        )
    };
    let mut rt = App::new(spec)
        .init(move || match fixture {
            Fixture::Mixed => Albums::fixture_mixed().with_manual_decoder(),
            Fixture::Empty => Albums::fixture_empty_source().with_manual_decoder(),
            Fixture::Loading => Albums::loading().with_manual_decoder(),
            Fixture::Failed => {
                let mut albums = Albums::loading().with_manual_decoder();
                albums.handle(
                    AlbumsEvent::AlbumsFailed {
                        attempt: 0,
                        message: "network timeout".into(),
                    },
                    None,
                );
                albums
            }
        })
        .headless_runtime(size, env);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt
}

fn texts(rt: &rune::Runtime<Albums>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|element| element.text).collect()
}

fn click(rt: &mut rune::Runtime<Albums>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("{key} not mounted; keys: {:?}", keys(rt)));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn keys(rt: &rune::Runtime<Albums>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|element| element.key).collect()
}

fn settle(rt: &mut rune::Runtime<Albums>) {
    for _ in 0..240 {
        rt.state.drive_decodes();
        rt.frame(1.0 / 60.0);
        if rt.state.settled() {
            return;
        }
    }
    panic!("albums did not settle");
}

#[test]
fn mixed_fixture_renders_the_header_sections_counts_and_tiles() {
    let rt = runtime(Fixture::Mixed, space::WINDOW);
    let shown = texts(&rt);
    for expected in [
        "Albums",
        "10 albums",
        "Ente",
        "Shared by you",
        "Favorites",
        "Camera",
        "Shared with you",
        "Aunt June",
        "42 items",
    ] {
        assert!(
            shown.iter().any(|text| text == expected),
            "missing {expected:?} in {shown:?}"
        );
    }
    assert!(rt.find("album-1").is_some(), "the favourites tile is mounted");
    assert!(rt.find("albums-sort").is_some(), "the sort control exists");
    assert!(rt.find("albums-sort-menu").is_none(), "the menu starts closed");
}

#[test]
fn tile_press_emits_open_album_for_its_id() {
    let mut rt = runtime(Fixture::Mixed, space::WINDOW);
    assert_eq!(rt.state.take_open_album(), None);
    click(&mut rt, "album-2");
    assert_eq!(
        rt.state.take_open_album(),
        Some(2),
        "the view forwards the pressed tile's album id"
    );
}

#[test]
fn sort_menu_pick_flips_the_active_category_and_reorders_tiles() {
    let mut rt = runtime(Fixture::Mixed, space::WINDOW);
    assert_eq!(rt.state.sort_by(), SortBy::UpdatedDesc);
    click(&mut rt, "albums-sort");
    assert!(rt.find("albums-sort-menu").is_some(), "the menu opens");
    // Updated is active; clicking it flips to ascending (SortOptions.tsx:53-62).
    click(&mut rt, "albums-sort-Updated");
    assert_eq!(rt.state.sort_by(), SortBy::UpdatedAsc);
    assert!(rt.find("albums-sort-menu").is_none(), "a pick closes the menu");
    // A fresh menu opens on the new sort; Name's default is A-Z.
    click(&mut rt, "albums-sort");
    click(&mut rt, "albums-sort-Name");
    assert_eq!(rt.state.sort_by(), SortBy::NameAsc);
    let shown = texts(&rt);
    assert!(shown.iter().any(|text| text == "Family trip"));
}

#[test]
fn empty_source_shows_no_results_and_keeps_the_sort_control() {
    let rt = runtime(Fixture::Empty, space::WINDOW);
    let shown = texts(&rt);
    assert!(shown.iter().any(|text| text == "No results found"), "{shown:?}");
    assert!(shown.iter().any(|text| text == "0 albums"), "{shown:?}");
    assert!(rt.find("albums-sort").is_some());
    assert!(rt.find("albums-retry").is_none(), "empty has no retry action");
}

#[test]
fn failed_state_shows_the_message_and_a_retry_button() {
    let rt = runtime(Fixture::Failed, space::WINDOW);
    let shown = texts(&rt);
    assert!(
        shown
            .iter()
            .any(|text| text.contains("Couldn't load albums (network timeout)")),
        "{shown:?}"
    );
    assert!(rt.find("albums-retry").is_some());
}

#[test]
fn loading_state_renders_the_header_skeleton_and_tile_placeholders() {
    let rt = runtime(Fixture::Loading, space::WINDOW);
    assert!(rt.find("albums-skeleton").is_some(), "the skeleton is mounted");
    assert!(rt.find("albums-viewport").is_none(), "no grid before an answer");
    assert!(
        rt.find("albums-sort").is_some(),
        "the sort control exists while loading"
    );
}

#[test]
fn layout_reports_visible_rows_and_paints_visible_covers() {
    let mut rt = runtime(Fixture::Mixed, space::WINDOW);
    let super::machine::AlbumsState::Ready(data) = rt.state.state() else {
        panic!("not ready")
    };
    assert!(data.visible.is_some(), "the first layout reports its rows");
    assert!(rt.state.decoding() > 0, "visible covers are admitted");
    settle(&mut rt);
    assert!(rt.state.settled());
    assert_eq!(rt.state.decoding(), 0);
    let super::machine::AlbumsState::Ready(data) = rt.state.state() else {
        panic!("not ready")
    };
    let ready = data
        .covers
        .get(&1)
        .is_some_and(|cover| matches!(cover.state, super::covers::CoverState::Ready { .. }));
    assert!(ready, "the visible favourite's cover decoded and painted");
}

#[test]
fn layout_width_excludes_the_scrollbar_and_row_padding() {
    let rt = runtime(Fixture::Mixed, space::WINDOW);
    let viewport = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(super::view::VIEWPORT))
        .expect("viewport mounted")
        .rect[2];
    let super::machine::AlbumsState::Ready(data) = rt.state.state() else {
        panic!("not ready")
    };
    let width = data.viewport.expect("layout reported a width").width;
    let expected = viewport - super::layout::SCROLLBAR_WIDTH - 2.0 * 24.0;
    assert!(
        (width - expected).abs() < 0.01,
        "width {width} should be the viewport {viewport} minus scrollbar and 24 pt side padding"
    );
}

#[test]
fn sort_and_retry_activate_on_enter() {
    use rune::{Key, KeyEvent};

    let mut rt = runtime(Fixture::Mixed, space::WINDOW);
    rt.update(|_, tx| tx.focus("albums-sort", true));
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(1.0 / 60.0);
    assert!(rt.find("albums-sort-menu").is_some(), "Enter opens the sort menu");

    let mut rt = runtime(Fixture::Failed, space::WINDOW);
    rt.update(|_, tx| tx.focus("albums-retry", true));
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(1.0 / 60.0);
    assert!(rt.find("albums-skeleton").is_some(), "Enter retries from Failed");
}
