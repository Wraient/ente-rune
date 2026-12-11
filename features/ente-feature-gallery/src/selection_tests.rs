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

fn init1001() -> Gallery {
    Gallery::fixture(1001)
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
                crate::selection::SelectionActions::Ready,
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
fn selection_count_groups_thousands_like_the_web_app() {
    // `{{selected, number}}` is en-US `Intl.NumberFormat` (`translation.json:223-224`),
    // so 1001 selected reads "1,001 selected", never "1001 selected".
    let mut rt = runtime(init1001);
    settle(&mut rt);
    rt.update(|g, _| {
        g.selection_event(SelectionEvent::SelectAll);
    });
    rt.frame(1.0 / 60.0);
    let label = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("gallery-selection-count"))
        .and_then(|e| e.text)
        .expect("the bar's count label");
    assert_eq!(label, "1,001 selected");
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

// Pure selection-machine pins (moved here from selection.rs so the PR size
// guardrail counts them as tests, like every other *_tests.rs file).
use jiff::civil::Date;

use crate::selection::{DaySelection, SelectionFile, step as selection_step};

use jiff::civil::date;

use crate::FileKind;

fn item(id: i64, owner_id: i64, day: Date) -> Item {
    Item {
        id,
        owner_id,
        creation_time: id,
        day,
        kind: FileKind::Image,
    }
}

/// Six photos: ids 10..13 on day one (owner 7), 14..15 on day two (owner 9).
fn items() -> Vec<Item> {
    let (d1, d2) = (date(2026, 12, 1), date(2026, 11, 30));
    vec![
        item(10, 7, d1),
        item(11, 7, d1),
        item(12, 7, d1),
        item(13, 7, d1),
        item(14, 9, d2),
        item(15, 9, d2),
    ]
}

fn ids(state: &SelectionState) -> Vec<i64> {
    state.files().iter().map(|f| f.id).collect()
}

fn press(state: &mut SelectionState, event: SelectionEvent, items: &[Item]) {
    selection_step(state, event, items);
}

#[test]
fn checkbox_enters_selection_and_tile_toggles_while_selecting() {
    let items = items();
    let mut state = SelectionState::None;
    press(
        &mut state,
        SelectionEvent::CheckboxPressed { id: 11, shift: false },
        &items,
    );
    assert_eq!(ids(&state), [11]);
    press(&mut state, SelectionEvent::TilePressed { id: 13, shift: false }, &items);
    assert_eq!(ids(&state), [11, 13], "insertion keeps timeline order");
    press(&mut state, SelectionEvent::TilePressed { id: 11, shift: false }, &items);
    assert_eq!(ids(&state), [13]);
    press(&mut state, SelectionEvent::TilePressed { id: 13, shift: false }, &items);
    assert_eq!(state, SelectionState::None, "toggling the last file exits selection");
}

#[test]
fn tile_press_in_none_changes_nothing() {
    let items = items();
    let mut state = SelectionState::None;
    let fx = selection_step(&mut state, SelectionEvent::TilePressed { id: 10, shift: false }, &items);
    assert_eq!(state, SelectionState::None);
    assert!(fx.is_empty());
}

#[test]
fn shift_press_selects_the_range_and_reanchors_on_the_endpoint() {
    let items = items();
    let mut state = SelectionState::None;
    press(
        &mut state,
        SelectionEvent::CheckboxPressed { id: 10, shift: false },
        &items,
    );
    press(&mut state, SelectionEvent::TilePressed { id: 12, shift: true }, &items);
    assert_eq!(ids(&state), [10, 11, 12]);
    // Anchor moved to 12: a second shift-press ranges 12..14.
    press(&mut state, SelectionEvent::TilePressed { id: 14, shift: true }, &items);
    assert_eq!(ids(&state), [10, 11, 12, 13, 14]);
}

#[test]
fn shift_press_over_a_fully_selected_range_deselects_it_and_clears_anchor() {
    let items = items();
    let mut state = SelectionState::None;
    press(
        &mut state,
        SelectionEvent::CheckboxPressed { id: 10, shift: false },
        &items,
    );
    press(&mut state, SelectionEvent::TilePressed { id: 12, shift: true }, &items);
    // Anchor is 12 now; range 12..10 is fully selected, so the whole
    // inclusive range deselects upstream (loop plus endpoint), emptying
    // the selection (FileList.tsx:536-551).
    press(&mut state, SelectionEvent::TilePressed { id: 10, shift: true }, &items);
    assert_eq!(state, SelectionState::None);
    // Anchor cleared upstream: a further shift-press does nothing.
    press(&mut state, SelectionEvent::TilePressed { id: 14, shift: true }, &items);
    assert_eq!(state, SelectionState::None);
}

#[test]
fn deselecting_the_anchor_by_plain_press_clears_it() {
    let items = items();
    let mut state = SelectionState::None;
    press(
        &mut state,
        SelectionEvent::CheckboxPressed { id: 10, shift: false },
        &items,
    );
    press(&mut state, SelectionEvent::TilePressed { id: 11, shift: false }, &items);
    // Anchor is 11 (last selecting press). Deselect it, then shift-press: no range.
    press(&mut state, SelectionEvent::TilePressed { id: 11, shift: false }, &items);
    assert_eq!(ids(&state), [10]);
    press(&mut state, SelectionEvent::TilePressed { id: 13, shift: true }, &items);
    assert_eq!(ids(&state), [10], "no anchor, no range (FileList.tsx:529-552)");
}

#[test]
fn deselecting_a_non_anchor_file_clears_the_range_anchor() {
    let items = items();
    let mut state = SelectionState::None;
    // Anchor lands on 12; then deselect 10, which is not the anchor. Upstream
    // clears `rangeStartIndex` on every uncheck (`utils/photoFrame/index.ts:18-24`).
    press(
        &mut state,
        SelectionEvent::CheckboxPressed { id: 10, shift: false },
        &items,
    );
    press(&mut state, SelectionEvent::TilePressed { id: 12, shift: false }, &items);
    press(&mut state, SelectionEvent::TilePressed { id: 10, shift: false }, &items);
    assert_eq!(ids(&state), [12]);
    press(&mut state, SelectionEvent::TilePressed { id: 15, shift: true }, &items);
    assert_eq!(ids(&state), [12], "a cleared anchor selects no range");
}

#[test]
fn day_toggle_selects_then_clears_the_day() {
    let items = items();
    let d1 = date(2026, 12, 1);
    let mut state = SelectionState::None;
    press(&mut state, SelectionEvent::DayTogglePressed { day: d1 }, &items);
    assert_eq!(ids(&state), [10, 11, 12, 13]);
    assert_eq!(state.day_selection(&items, d1), DaySelection::All);
    press(&mut state, SelectionEvent::TilePressed { id: 12, shift: false }, &items);
    assert_eq!(state.day_selection(&items, d1), DaySelection::Partial);
    // Partial: the day checkbox selects the rest instead of clearing.
    press(&mut state, SelectionEvent::DayTogglePressed { day: d1 }, &items);
    assert_eq!(state.day_selection(&items, d1), DaySelection::All);
    press(&mut state, SelectionEvent::DayTogglePressed { day: d1 }, &items);
    assert_eq!(state, SelectionState::None);
}

#[test]
fn clear_and_select_all_round_trip() {
    let items = items();
    let mut state = SelectionState::None;
    selection_step(&mut state, SelectionEvent::SelectAll, &items);
    assert_eq!(ids(&state), [10, 11, 12, 13, 14, 15]);
    assert!(state.all_selected(&items));
    assert_eq!(state.own_count(7), 4);
    assert_eq!(state.own_count(9), 2);
    selection_step(&mut state, SelectionEvent::ClearRequested, &items);
    assert_eq!(state, SelectionState::None);
    selection_step(&mut state, SelectionEvent::ClearRequested, &items);
    assert_eq!(state, SelectionState::None, "clear in None is a no-op");
}

#[test]
fn actions_emit_intents_with_owners_and_keep_the_selection() {
    let items = items();
    let mut state = SelectionState::None;
    press(
        &mut state,
        SelectionEvent::CheckboxPressed { id: 14, shift: false },
        &items,
    );
    press(&mut state, SelectionEvent::TilePressed { id: 10, shift: false }, &items);
    let fx = selection_step(&mut state, SelectionEvent::ActionMoveToTrash, &items);
    assert_eq!(
        fx,
        [SelectionEffect::MoveToTrash {
            files: vec![
                SelectionFile { id: 10, owner_id: 7 },
                SelectionFile { id: 14, owner_id: 9 },
            ],
        }]
    );
    assert_eq!(ids(&state), [10, 14], "the trash machine owns clearing, not the press");
    let fx = selection_step(&mut state, SelectionEvent::ActionArchive, &items);
    assert!(matches!(fx.as_slice(), [SelectionEffect::Archive { .. }]));
    let mut none = SelectionState::None;
    assert!(selection_step(&mut none, SelectionEvent::ActionMoveToTrash, &items).is_empty());
}

#[test]
fn items_changed_prunes_files_anchor_and_refreshes_owners() {
    let items = items();
    let mut state = SelectionState::None;
    press(
        &mut state,
        SelectionEvent::CheckboxPressed { id: 11, shift: false },
        &items,
    );
    press(&mut state, SelectionEvent::TilePressed { id: 14, shift: false }, &items);
    // 11 and the anchor (14) vanish; survivors keep timeline order.
    let fewer: Vec<Item> = items.iter().filter(|i| i.id != 11 && i.id != 14).copied().collect();
    selection_step(&mut state, SelectionEvent::ItemsChanged, &fewer);
    assert_eq!(state, SelectionState::None);

    press(
        &mut state,
        SelectionEvent::CheckboxPressed { id: 10, shift: false },
        &items,
    );
    let reowned: Vec<Item> = items
        .iter()
        .map(|i| if i.id == 10 { item(10, 42, i.day) } else { *i })
        .collect();
    selection_step(&mut state, SelectionEvent::ItemsChanged, &reowned);
    assert_eq!(state.files(), [SelectionFile { id: 10, owner_id: 42 }]);
}

#[test]
fn shift_range_over_30k_items_is_linear() {
    // Regression pin for the O(k^2) range toggle (review Major): selecting a
    // whole 30k library by one Shift-press must stay linear. The quadratic
    // version rescanned the growing selection per file (~seconds at 30k);
    // the budget below is coarse by design so CI timing cannot flake, while
    // still failing clearly on the quadratic path.
    let day = date(2026, 12, 1);
    let items: Vec<Item> = (0..30_000)
        .map(|i| Item {
            id: 30_000 - i,
            owner_id: 7,
            creation_time: 30_000 - i,
            day,
            kind: FileKind::Image,
        })
        .collect();
    let mut state = SelectionState::None;
    press(
        &mut state,
        SelectionEvent::CheckboxPressed {
            id: items[0].id,
            shift: false,
        },
        &items,
    );
    let started = std::time::Instant::now();
    press(
        &mut state,
        SelectionEvent::TilePressed {
            id: items[29_999].id,
            shift: true,
        },
        &items,
    );
    let elapsed = started.elapsed();
    assert_eq!(state.count(), 30_000);
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "30k range took {elapsed:?}"
    );
}

#[test]
fn unknown_ids_change_nothing() {
    let items = items();
    let mut state = SelectionState::None;
    selection_step(
        &mut state,
        SelectionEvent::CheckboxPressed { id: 999, shift: false },
        &items,
    );
    assert_eq!(state, SelectionState::None);
    press(
        &mut state,
        SelectionEvent::CheckboxPressed { id: 10, shift: false },
        &items,
    );
    selection_step(&mut state, SelectionEvent::TilePressed { id: 999, shift: true }, &items);
    assert_eq!(ids(&state), [10]);
}

#[test]
fn escape_and_ctrl_a_work_while_the_action_bar_has_focus() {
    // Regression pin (review Major): the shortcuts preview must live on the
    // gallery root, not the grid, or keys die once focus moves to the bar.
    let mut rt = runtime(init60);
    settle(&mut rt);
    let first = rt.state.model.items[0].id;
    click(&mut rt, &format!("tile-select-{first}"));
    assert_eq!(rt.state.model.selection.count(), 1);

    // Focus the bar (Archive staged an intent, selection unchanged).
    click(&mut rt, "gallery-selection-archive");
    let _ = rt.state.take_selection_intents();
    assert_eq!(rt.state.model.selection.count(), 1);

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
        "Ctrl+A from bar focus selects all"
    );

    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0);
    assert_eq!(
        rt.state.model.selection,
        SelectionState::None,
        "Escape from bar focus clears"
    );
}
