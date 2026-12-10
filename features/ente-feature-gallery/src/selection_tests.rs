//! Selection through the real view path: Rune headless presses and keys against
//! the fixture gallery (no engine, no network), asserting the machine state,
//! the opened-tile outbox, staged intents, and scroll-anchor stability.

use ente_ui::tokens::{Palette, Width, space};
use rune::{App, AppSpec, Env, Key, KeyEvent, Mods, PhysicalInput, PhysicalKeyCode};

use super::*;
use crate::layout::Row;
use crate::machine::LayoutState;
use crate::selection::{SelectionEffect, SelectionEvent, SelectionState};
use crate::view;

fn init60() -> Gallery {
    Gallery::fixture(60)
}

fn init600() -> Gallery {
    Gallery::fixture(600)
}

fn spec(init: fn() -> Gallery) -> AppSpec<Gallery> {
    AppSpec {
        poll: Some(|g: &mut Gallery, now, tx| g.poll(now, tx)),
        ..AppSpec::new("Gallery Selection Test", space::WINDOW, init, |g, cx| {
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
                Width::Wide,
            )
        })
    }
}

fn runtime(init: fn() -> Gallery) -> rune::Runtime<Gallery> {
    App::new(spec(init)).headless_runtime(
        space::WINDOW,
        Env {
            system_dark: true,
            scale: 1.0,
        },
    )
}

fn settle(rt: &mut rune::Runtime<Gallery>) {
    for i in 0..30 {
        rt.frame(i as f64 / 60.0);
        if rt.state.settled() {
            break;
        }
    }
    rt.frame(0.5);
}

fn click(rt: &mut rune::Runtime<Gallery>, key: &str) -> (f32, f32) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} should be mounted"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    (x, y)
}

fn shift_down(rt: &mut rune::Runtime<Gallery>) {
    rt.physical_input(PhysicalInput::Key {
        key: PhysicalKeyCode::ShiftLeft,
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
        pressed: true,
        repeat: false,
        text: None,
        consumed_mods: Mods::default(),
    });
    rt.frame(0.0);
}

fn shift_up(rt: &mut rune::Runtime<Gallery>) {
    rt.physical_input(PhysicalInput::Key {
        key: PhysicalKeyCode::ShiftLeft,
        mods: Mods::default(),
        pressed: false,
        repeat: false,
        text: None,
        consumed_mods: Mods::default(),
    });
    rt.frame(0.0);
}

#[test]
fn checkbox_press_enters_selection_and_tile_body_toggles_instead_of_opening() {
    let mut rt = runtime(init60);
    settle(&mut rt);
    let first = rt.state.model.items[0].id;
    let second = rt.state.model.items[1].id;

    // Tile body in None opens the viewer (existing path).
    click(&mut rt, &view::tile_key(first));
    assert_eq!(rt.state.take_opened(), Some(first));
    assert_eq!(rt.state.model.selection, SelectionState::None);

    // The checkbox enters selection without opening.
    click(&mut rt, &format!("tile-select-{first}"));
    assert_eq!(rt.state.model.selection.count(), 1);
    assert!(rt.state.model.selection.contains(first));
    assert_eq!(rt.state.take_opened(), None, "checkbox press must not open");
    assert!(rt.find("gallery-selection-bar").is_some());

    // Tile body now toggles instead of opening.
    click(&mut rt, &view::tile_key(second));
    assert_eq!(rt.state.model.selection.count(), 2);
    assert_eq!(rt.state.take_opened(), None);
    click(&mut rt, &view::tile_key(second));
    assert_eq!(rt.state.model.selection.count(), 1);
    assert!(!rt.state.model.selection.contains(second));
}

#[test]
fn shift_click_selects_the_range_through_real_pointer_presses() {
    let mut rt = runtime(init60);
    settle(&mut rt);
    let ids: Vec<i64> = rt.state.model.items.iter().take(4).map(|i| i.id).collect();

    click(&mut rt, &format!("tile-select-{}", ids[0]));
    assert_eq!(rt.state.model.selection.count(), 1);

    shift_down(&mut rt);
    click(&mut rt, &view::tile_key(ids[2]));
    shift_up(&mut rt);
    let picked: Vec<i64> = rt.state.model.selection.files().iter().map(|f| f.id).collect();
    assert_eq!(picked, ids[..3], "shift-click ranges from the anchor tile");
}

#[test]
fn escape_clears_and_ctrl_a_selects_all() {
    let mut rt = runtime(init60);
    settle(&mut rt);
    // Ctrl+A (preview sees it once a tile has focus): select everything.
    let first = rt.state.model.items[0].id;
    click(&mut rt, &view::tile_key(first));
    assert_eq!(rt.state.take_opened(), Some(first));
    rt.key(KeyEvent {
        key: Key::Command('a'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0);
    assert_eq!(
        rt.state.model.selection.count(),
        rt.state.model.items.len(),
        "Ctrl+A selects all items"
    );

    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0);
    assert_eq!(rt.state.model.selection, SelectionState::None, "Escape clears");
    assert!(rt.find("gallery-selection-bar").is_none());
}

#[test]
fn day_checkbox_and_bar_buttons_drive_the_machine() {
    use jiff::civil::date;

    let mut rt = runtime(init60);
    // Deterministic two-day library (fixture bursts make the first day a
    // single photo, which would toggle straight back off).
    let (d1, d2) = (date(2026, 12, 1), date(2026, 11, 30));
    let custom = |id: i64, owner_id: i64, day| Item {
        id,
        owner_id,
        creation_time: id,
        day,
        kind: FileKind::Image,
    };
    rt.state.model.items = vec![
        custom(10, 7, d1),
        custom(11, 7, d1),
        custom(12, 7, d1),
        custom(13, 9, d2),
        custom(14, 9, d2),
    ];
    settle(&mut rt);

    click(&mut rt, "tile-select-10");
    assert_eq!(
        rt.state.model.selection.files(),
        [crate::selection::SelectionFile { id: 10, owner_id: 7 }]
    );
    // Date checkboxes appear while selecting; this day selects whole.
    click(&mut rt, &format!("day-select-{d1}"));
    let picked: Vec<i64> = rt.state.model.selection.files().iter().map(|f| f.id).collect();
    assert_eq!(picked, [10, 11, 12], "day checkbox selects the whole day");

    // Bar intents carry the selection with owners, in timeline order.
    click(&mut rt, "gallery-selection-trash");
    let expect: Vec<SelectionEffect> = vec![SelectionEffect::MoveToTrash {
        files: vec![
            crate::selection::SelectionFile { id: 10, owner_id: 7 },
            crate::selection::SelectionFile { id: 11, owner_id: 7 },
            crate::selection::SelectionFile { id: 12, owner_id: 7 },
        ],
    }];
    assert_eq!(rt.state.take_selection_intents(), expect);
    click(&mut rt, "gallery-selection-archive");
    let archive = rt.state.take_selection_intents();
    assert!(matches!(archive.as_slice(), [SelectionEffect::Archive { files }] if files.len() == 3));

    // A fully-selected day's checkbox clears just that day (here: everything).
    click(&mut rt, &format!("day-select-{d1}"));
    assert_eq!(rt.state.model.selection, SelectionState::None);
    assert!(rt.find("gallery-selection-bar").is_none());

    // Close button clears a fresh selection.
    click(&mut rt, "tile-select-13");
    assert!(rt.state.model.selection.is_selecting());
    click(&mut rt, "gallery-selection-close");
    assert_eq!(rt.state.model.selection, SelectionState::None);
}

#[test]
fn selection_bar_appearing_keeps_the_anchor_tile_stable() {
    let mut rt = runtime(init600);
    settle(&mut rt);
    rt.state.jump_to(0.42);
    settle(&mut rt);

    let anchor_id = |g: &Gallery| -> i64 {
        let LayoutState::Measured(layout) = &g.model.layout else {
            panic!("measured");
        };
        let visible = g.model.visible.clone().expect("visible rows reported");
        for row in &layout.rows[visible.start..visible.end] {
            if let Row::Tiles(groups) = row {
                return g.model.items[groups[0].start].id;
            }
        }
        panic!("a tile row is visible");
    };
    let before = anchor_id(&rt.state);
    assert!(rt.state.model.visible.as_ref().unwrap().start > 0, "scrolled mid-list");

    // Select the anchor tile itself through its real checkbox press.
    click(&mut rt, &format!("tile-select-{before}"));
    assert!(rt.state.model.selection.contains(before));
    assert!(rt.find("gallery-selection-bar").is_some(), "bar appeared");
    settle(&mut rt);
    assert_eq!(
        anchor_id(&rt.state),
        before,
        "the anchor tile must not jump when selection UI appears (#159/#163)"
    );

    // And clearing it must not jump either.
    click(&mut rt, "gallery-selection-close");
    settle(&mut rt);
    assert_eq!(anchor_id(&rt.state), before);
}

#[test]
fn timeline_replace_prunes_selection_in_the_gallery_machine() {
    // Pure machine path (machine_tests style): AuthChanged -> cached Timeline
    // -> SyncDone -> synced Timeline replaces `items`; selection reconciles
    // in the same step that replaces them.
    use ente_sync::Event as EngineEvent;
    use ente_sync::auth::AuthState;

    use crate::machine::{Model, Source, step};

    fn file(id: i64, owner_id: i64) -> ente_store::File {
        ente_store::File {
            owner_id,
            id,
            title: format!("{id}.jpg"),
            creation_time: 200 - id,
            kind: "image".into(),
            width: None,
            height: None,
            visibility: "visible".into(),
        }
    }

    let calendar = fixture::calendar();
    let mut m = Model::new(Source::Engine, calendar, Vec::new());
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedIn {
            user_id: 7,
            resumed: false,
        })),
    );
    assert!(!fx.is_empty(), "sign-in starts the cached load");
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(60, 0), file(59, 0)])),
    );
    assert_eq!(m.items.len(), 2);

    let pick = |m: &mut Model, event| {
        crate::selection::step(&mut m.selection, event, &m.items);
    };
    pick(&mut m, SelectionEvent::CheckboxPressed { id: 60, shift: false });
    pick(&mut m, SelectionEvent::TilePressed { id: 59, shift: false });
    assert_eq!(m.selection.count(), 2);
    assert_eq!(m.user_id, Some(7));

    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 1,
            trash: 0,
        })),
    );
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(vec![file(59, 7)])));
    assert_eq!(
        m.selection.files(),
        [crate::selection::SelectionFile { id: 59, owner_id: 7 }],
        "gone file pruned, survivor re-owned from the new row"
    );
}
