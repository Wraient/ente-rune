#![forbid(unsafe_code)]

use super::*;
use ente_sync::{Event as EngineEvent, auth::AuthState};
use ente_ui::tokens::{Palette, Width, space};
use rune::{App, AppSpec, Env};

fn empty_fixture() -> Gallery {
    Gallery::fixture(0)
}

fn fresh_library() -> Gallery {
    Gallery::library(fixture::calendar())
}

fn view_wide(g: &Gallery, cx: &mut rune::Cx<Gallery>) -> rune::El {
    view_sized(g, cx, false)
}

fn view_narrow(g: &Gallery, cx: &mut rune::Cx<Gallery>) -> rune::El {
    view_sized(g, cx, true)
}

fn view_sized(g: &Gallery, cx: &mut rune::Cx<Gallery>, narrow: bool) -> rune::El {
    let p = Palette::for_dark(cx.system_dark());
    view::view(
        g,
        &p,
        |g| g,
        |g| g,
        scrubber::Overlays {
            scrubber: false,
            back_to_top: false,
        },
        crate::selection::SelectionActions::Ready,
        if narrow { Width::Narrow } else { Width::Wide },
    )
}

/// Render the gallery from `init`. Frames once and returns the runtime for key/text probes.
fn render(init: fn() -> Gallery, narrow: bool) -> rune::Runtime<Gallery> {
    let size = if narrow { (550.0, 710.0) } else { space::WINDOW };
    let spec = AppSpec {
        poll: Some(|g: &mut Gallery, now, tx| g.poll(now, tx)),
        ..AppSpec::new(
            "Gallery Empty Test",
            size,
            init,
            if narrow { view_narrow } else { view_wide },
        )
    };
    let mut rt = App::new(spec).headless_runtime(
        size,
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.frame(0.0);
    rt
}

/// The texts of the mounted elements.
fn texts(rt: &rune::Runtime<Gallery>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|e| e.text).collect()
}

#[test]
fn loaded_empty_library_shows_welcome_card_not_duck_or_skeleton() {
    // The fixture library is Live with zero items: the official empty-Home screen
    // (GalleryEmptyState), never the album duck or the loading skeleton.
    assert_eq!(Gallery::fixture(0).screen(), Screen::Empty);
    assert!(
        Gallery::fixture(0).settled(),
        "the welcome card needs no timeline measurement"
    );
    let wide = render(empty_fixture, false);
    assert!(wide.find("gallery-empty").is_some());
    assert!(wide.find("welcome-art").is_some());
    assert!(wide.find("welcome-wordmark").is_some());
    assert!(wide.find("welcome-upload-existing").is_some());
    assert!(wide.find("welcome-upload-first").is_some());
    assert!(wide.find("gallery-loading").is_none());
    // md spacing follows width even though this harness disables the scrubber overlay.
    let elements = wide.elements();
    let root = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("gallery-empty"))
        .unwrap();
    assert_eq!(root.inset[0], 24.0);
    assert_eq!(root.inset[2], 24.0);

    let wide_texts = texts(&wide);
    assert!(wide_texts.iter().any(|t| t == "Welcome to"), "{wide_texts:?}");
    assert!(
        wide_texts
            .iter()
            .any(|t| t == "Store and share your memories with full privacy"),
        "{wide_texts:?}"
    );
    assert!(
        !wide_texts.iter().any(|t| t == "Nothing to see here"),
        "the album duck must not render for an empty library: {wide_texts:?}"
    );
    // Real 550-wide layout: verify measured card height and resolved typography, not just
    // that the same elements exist (GalleryEmptyState.tsx:68,103-104).
    let narrow = render(empty_fixture, true);
    assert!(narrow.find("gallery-empty").is_some());
    assert!(narrow.find("welcome-art").is_some());
    assert!(narrow.find("gallery-loading").is_none());
    let elements = narrow.elements();
    let card = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("welcome-card"))
        .unwrap();
    assert_eq!(card.rect[3], 478.0);
    let title = elements
        .iter()
        .find(|e| e.text.as_deref() == Some("Welcome to"))
        .unwrap();
    let style = title.text_style.as_ref().unwrap();
    assert_eq!(style.size, 28.0);
    assert_eq!(style.line_height, 22.0);
}

#[test]
fn first_load_shows_skeleton_not_welcome() {
    // Connecting (fresh engine) and Loading-with-empty-cache (signed in, first page in
    // flight) both render the loading skeleton: the welcome card only shows once the
    // library is loaded and empty.
    assert_eq!(Gallery::library(fixture::calendar()).screen(), Screen::Starting);
    let rt = render(fresh_library, false);
    assert!(rt.find("gallery-loading").is_some());
    assert!(rt.find("gallery-empty").is_none());
    let rt_texts = texts(&rt);
    assert!(!rt_texts.iter().any(|t| t == "Welcome to"), "{rt_texts:?}");

    // Drive the model transition directly: `Gallery::handle` would also run the load
    // against the (absent) engine and land on an offline error instead.
    let mut loading = Gallery::library(fixture::calendar());
    let fx = machine::step(
        &mut loading.model,
        GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedIn {
            user_id: 1,
            resumed: false,
        })),
    );
    assert!(
        matches!(loading.model.feed, FeedState::Loading { .. }),
        "sign-in starts the cached-timeline load"
    );
    assert!(fx.iter().any(|e| matches!(e, machine::GalleryEffect::Rebuild)));
    assert_eq!(loading.screen(), Screen::Starting);
    machine::step(
        &mut loading.model,
        GalleryEvent::Engine(EngineEvent::Timeline(Vec::new())),
    );
    assert!(matches!(loading.model.feed, FeedState::Syncing));
    assert_eq!(
        loading.screen(),
        Screen::Starting,
        "an empty disk cache is not the final library"
    );
    let mut rt = render(fresh_library, false);
    rt.state.model = loading.model;
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.find("gallery-loading").is_some());
    assert!(rt.find("gallery-empty").is_none());
    let rt_texts = texts(&rt);
    assert!(!rt_texts.iter().any(|t| t == "Welcome to"), "{rt_texts:?}");
}
