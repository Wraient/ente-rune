//! Offline Trash/Archive scenes: fixture pages and selections enter through the real
//! [`crate::step`] transitions; no direct state writes, workers, files, network or credentials.
//! Thumbnails are synthetic pixels by item id (`ente_media::synthetic`), bound as [`rune::Pixels`].
//! T4 registers these builders as `--scene`s; [`SCENES`] lists every name.
//!
//! Owners are nonzero throughout, including one mixed-owner selection (`mixed_owner_selection`
//! pins the same filtering as `mixed_owner_selection_sends_only_owned_files` in `machine_tests`).

#![forbid(unsafe_code)]

use ente_media::synthetic;
use ente_store::File as StoreFile;
use ente_sync::{FileKind as SyncFileKind, MutateFailure, MutateRefusal, MutateReply, TrashItem};
use rune::Pixels;

use crate::archive::{ArchiveViewEffect, ArchiveViewEvent};
use crate::machine::{FileOpsEvent, SelectionFile, TrashViewEffect, TrashViewEvent};
use crate::view::{ArchiveScreen, TrashScreen};

/// The signed-in user of every scene: nonzero, matching `machine_tests::ME`.
pub const USER_ID: i64 = 7;

/// Somebody else's file for the mixed-owner selection.
pub const OTHER_ID: i64 = 99;

/// The fixed "now" of every scene (epoch microseconds), so `days_left` labels never drift.
pub const NOW_MICROS: i64 = 1_765_000_000_000_000;

/// One day in microseconds: the `delete_by` step between fixture tiles.
pub const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;

pub const SCENES_TRASH: &[&str] = &[
    "trash",
    "trash-selected",
    "trash-confirm-empty",
    "trash-emptying",
    "trash-empty-failed",
    "trash-confirm-delete",
    "trash-restore",
    "trash-op-failed",
    "trash-loading",
    "trash-loading-more",
    "trash-failed",
    "trash-empty",
];

pub const SCENES_ARCHIVE: &[&str] = &[
    "archive",
    "archive-selected",
    "archive-pending",
    "archive-loading",
    "archive-failed",
    "archive-empty",
];

fn trash_item(id: i64, owner_id: i64, delete_by: i64) -> TrashItem {
    TrashItem {
        id,
        owner_id,
        title: format!("photo-{id}.jpg"),
        kind: match id % 4 {
            1 => SyncFileKind::Video,
            3 => SyncFileKind::Live,
            _ => SyncFileKind::Image,
        },
        creation_time: Some(1_700_000_000_000_000 - id * 1_000_000),
        modification_time: None,
        width: Some(4000),
        height: Some(3000),
        collection: 11,
        delete_by,
    }
}

fn archive_item(id: i64, owner_id: i64) -> StoreFile {
    StoreFile {
        id,
        owner_id,
        title: format!("photo-{id}.jpg"),
        creation_time: 1_700_000_000_000_000 - id * 1_000_000,
        kind: match id % 4 {
            1 => "video".into(),
            3 => "livephoto".into(),
            _ => "image".into(),
        },
        width: Some(4000),
        height: Some(3000),
        visibility: "archived".into(),
    }
}

/// Deterministic synthetic pixels for one tile: the RGB gradient expanded to RGBA.
fn thumb_pixels(id: i64) -> Pixels {
    let rgb = synthetic::rgb(id as u64);
    let mut rgba = Vec::with_capacity(rgb.len() / 3 * 4);
    let (cells, _) = rgb.as_chunks::<3>();
    for [r, g, b] in cells {
        rgba.extend_from_slice(&[*r, *g, *b, 255]);
    }
    let out = Pixels::new();
    out.set(synthetic::SIDE, synthetic::SIDE, rgba);
    out
}

/// Drives one trash page load through the real step and returns the live attempt.
fn load_trash(screen: &mut TrashScreen, items: Vec<TrashItem>, next_offset: Option<usize>) -> u64 {
    let effects = screen.update_view(TrashViewEvent::LoadRequested);
    let attempt = match effects.as_slice() {
        [TrashViewEffect::LoadTrashPage { attempt, .. }] => *attempt,
        other => panic!("first load must emit one page load, got {other:?}"),
    };
    let total = items.len() as u64;
    screen.update_view(TrashViewEvent::PageLoaded {
        attempt,
        trash_cursor: 4242,
        items,
        total,
        next_offset,
    });
    attempt
}

/// Drives one archive page load through the real step and returns the live attempt.
fn load_archive(screen: &mut ArchiveScreen, items: Vec<StoreFile>, next_offset: Option<usize>) -> u64 {
    let effects = screen.update_view(ArchiveViewEvent::LoadRequested);
    let attempt = match effects.as_slice() {
        [ArchiveViewEffect::LoadArchivePage { attempt, .. }] => *attempt,
        other => panic!("first load must emit one page load, got {other:?}"),
    };
    let total = items.len() as u64;
    screen.update_view(ArchiveViewEvent::PageLoaded {
        attempt,
        items,
        total,
        next_offset,
    });
    attempt
}

/// Sixty tiles need a real scroll; a remount on dialog open would snap back to the top (#163).
pub(crate) fn trash_ready(ids: &[i64]) -> TrashScreen {
    let specs: Vec<(i64, i64)> = ids.iter().map(|id| (*id, USER_ID)).collect();
    trash_ready_owned(&specs)
}

/// As [`trash_ready`], with per-item owners for the mixed-owner selection scenes: the
/// other-owned tile must be in the page, or the bar counts a selected file with no tile.
fn trash_ready_owned(specs: &[(i64, i64)]) -> TrashScreen {
    let mut screen = TrashScreen::new(USER_ID, NOW_MICROS);
    screen.destinations = vec![
        crate::view::Destination {
            id: 21,
            name: "Camera".into(),
        },
        crate::view::Destination {
            id: 22,
            name: "Family".into(),
        },
    ];
    let items: Vec<TrashItem> = specs
        .iter()
        .map(|(id, owner)| trash_item(*id, *owner, NOW_MICROS + *id * DAY_MICROS))
        .collect();
    load_trash(&mut screen, items.clone(), None);
    // Thumbs bind after the page lands: `update_view` drops thumbs whose items left the list.
    for item in &items {
        screen.set_thumb(item.id, thumb_pixels(item.id));
    }
    // The headless frame measures the real window; fix the grid for pure unit tests too.
    screen.resized(1170.0);
    screen
}

fn archive_ready(ids: &[i64]) -> ArchiveScreen {
    let specs: Vec<(i64, i64)> = ids.iter().map(|id| (*id, USER_ID)).collect();
    archive_ready_owned(&specs)
}

/// As [`archive_ready`], with per-item owners for the mixed-owner selection scene.
fn archive_ready_owned(specs: &[(i64, i64)]) -> ArchiveScreen {
    let mut screen = ArchiveScreen::new(USER_ID, NOW_MICROS);
    screen.destinations = vec![crate::view::Destination {
        id: 21,
        name: "Camera".into(),
    }];
    let items: Vec<StoreFile> = specs
        .iter()
        .map(|(id, owner)| archive_item(*id, *owner))
        .collect();
    load_archive(&mut screen, items.clone(), None);
    // Thumbs bind after the page lands: `update_view` drops thumbs whose items left the list.
    for item in &items {
        screen.set_thumb(item.id, thumb_pixels(item.id));
    }
    screen.resized(1170.0);
    screen
}

fn select(screen: &mut TrashScreen, ids: &[i64], owner: i64) {
    for id in ids {
        screen.toggle_selection(SelectionFile {
            id: *id,
            owner_id: owner,
        });
    }
}

/// The named trash scene: pages and selections enter through the real step; attempts in reply
/// events are the ones the effects minted.
pub fn trash_scene(name: &str) -> TrashScreen {
    match name {
        "trash" => trash_ready(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]),
        "trash-selected" => {
            let mut screen = trash_ready_owned(&[
                (1, USER_ID),
                (2, USER_ID),
                (3, USER_ID),
                (4, USER_ID),
                (5, USER_ID),
                (6, USER_ID),
                (9, OTHER_ID),
            ]);
            // Mixed owners: the machine dispatches owned ids only; the bar shows both counts.
            select(&mut screen, &[1, 2], USER_ID);
            select(&mut screen, &[9], OTHER_ID);
            screen
        }
        "trash-confirm-empty" => {
            let mut screen = trash_ready(&[1, 2, 3]);
            screen.update_view(TrashViewEvent::EmptyTrashRequested);
            screen
        }
        "trash-emptying" => {
            let mut screen = trash_ready(&[1, 2, 3]);
            screen.update_view(TrashViewEvent::EmptyTrashRequested);
            screen.update_view(TrashViewEvent::EmptyConfirmed);
            screen
        }
        "trash-empty-failed" => {
            let mut screen = trash_ready(&[1, 2, 3]);
            screen.update_view(TrashViewEvent::EmptyTrashRequested);
            let fx = screen.update_view(TrashViewEvent::EmptyConfirmed);
            let attempt = match fx.as_slice() {
                [TrashViewEffect::EmptyTrash { attempt, .. }] => *attempt,
                other => panic!("emptying must emit one empty effect, got {other:?}"),
            };
            screen.update_view(TrashViewEvent::EngineReply(MutateReply::Failed {
                attempt,
                reason: MutateFailure::Transient,
            }));
            screen
        }
        "trash-confirm-delete" => {
            let mut screen = trash_ready(&[1, 2, 3]);
            select(&mut screen, &[1, 2], USER_ID);
            screen.update_ops(FileOpsEvent::DeletePermanentlyRequested {
                files: screen.selection.clone(),
                user_id: USER_ID,
            });
            screen
        }
        "trash-restore" => {
            let mut screen = trash_ready(&[1, 2, 3]);
            select(&mut screen, &[1], USER_ID);
            screen.update_ops(FileOpsEvent::RestoreRequested {
                files: screen.selection.clone(),
                user_id: USER_ID,
            });
            screen
        }
        "trash-op-failed" => {
            let mut screen = trash_scene("trash-confirm-delete");
            let fx = screen.update_ops(FileOpsEvent::ConfirmAccepted);
            let attempt = match fx.as_slice() {
                [crate::machine::FileOpsEffect::DeletePermanently { attempt, .. }] => *attempt,
                other => panic!("confirm must emit one delete effect, got {other:?}"),
            };
            screen.update_ops(FileOpsEvent::EngineReply(MutateReply::Refused {
                attempt,
                reason: MutateRefusal::Closed,
            }));
            screen
        }
        "trash-loading" => {
            let mut screen = TrashScreen::new(USER_ID, NOW_MICROS);
            screen.resized(1170.0);
            screen
        }
        "trash-loading-more" => {
            let mut screen = TrashScreen::new(USER_ID, NOW_MICROS);
            screen.resized(1170.0);
            let items: Vec<TrashItem> = [1, 2, 3, 4, 5, 6]
                .iter()
                .map(|id| trash_item(*id, USER_ID, NOW_MICROS + *id * DAY_MICROS))
                .collect();
            load_trash(&mut screen, items.clone(), Some(6));
            for item in &items {
                screen.set_thumb(item.id, thumb_pixels(item.id));
            }
            screen.push_view(TrashViewEvent::LoadMoreRequested);
            screen
        }
        "trash-failed" => {
            let mut screen = TrashScreen::new(USER_ID, NOW_MICROS);
            screen.resized(1170.0);
            let effects = screen.update_view(TrashViewEvent::LoadRequested);
            let attempt = match effects.as_slice() {
                [TrashViewEffect::LoadTrashPage { attempt, .. }] => *attempt,
                other => panic!("first load must emit one page load, got {other:?}"),
            };
            screen.update_view(TrashViewEvent::PageFailed { attempt });
            screen
        }
        "trash-empty" => trash_ready(&[]),
        other => panic!("unknown trash scene {other:?}"),
    }
}

/// The named archive scene, driven through the real step like the trash ones.
pub fn archive_scene(name: &str) -> ArchiveScreen {
    match name {
        "archive" => archive_ready(&[1, 2, 3, 4, 5, 6, 7, 8]),
        "archive-selected" => {
            let mut screen = archive_ready_owned(&[
                (1, USER_ID),
                (2, USER_ID),
                (3, USER_ID),
                (4, USER_ID),
                (9, OTHER_ID),
            ]);
            for id in [1, 3] {
                screen.toggle_selection(SelectionFile { id, owner_id: USER_ID });
            }
            screen.toggle_selection(SelectionFile {
                id: 9,
                owner_id: OTHER_ID,
            });
            screen
        }
        "archive-pending" => {
            let mut screen = archive_ready(&[1, 2]);
            screen.toggle_selection(SelectionFile {
                id: 1,
                owner_id: USER_ID,
            });
            screen.update_ops(FileOpsEvent::UnarchiveFilesRequested {
                files: screen.selection.clone(),
                user_id: USER_ID,
            });
            screen
        }
        "archive-loading" => {
            let mut screen = ArchiveScreen::new(USER_ID, NOW_MICROS);
            screen.resized(1170.0);
            screen
        }
        "archive-failed" => {
            let mut screen = ArchiveScreen::new(USER_ID, NOW_MICROS);
            screen.resized(1170.0);
            let effects = screen.update_view(ArchiveViewEvent::LoadRequested);
            let attempt = match effects.as_slice() {
                [ArchiveViewEffect::LoadArchivePage { attempt, .. }] => *attempt,
                other => panic!("first load must emit one page load, got {other:?}"),
            };
            screen.update_view(ArchiveViewEvent::PageFailed { attempt });
            screen
        }
        "archive-empty" => archive_ready(&[]),
        other => panic!("unknown archive scene {other:?}"),
    }
}

/// Every scene T4 registers, for the scene-coverage test.
pub fn all_scenes() -> Vec<(&'static str, bool)> {
    SCENES_TRASH
        .iter()
        .map(|name| (*name, true))
        .chain(SCENES_ARCHIVE.iter().map(|name| (*name, false)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::TrashPageData;
    use crate::view::PageView;

    #[test]
    fn trash_ready_drives_the_real_first_page() {
        let screen = trash_ready(&[1, 2]);
        assert!(matches!(screen.view, crate::machine::TrashViewState::Ready { .. }));
        assert_eq!(screen.view.total(), 2);
    }

    #[test]
    fn trash_page_data_shapes_fixture_pages() {
        let page = TrashPageData {
            trash_cursor: 7,
            items: vec![trash_item(1, USER_ID, NOW_MICROS + DAY_MICROS)],
            total: 1,
            next_offset: None,
            next_attempt: 3,
        };
        assert_eq!(page.items[0].owner_id, USER_ID);
        assert!(page.items[0].owner_id != 0, "fixtures carry nonzero owners");
    }
}
