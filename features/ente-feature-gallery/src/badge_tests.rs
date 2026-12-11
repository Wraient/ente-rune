//! Grid tile type badges: the official video/live-photo overlay (`FileList.tsx:1246-1253`) and
//! the tile's accessible name. Behaviour probes over the mounted grid, not builder restatements.

#![forbid(unsafe_code)]

use std::cell::RefCell;

use ente_ui::tokens::{Palette, Width};
use jiff::civil::date;
use rune::{App, AppSpec, El, Env};

use crate::{FileKind, Gallery, Item, machine, scrubber, view};

thread_local! {
    /// The item list for the next runtime on this test thread: `AppSpec::init` is a bare `fn`.
    static ITEMS: RefCell<Option<Vec<Item>>> = const { RefCell::new(None) };
}

fn custom_gallery() -> Gallery {
    let items = ITEMS.with(|slot| slot.borrow_mut().take()).expect("badge items");
    let mut gallery = Gallery::fixture(0).with_manual_decoder();
    gallery.model.items = items;
    gallery
}

fn view_wide(g: &Gallery, cx: &mut rune::Cx<Gallery>) -> El {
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
        Width::Wide,
    )
}

fn render(items: Vec<Item>) -> rune::Runtime<Gallery> {
    ITEMS.with(|slot| *slot.borrow_mut() = Some(items));
    let size = (1063.0, 623.0);
    let spec = AppSpec {
        setup: Some(|g: &mut Gallery, waker| g.start(&waker)),
        poll: Some(|g: &mut Gallery, now, tx| g.poll(now, tx)),
        ..AppSpec::new("Gallery Badge Test", size, custom_gallery, view_wide)
    };
    let mut rt = App::new(spec).headless_runtime(size, Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

fn settle(rt: &mut rune::Runtime<Gallery>) {
    for _ in 0..500 {
        rt.frame(1.0 / 60.0);
        if rt.state.drive_decodes() > 0 {
            continue;
        }
        if rt.state.settled() && !rt.animating && rt.state.model.tiles.next_wake().is_none() {
            return;
        }
    }
    panic!("gallery did not settle");
}

fn item(id: i64, kind: FileKind) -> Item {
    Item {
        owner_id: 0,
        id,
        creation_time: id,
        day: date(2026, 12, 1),
        kind,
    }
}

fn a11y_nodes(tree: &serde_json::Value) -> Vec<&serde_json::Value> {
    fn walk<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
        out.push(v);
        for child in v
            .get("children")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(tree, &mut out);
    out
}

fn a11y_node<'a>(tree: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if tree.get("key").and_then(serde_json::Value::as_str) == Some(key) {
        return Some(tree);
    }
    tree.get("children")
        .and_then(serde_json::Value::as_array)
        .and_then(|children| children.iter().find_map(|child| a11y_node(child, key)))
}

fn name(node: &serde_json::Value) -> Option<&str> {
    node.get("name").and_then(serde_json::Value::as_str)
}

/// The official grid overlays a video (play badge) and a live photo (album badge), keeps still
/// and unknown files plain, and gives the two overlaid tiles an accessible name the decorative
/// glyph cannot speak. Removing either badge branch or either label fails this test.
#[test]
fn video_and_live_photo_tiles_carry_a_badge_and_their_name_in_the_a11y_tree() {
    let rt = render(vec![
        item(4, FileKind::Unknown),
        item(3, FileKind::Video),
        item(2, FileKind::LivePhoto),
        item(1, FileKind::Image),
    ]);

    assert!(rt.find("badge-3").is_some(), "video badge mounted");
    assert!(rt.find("badge-2").is_some(), "live-photo badge mounted");
    assert!(rt.find("badge-1").is_none(), "a still draws no badge");
    assert!(rt.find("badge-4").is_none(), "an unreadable kind draws no badge");

    let tree = rt.accessibility_json();
    let video = a11y_node(&tree, "tile-3").expect("video tile a11y node");
    assert_eq!(name(video), Some("Video"));
    let live = a11y_node(&tree, "tile-2").expect("live-photo tile a11y node");
    assert_eq!(name(live), Some("Live photo"));
    let named = a11y_nodes(&tree)
        .into_iter()
        .filter(|node| matches!(name(node), Some("Video" | "Live photo")))
        .count();
    assert_eq!(named, 2, "only the two overlaid tiles speak a kind");
}

/// Virtual rows build only the mounted window: a video on a far row has no badge (and no tile
/// element) until its row mounts. A badge pass over all items instead of `virtual_rows` would
/// mount it at the top and fail the first assertion.
#[test]
fn badges_are_built_only_for_mounted_rows() {
    let mut items: Vec<Item> = (2..=101).map(|id| item(id, FileKind::Image)).collect();
    items.push(item(1, FileKind::Video));
    let mut rt = render(items);
    assert!(
        rt.find("badge-1").is_none(),
        "the oldest row is outside the mounted window"
    );
    assert!(rt.find("tile-1").is_none(), "its tile is not built either");

    rt.state.jump_to(1.0);
    let mut mounted = false;
    for _ in 0..500 {
        rt.frame(1.0 / 60.0);
        rt.state.drive_decodes();
        if rt.find("badge-1").is_some() {
            mounted = true;
            break;
        }
    }
    assert!(mounted, "the badge mounts with its row at the end of the timeline");
    let tree = rt.accessibility_json();
    let video = a11y_node(&tree, "tile-1").expect("mounted video tile a11y node");
    assert_eq!(name(video), Some("Video"));
}

/// The engine timeline carries the replica's kind into each item, so the view has the data for
/// the official overlays. Mapping every kind to image (or dropping the field) leaves the badge
/// tests without their input.
#[test]
fn timeline_items_carry_the_store_file_kind() {
    use ente_sync::Event as EngineEvent;
    use ente_sync::auth::AuthState;

    let mut gallery = Gallery::library(crate::fixture::calendar());
    machine::step(
        &mut gallery.model,
        crate::machine::GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedIn {
            user_id: 1,
            resumed: true,
        })),
    );
    let files = [("video", 4), ("livephoto", 3), ("image", 2), ("not-a-kind", 1)]
        .into_iter()
        .map(|(kind, id)| ente_store::File {
            owner_id: 0,
            id,
            title: format!("{id}.bin"),
            creation_time: id,
            kind: kind.into(),
            width: None,
            height: None,
            visibility: "visible".into(),
        })
        .collect();
    machine::step(
        &mut gallery.model,
        crate::machine::GalleryEvent::Engine(EngineEvent::Timeline(files)),
    );
    assert_eq!(
        gallery.model.items.iter().map(|item| item.kind).collect::<Vec<_>>(),
        [FileKind::Video, FileKind::LivePhoto, FileKind::Image, FileKind::Unknown,]
    );
}

/// The tombstone budget (4096 entries) counts `Item` as 32 bytes with the owner id.
#[test]
fn timeline_item_stays_32_bytes() {
    assert_eq!(std::mem::size_of::<Item>(), 32);
}
