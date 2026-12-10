//! View tests: pure label/grid helpers, real-step screen drives, headless press paths and a
//! PNG dump harness. Scene builders live in [`crate::fixture`]; every state here is reached by
//! driving the real `step` functions with the attempts the effects minted — never by writing the
//! machines' outputs by hand (#142/#157).

use ente_sync::{LibraryVisibility, MutateReply};
use ente_ui::tokens::{Palette, space};
use rune::{App, AppSpec, Env};

use crate::ArchiveViewState;
use crate::archive::{ArchiveViewEffect, ArchiveViewEvent};
use crate::fixture::{self, NOW_MICROS, USER_ID};
use crate::machine::{FileOpsEffect, FileOpsEvent, SelectionFile, TrashViewEvent};
use crate::view::{
    ArchiveScreen, PageView, TrashScreen, archive_view, columns_for, days_left_label, tile_for, tile_row, trash_view,
};

const DAY: i64 = 24 * 60 * 60 * 1_000_000;

#[test]
fn days_left_uses_the_official_relative_units() {
    // `formattedDateRelative` (`i18n-date.ts:65`): the largest unit the elapsed time exceeds.
    assert_eq!(days_left_label(NOW_MICROS + 29 * DAY, NOW_MICROS), "in 29 days");
    assert_eq!(days_left_label(NOW_MICROS + 2 * DAY, NOW_MICROS), "in 2 days");
    assert_eq!(
        days_left_label(NOW_MICROS + 23 * 60 * 60 * 1_000_000, NOW_MICROS),
        "in 23 hours"
    );
    assert_eq!(
        days_left_label(NOW_MICROS + 60 * 60 * 1_000_000, NOW_MICROS),
        "in 60 minutes"
    );
    assert_eq!(
        days_left_label(NOW_MICROS + 59 * 1_000_000, NOW_MICROS),
        "in 59 seconds"
    );
    assert_eq!(days_left_label(NOW_MICROS, NOW_MICROS), "in 0 seconds");
    assert_eq!(days_left_label(NOW_MICROS - 3 * DAY, NOW_MICROS), "3 days ago");
    assert_eq!(
        days_left_label(NOW_MICROS - 2 * 60 * 60 * 1_000_000, NOW_MICROS),
        "2 hours ago"
    );
    // Singular units read naturally.
    assert_eq!(
        days_left_label(NOW_MICROS + 8 * DAY, NOW_MICROS + 7 * DAY),
        "in 24 hours"
    );
    assert_eq!(days_left_label(NOW_MICROS - 1_000_000, NOW_MICROS), "1 second ago");
    // Official rounds (`Math.round`), it does not floor: 29.5 days reads `in 30 days`,
    // and 36 hours reads `in 2 days` (1.5 rounds up).
    assert_eq!(
        days_left_label(NOW_MICROS + 29 * DAY + 12 * 60 * 60 * 1_000_000, NOW_MICROS),
        "in 30 days"
    );
    assert_eq!(
        days_left_label(NOW_MICROS + 36 * 60 * 60 * 1_000_000, NOW_MICROS),
        "in 2 days"
    );
}

#[test]
fn grid_metrics_stay_positive_and_widen_with_width() {
    assert_eq!(columns_for(0.0), 4);
    assert_eq!(columns_for(1170.0), 6);
    assert!(columns_for(2000.0) > columns_for(1170.0));
    let tile = tile_for(1170.0, columns_for(1170.0));
    assert!(tile > 100.0, "tiles stay usable at the snapshot width, got {tile}");
    assert_eq!(tile_row(tile), tile + 4.0);
}

#[test]
fn trash_screen_drives_the_real_load_more_chain() {
    // Drive the chain here instead of through the fixture so the stale reply replays a
    // genuinely issued older attempt, not a made-up one: the first page's attempt must be
    // ignored once the continuation is in flight.
    let mut screen = TrashScreen::new(USER_ID, NOW_MICROS);
    screen.resized(1170.0);
    let first = match screen.update_view(TrashViewEvent::LoadRequested).as_slice() {
        [crate::machine::TrashViewEffect::LoadTrashPage { attempt, .. }] => *attempt,
        other => panic!("first load must emit one page load, got {other:?}"),
    };
    let items = || vec![fixture_item(1), fixture_item(2)];
    screen.update_view(TrashViewEvent::PageLoaded {
        attempt: first,
        trash_cursor: 4242,
        items: items(),
        total: 4,
        next_offset: Some(2),
    });
    assert!(matches!(screen.view, crate::machine::TrashViewState::Ready { .. }));
    let more = match screen.update_view(TrashViewEvent::LoadMoreRequested).as_slice() {
        [crate::machine::TrashViewEffect::LoadTrashPage { attempt, .. }] => *attempt,
        other => panic!("load more must emit one page load, got {other:?}"),
    };
    assert!(matches!(
        screen.view,
        crate::machine::TrashViewState::LoadingMore { .. }
    ));
    let version = screen.rows_version;
    let before = screen.view.items().len();
    // The genuinely-issued first-page attempt arrives late: it changes nothing.
    screen.update_view(TrashViewEvent::PageLoaded {
        attempt: first,
        trash_cursor: 1,
        items: vec![],
        total: 99,
        next_offset: None,
    });
    assert!(matches!(
        screen.view,
        crate::machine::TrashViewState::LoadingMore { .. }
    ));
    assert_eq!(screen.view.items().len(), before);
    assert_eq!(screen.rows_version, version, "a stale page must not touch the rows");
    screen.update_view(TrashViewEvent::PageLoaded {
        attempt: more,
        trash_cursor: 4242,
        items: vec![fixture_item(100)],
        total: 4,
        next_offset: None,
    });
    assert!(matches!(screen.view, crate::machine::TrashViewState::Ready { .. }));
    assert_eq!(screen.view.items().len(), before + 1);
    assert!(screen.rows_version > version, "an appended page rebuilds the rows");
}

#[test]
fn thumbs_drop_ids_that_leave_the_list() {
    let mut screen = fixture::trash_scene("trash");
    assert!(!screen.view.items().is_empty());
    assert!(screen.thumb_count() > 0, "fixtures bind thumbs per tile");
    // A refresh that drops every id prunes every thumb with it.
    let attempt = match screen.update_view(TrashViewEvent::LoadRequested).as_slice() {
        [crate::machine::TrashViewEffect::LoadTrashPage { attempt, .. }] => *attempt,
        other => panic!("refresh must emit one page load, got {other:?}"),
    };
    screen.update_view(TrashViewEvent::PageLoaded {
        attempt,
        trash_cursor: 4242,
        items: vec![],
        total: 0,
        next_offset: None,
    });
    assert_eq!(screen.thumb_count(), 0, "unlisted ids lose their thumbs");
}

#[test]
fn empty_continuation_page_keeps_the_skeleton_not_the_empty_state() {
    // First page empty with a continuation: the step auto-loads the next page, and
    // the viewport keeps the skeleton while nothing readable has arrived yet. The
    // screen is driven inside the harness init, so the first frame commits it.
    let spec = AppSpec::new(
        "Trash Test",
        space::WINDOW,
        || {
            let mut screen = TrashScreen::new(USER_ID, NOW_MICROS);
            screen.resized(1170.0);
            let first = match screen.update_view(TrashViewEvent::LoadRequested).as_slice() {
                [crate::machine::TrashViewEffect::LoadTrashPage { attempt, .. }] => *attempt,
                other => panic!("first load must emit one page load, got {other:?}"),
            };
            let effects = screen.update_view(TrashViewEvent::PageLoaded {
                attempt: first,
                trash_cursor: 4242,
                items: vec![],
                total: 9,
                next_offset: Some(40),
            });
            assert_eq!(
                effects,
                vec![crate::machine::TrashViewEffect::LoadTrashPage {
                    attempt: first + 1,
                    offset: 40
                }],
                "the empty continuation page must request the next page at once"
            );
            TrashHarness { screen }
        },
        |h, cx| {
            let p = Palette::for_dark(cx.system_dark());
            trash_view(
                &h.screen,
                &p,
                |h: &TrashHarness| &h.screen,
                |h: &mut TrashHarness| &mut h.screen,
            )
        },
    );
    let mut rt = App::new(spec).headless_runtime(
        space::WINDOW,
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.frame(2.0 / 60.0);
    assert!(matches!(
        rt.state.screen.view,
        crate::machine::TrashViewState::LoadingMore { .. }
    ));
    assert!(
        rt.find("trash-loading").is_some(),
        "settling empty page shows the skeleton"
    );
    assert!(
        rt.find("trash-empty-state").is_none(),
        "settling empty page is not the duck state"
    );
}

#[test]
fn thumbnail_admission_is_bounded_in_entries_and_bytes() {
    use crate::widgets::{THUMB_MAX_BYTES, THUMB_MAX_ENTRIES};

    fn px(width: u32, height: u32) -> rune::Pixels {
        let pixels = rune::Pixels::new();
        pixels.set(width, height, vec![0u8; (width * height * 4) as usize]);
        pixels
    }

    // Entry bound: tiny decodes still stop at the cap, oldest evicted first.
    let mut screen = TrashScreen::new(USER_ID, NOW_MICROS);
    for id in 1..=(THUMB_MAX_ENTRIES as i64 + 5) {
        screen.set_thumb(id, px(1, 1));
    }
    assert_eq!(
        screen.thumb_count(),
        THUMB_MAX_ENTRIES,
        "entries stop at the admission cap"
    );

    // Byte bound: fifty-million-byte budget admits twelve 4 MB decodes, not thirteen.
    let mut screen = TrashScreen::new(USER_ID, NOW_MICROS);
    for id in 1..=13 {
        screen.set_thumb(id, px(1000, 1000));
    }
    assert!(
        screen.thumb_bytes() <= THUMB_MAX_BYTES,
        "decoded bytes {} exceed the budget {THUMB_MAX_BYTES}",
        screen.thumb_bytes()
    );
    assert_eq!(screen.thumb_count(), 12, "the thirteenth decode evicts the oldest");

    // A single decode over the whole budget is never retained.
    screen.set_thumb(99, px(4000, 4000));
    assert_eq!(screen.thumb_count(), 12, "an oversize decode is refused at admission");
    assert!(screen.thumb_bytes() <= THUMB_MAX_BYTES);
}

#[test]
fn rows_version_ignores_dialogs_and_selection() {
    let mut screen = fixture::trash_scene("trash");
    let version = screen.rows_version;
    // Selection is content, not rows: toggling must not remount the list (#159/#163).
    screen.toggle_selection(SelectionFile {
        id: 1,
        owner_id: USER_ID,
    });
    screen.toggle_selection(SelectionFile {
        id: 2,
        owner_id: USER_ID,
    });
    assert_eq!(screen.rows_version, version);
    // So are dialogs: opening and dismissing Empty trash keeps the anchor.
    screen.update_view(TrashViewEvent::EmptyTrashRequested);
    assert!(matches!(
        screen.view,
        crate::machine::TrashViewState::ConfirmingEmpty { .. }
    ));
    assert_eq!(screen.rows_version, version);
    screen.update_view(TrashViewEvent::EmptyDismissed);
    assert_eq!(screen.rows_version, version);
    // Resizing to the same width changes nothing either.
    assert!(!screen.resized(1170.0));
    assert_eq!(screen.rows_version, version);
}

#[test]
fn archive_screen_drives_the_real_retry_chain() {
    let mut screen = fixture::archive_scene("archive-failed");
    let version = screen.rows_version;
    let fx = screen.update_view(ArchiveViewEvent::RetryRequested);
    assert!(matches!(screen.view, ArchiveViewState::Loading { .. }));
    let attempt = match fx.as_slice() {
        [ArchiveViewEffect::LoadArchivePage { attempt, .. }] => *attempt,
        other => panic!("retry must emit one page load, got {other:?}"),
    };
    screen.update_view(ArchiveViewEvent::PageFailed { attempt });
    assert!(matches!(screen.view, ArchiveViewState::Failed { .. }));
    assert_eq!(screen.rows_version, version, "a failed reload carries no rows");
}

fn fixture_item(id: i64) -> ente_sync::TrashItem {
    ente_sync::TrashItem {
        id,
        owner_id: USER_ID,
        title: format!("photo-{id}.jpg"),
        kind: ente_sync::FileKind::Image,
        creation_time: None,
        modification_time: None,
        width: None,
        height: None,
        collection: 11,
        delete_by: NOW_MICROS + DAY,
    }
}

// ---------------------------------------------------------------------------
// Headless rendering: production press paths over the real steps.
// ---------------------------------------------------------------------------

struct TrashHarness {
    screen: TrashScreen,
}

struct ArchiveHarness {
    screen: ArchiveScreen,
}

fn trash_rt(name: &str) -> rune::Runtime<TrashHarness> {
    let spec = AppSpec::new(
        "Trash Test",
        space::WINDOW,
        || TrashHarness {
            screen: fixture::trash_scene("trash"),
        },
        |h, cx| {
            let p = Palette::for_dark(cx.system_dark());
            trash_view(
                &h.screen,
                &p,
                |h: &TrashHarness| &h.screen,
                |h: &mut TrashHarness| &mut h.screen,
            )
        },
    );
    let mut rt = App::new(spec).headless_runtime(
        space::WINDOW,
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.state.screen = fixture::trash_scene(name);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.frame(2.0 / 60.0);
    rt
}

fn archive_rt(name: &str) -> rune::Runtime<ArchiveHarness> {
    let spec = AppSpec::new(
        "Archive Test",
        space::WINDOW,
        || ArchiveHarness {
            screen: fixture::archive_scene("archive"),
        },
        |h, cx| {
            let p = Palette::for_dark(cx.system_dark());
            archive_view(
                &h.screen,
                &p,
                |h: &ArchiveHarness| &h.screen,
                |h: &mut ArchiveHarness| &mut h.screen,
            )
        },
    );
    let mut rt = App::new(spec).headless_runtime(
        space::WINDOW,
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.state.screen = fixture::archive_scene(name);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.frame(2.0 / 60.0);
    rt
}

fn texts(rt: &rune::Runtime<TrashHarness>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|e| e.text).collect()
}

fn press(rt: &mut rune::Runtime<TrashHarness>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} should be on screen"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
}

#[test]
fn every_trash_scene_renders_its_chrome() {
    for name in fixture::SCENES_TRASH {
        let rt = trash_rt(name);
        assert!(rt.find("trash-root").is_some(), "{name} mounts the screen");
        assert!(
            rt.find("trash-viewport").is_some(),
            "{name} keeps the scroll viewport mounted"
        );
        match *name {
            "trash" => {
                for id in [1, 2, 12] {
                    assert!(rt.find(&format!("trash-tile-{id}")).is_some(), "{name} shows tile {id}");
                    assert!(
                        rt.find(&format!("trash-days-{id}")).is_some(),
                        "{name} overlays the days-left label on tile {id}"
                    );
                }
                assert!(
                    rt.find("trash-empty").is_some(),
                    "{name} offers Empty trash while non-empty"
                );
            }
            "trash-selected" => {
                assert!(rt.find("trash-selected").is_some(), "{name} shows the selection bar");
                assert!(
                    rt.find("trash-tile-9").is_some(),
                    "{name} shows the other-owned selected tile, not just its count"
                );
                assert!(rt.find("trash-restore").is_some(), "{name} offers Restore");
                assert!(rt.find("trash-delete").is_some(), "{name} offers Delete permanently");
                assert!(
                    rt.find("trash-empty").is_none(),
                    "selection hides the Empty trash button"
                );
            }
            "trash-confirm-empty" => {
                assert!(
                    rt.find("trash-empty-confirm-panel").is_some(),
                    "{name} asks before emptying"
                );
            }
            "trash-restore" => {
                assert!(
                    rt.find("ops-destinations-panel").is_some(),
                    "{name} opens the album selector"
                );
            }
            "trash-op-failed" => {
                assert!(rt.find("ops-failed-panel").is_some(), "{name} explains the failed op");
            }
            "trash-loading" => {
                assert!(rt.find("trash-loading").is_some(), "{name} shows the skeleton");
            }
            "trash-failed" | "trash-empty-failed" => {
                assert!(rt.find("trash-error").is_some(), "{name} offers the retry");
                assert!(rt.find("trash-retry").is_some(), "{name} offers the retry button");
                if *name == "trash-failed" {
                    assert!(
                        rt.find("trash-empty-state").is_none(),
                        "a failed first load is an error, not an empty library"
                    );
                }
            }
            "trash-empty" => {
                assert!(rt.find("trash-empty-state").is_some(), "{name} shows the empty state");
                assert!(
                    rt.find("trash-empty").is_none(),
                    "an empty trash offers no Empty trash button"
                );
            }
            _ => {}
        }
    }
}

#[test]
fn trash_days_labels_come_from_delete_by() {
    let rt = trash_rt("trash");
    let body = texts(&rt).join("\n");
    // Scene ids carry `NOW + id days`: tile 12 reads `in 12 days`, tile 1 `in 24 hours`.
    assert!(
        body.contains("in 12 days"),
        "tile 12 labels its delete_by, got:\n{body}"
    );
    assert!(
        body.contains("in 24 hours"),
        "tile 1 labels its delete_by, got:\n{body}"
    );
    assert!(!body.contains("in 1 days"), "units never read as bare counts");
}

fn archive_texts(rt: &rune::Runtime<ArchiveHarness>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|e| e.text).collect()
}

fn archive_press(rt: &mut rune::Runtime<ArchiveHarness>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} should be on screen"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
}

#[test]
fn every_archive_scene_renders_its_chrome() {
    for name in fixture::SCENES_ARCHIVE {
        let rt = archive_rt(name);
        assert!(rt.find("archive-root").is_some(), "{name} mounts the screen");
        assert!(
            rt.find("archive-viewport").is_some(),
            "{name} keeps the scroll viewport mounted"
        );
        assert!(rt.find("archive-empty").is_none(), "{name} never offers Empty trash");
        match *name {
            "archive" => {
                for id in [1, 8] {
                    assert!(
                        rt.find(&format!("archive-tile-{id}")).is_some(),
                        "{name} shows tile {id}"
                    );
                }
            }
            "archive-selected" => {
                assert!(rt.find("archive-selected").is_some(), "{name} shows the selection bar");
                assert!(
                    rt.find("archive-tile-9").is_some(),
                    "{name} shows the other-owned selected tile, not just its count"
                );
                assert!(rt.find("archive-unarchive").is_some(), "{name} offers Unarchive");
                let body = archive_texts(&rt).join("\n");
                assert!(
                    body.contains("3 selected (2 yours)"),
                    "the bar counts both, got:\n{body}"
                );
            }
            "archive-pending" => {
                assert!(rt.find("archive-busy").is_some(), "{name} marks the pending op");
            }
            "archive-loading" => {
                assert!(rt.find("archive-loading").is_some(), "{name} shows the skeleton");
            }
            "archive-failed" => {
                assert!(rt.find("archive-error").is_some(), "{name} offers the retry");
                assert!(rt.find("archive-retry").is_some(), "{name} offers the retry button");
                assert!(
                    rt.find("archive-empty-state").is_none(),
                    "a failed first load is an error, not an empty library"
                );
            }
            "archive-empty" => {
                assert!(rt.find("archive-empty-state").is_some(), "{name} shows the empty state");
            }
            _ => {}
        }
    }
}

#[test]
fn archive_retry_button_reloads_through_presses() {
    let mut rt = archive_rt("archive-failed");
    archive_press(&mut rt, "archive-retry");
    assert!(matches!(rt.state.screen.view, ArchiveViewState::Loading { .. }));
}

#[test]
fn trash_empty_button_asks_then_dismisses_through_presses() {
    let mut rt = trash_rt("trash");
    press(&mut rt, "trash-empty");
    assert!(
        matches!(
            rt.state.screen.view,
            crate::machine::TrashViewState::ConfirmingEmpty { .. }
        ),
        "the Empty trash button drives the real step"
    );
    assert!(rt.find("trash-empty-confirm-panel").is_some());
    press(&mut rt, "trash-empty-confirm-cancel");
    assert!(matches!(
        rt.state.screen.view,
        crate::machine::TrashViewState::Ready { .. }
    ));
    assert!(rt.find("trash-empty-confirm-panel").is_none());
}

#[test]
fn trash_tile_press_selects_then_restore_dispatches_owned_only() {
    let mut rt = trash_rt("trash");
    press(&mut rt, "trash-tile-1");
    press(&mut rt, "trash-tile-2");
    assert_eq!(rt.state.screen.selection.len(), 2);
    assert!(rt.find("trash-selected").is_some());
    let body = texts(&rt).join("\n");
    assert!(
        body.contains("2 selected"),
        "the bar counts the selection, got:\n{body}"
    );
    press(&mut rt, "trash-restore");
    assert!(
        matches!(
            rt.state.screen.ops,
            crate::machine::FileOpsState::ChoosingDestination { .. }
        ),
        "Restore opens the destination selector with no dialog"
    );
    press(&mut rt, "ops-dest-21");
    let (files, attempt) = match rt.state.screen.outbox_ops.as_slice() {
        [
            FileOpsEffect::Restore {
                collection,
                files,
                attempt,
                ..
            },
        ] => {
            assert_eq!(*collection, 21);
            (files.clone(), *attempt)
        }
        other => panic!("choosing a destination restores there, got {other:?}"),
    };
    assert_eq!(files, vec![1, 2]);
    // Answering the live attempt returns the machine to Idle; the host then clears the selection.
    rt.state
        .screen
        .update_ops(FileOpsEvent::EngineReply(MutateReply::Restored {
            attempt,
            collection: 21,
        }));
    assert!(matches!(rt.state.screen.ops, crate::machine::FileOpsState::Idle { .. }));
    rt.state.screen.clear_selection();
    assert!(
        rt.state.screen.selection.is_empty(),
        "the host clears the selection on Idle"
    );
}

#[test]
fn archive_unarchive_selection_sends_owned_only() {
    let mut rt = archive_rt("archive-selected");
    assert!(rt.find("archive-unarchive").is_some());
    let (x, y) = rt.find("archive-unarchive").expect("unarchive offers");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(3.0 / 60.0);
    let (files, attempt) = match rt.state.screen.outbox_ops.as_slice() {
        [
            FileOpsEffect::SetFileVisibility {
                files,
                visibility,
                attempt,
            },
        ] => {
            assert_eq!(*visibility, LibraryVisibility::Visible);
            (files.clone(), *attempt)
        }
        other => panic!("Unarchive sets Visible at once, got {other:?}"),
    };
    // The mixed-owner selection (1, 3 owned, 9 unowned) dispatches owned ids only.
    assert_eq!(files, vec![1, 3]);
    rt.state
        .screen
        .update_ops(FileOpsEvent::EngineReply(MutateReply::FileVisibilitySet { attempt }));
    assert!(matches!(rt.state.screen.ops, crate::machine::FileOpsState::Idle { .. }));
}

#[test]
fn restore_selector_lists_many_destinations() {
    fn init() -> TrashHarness {
        let mut screen = fixture::trash_scene("trash-restore");
        screen.destinations = (1..=80)
            .map(|id| crate::view::Destination {
                id,
                name: format!("Album {id}"),
            })
            .collect();
        TrashHarness { screen }
    }
    let spec = AppSpec::new("Trash Destinations Test", space::WINDOW, init, |h, cx| {
        let p = Palette::for_dark(cx.system_dark());
        trash_view(
            &h.screen,
            &p,
            |h: &TrashHarness| &h.screen,
            |h: &mut TrashHarness| &mut h.screen,
        )
    });
    let mut rt = App::new(spec).headless_runtime(
        space::WINDOW,
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.frame(2.0 / 60.0);
    let found: Vec<i64> = (1..=80)
        .filter(|id| rt.find(&format!("ops-dest-{id}")).is_some())
        .collect();
    assert_eq!(found.len(), 80, "every album stays reachable in the restore selector");
    assert!(
        rt.find("ops-dest-80").is_some(),
        "every album stays reachable in the restore selector"
    );
}

#[test]
fn scroll_anchor_survives_empty_trash_dialog() {
    // Sixty tiles need a real scroll; a remount on dialog open would snap back to the top.
    const IDS: [i64; 60] = {
        let mut ids = [0; 60];
        let mut i = 0;
        while i < 60 {
            ids[i] = (i + 1) as i64;
            i += 1;
        }
        ids
    };
    let spec = AppSpec::new(
        "Trash Scroll Test",
        space::WINDOW,
        || TrashHarness {
            screen: fixture::trash_ready(&IDS),
        },
        |h, cx| {
            let p = Palette::for_dark(cx.system_dark());
            trash_view(
                &h.screen,
                &p,
                |h: &TrashHarness| &h.screen,
                |h: &mut TrashHarness| &mut h.screen,
            )
        },
    );
    let mut rt = App::new(spec).headless_runtime(
        space::WINDOW,
        Env {
            system_dark: true,
            scale: 1.0,
        },
    );
    // Deterministic scrolling: disable wheel-glide easing so no momentum state survives
    // the scroll to disturb later commits (a stuck glide re-resolves the offset on commit).
    rt.set_wheel_glide(false);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.frame(2.0 / 60.0);
    let (_, rows_top) = rt.find("trash-rows").expect("rows show");
    // Scroll mid-list, not to the end: overshooting the end parks overscroll that a later
    // commit clamps, which would move the anchor for harness reasons, not view ones.
    for _ in 0..2 {
        rt.wheel(500.0, 300.0, -300.0);
        rt.frame(1.0 / 60.0);
    }
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }
    let (_, rows_scrolled) = rt.find("trash-rows").expect("rows show after the wheel");
    assert!(
        rows_top - rows_scrolled > 100.0,
        "the wheel scrolled the grid: {rows_top} -> {rows_scrolled}"
    );
    // A selection commit while scrolled must not move the list either: toggle a mounted
    // tile on and back off, asserting stability at each step.
    let probe_id = (1..=60)
        .find(|id| rt.find(&format!("trash-tile-{id}")).is_some())
        .expect("a tile stays mounted after the wheel");
    press(&mut rt, &format!("trash-tile-{probe_id}"));
    let (_, rows_after_select) = rt.find("trash-rows").expect("rows show after select");
    assert!(
        (rows_scrolled - rows_after_select).abs() <= 1.0,
        "selecting must not move the scrolled list: {rows_scrolled} -> {rows_after_select} (#163)"
    );
    press(&mut rt, &format!("trash-tile-{probe_id}"));
    let (_, rows_settled) = rt.find("trash-rows").expect("rows show after deselect");
    assert!(
        (rows_scrolled - rows_settled).abs() <= 1.0,
        "deselecting must not move the scrolled list: {rows_scrolled} -> {rows_settled} (#163)"
    );
    let anchors: Vec<(i64, f32)> = (1..=60)
        .filter_map(|id| rt.find(&format!("trash-tile-{id}")).map(|(_, y)| (id, y)))
        .take(3)
        .collect();
    assert!(!anchors.is_empty(), "tiles stay mounted after the wheel");
    press(&mut rt, "trash-empty");
    assert!(
        rt.find("trash-empty-confirm-panel").is_some(),
        "empty opens the confirm dialog"
    );
    press(&mut rt, "trash-empty-confirm-cancel");
    assert!(
        rt.find("trash-empty-confirm-panel").is_none(),
        "cancel dismisses the dialog"
    );
    let (_, rows_after) = rt.find("trash-rows").expect("rows still show");
    assert!(
        (rows_settled - rows_after).abs() <= 1.0,
        "the dialog must not move the scrolled list: {rows_settled} -> {rows_after} (#163)"
    );
    let mut common = 0;
    for (id, y0) in &anchors {
        if let Some((_, y1)) = rt.find(&format!("trash-tile-{id}")) {
            common += 1;
            assert!((y0 - y1).abs() <= 1.0, "tile {id} stays put: {y0} -> {y1} (#163)");
        }
    }
    assert!(common > 0, "an anchor tile stays mounted across the dialog");
}

// ---------------------------------------------------------------------------
// PNG dump: one headless `--snap` run per scene, for manual review. Ignored by
// default; run with `cargo test -p ente-feature-trash -- --ignored dump_scene_pngs`.
// ---------------------------------------------------------------------------

static NEXT_DUMP: std::sync::Mutex<Option<(bool, &'static str)>> = std::sync::Mutex::new(None);

struct DumpHarness {
    trash: TrashScreen,
    archive: ArchiveScreen,
    is_trash: bool,
}

fn dump_init() -> DumpHarness {
    let next = NEXT_DUMP.lock().ok().and_then(|mut slot| slot.take());
    let (is_trash, name) = next.unwrap_or((true, "trash"));
    if is_trash {
        DumpHarness {
            trash: fixture::trash_scene(name),
            archive: fixture::archive_scene("archive"),
            is_trash,
        }
    } else {
        DumpHarness {
            trash: fixture::trash_scene("trash"),
            archive: fixture::archive_scene(name),
            is_trash,
        }
    }
}

fn dump_view(h: &DumpHarness, cx: &mut rune::Cx<DumpHarness>) -> rune::El {
    let p = Palette::for_dark(cx.system_dark());
    if h.is_trash {
        trash_view(
            &h.trash,
            &p,
            |h: &DumpHarness| &h.trash,
            |h: &mut DumpHarness| &mut h.trash,
        )
    } else {
        archive_view(
            &h.archive,
            &p,
            |h: &DumpHarness| &h.archive,
            |h: &mut DumpHarness| &mut h.archive,
        )
    }
}

#[test]
#[ignore = "renders scene PNGs under /tmp/ente-trash-scenes for manual review"]
fn dump_scene_pngs() {
    let dir = std::path::PathBuf::from("/tmp/ente-trash-scenes");
    let _ = std::fs::create_dir_all(&dir);
    // A light pass over the four scenes a reviewer compares across appearances.
    let lights = ["trash", "trash-selected", "archive", "trash-empty"];
    for (name, is_trash) in fixture::all_scenes() {
        if let Ok(mut slot) = NEXT_DUMP.lock() {
            *slot = Some((is_trash, name));
        }
        let spec = AppSpec::new("Trash scenes", space::WINDOW, dump_init, dump_view);
        let out = dir.join(format!("{name}.png"));
        rune::tooling::headless(
            App::new(spec),
            rune::tooling::Args::parse_from(vec![
                "dump".to_owned(),
                "--snap".to_owned(),
                out.to_string_lossy().into_owned(),
            ]),
        );
        assert!(out.exists(), "snap wrote {out:?}");
    }
    for name in lights {
        let is_trash = !name.starts_with("archive");
        if let Ok(mut slot) = NEXT_DUMP.lock() {
            *slot = Some((is_trash, name));
        }
        let spec = AppSpec::new("Trash scenes", space::WINDOW, dump_init, dump_view);
        let out = dir.join(format!("{name}-light.png"));
        rune::tooling::headless(
            App::new(spec),
            rune::tooling::Args::parse_from(vec![
                "dump".to_owned(),
                "--snap".to_owned(),
                out.to_string_lossy().into_owned(),
                "--theme".to_owned(),
                "light".to_owned(),
            ]),
        );
        assert!(out.exists(), "snap wrote {out:?}");
    }
}
