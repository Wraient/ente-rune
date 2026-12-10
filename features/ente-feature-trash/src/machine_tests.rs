//! Transition tests for both machines (pure, no I/O) plus named stubs for the
//! wiring slices that own the journeys.

use ente_store::File as StoreFile;
use ente_sync::{LibraryVisibility, MutateFailure, MutateRefusal, MutateReply, TrashItem};

use crate::archive::{ArchiveViewEffect, ArchiveViewEvent, ArchiveViewState, step_archive_view};
use crate::machine::{
    ConfirmKind, FailedOp, FileOpsEffect, FileOpsEvent, FileOpsState, PendingOp, SelectionFile, TrashPageData,
    TrashViewEffect, TrashViewEvent, TrashViewState,
};
use crate::step::{step_file_ops, step_trash_view};

const ME: i64 = 7;

fn sel(id: i64, owner_id: i64) -> SelectionFile {
    SelectionFile { id, owner_id }
}

fn item(id: i64) -> TrashItem {
    TrashItem {
        id,
        owner_id: ME,
        title: format!("photo-{id}.jpg"),
        kind: ente_sync::FileKind::Image,
        creation_time: Some(1_000_000),
        modification_time: None,
        width: Some(10),
        height: Some(10),
        collection: 7,
        delete_by: 9_999_999_999,
    }
}

#[test]
fn move_to_trash_confirms_then_emits_with_minted_attempt() {
    let mut state = FileOpsState::default();
    let effects = step_file_ops(
        &mut state,
        FileOpsEvent::MoveToTrashRequested {
            files: vec![sel(1, ME), sel(2, ME)],
            user_id: ME,
        },
    );
    assert!(effects.is_empty());
    assert_eq!(
        state,
        FileOpsState::Confirming {
            kind: ConfirmKind::MoveToTrash,
            files: vec![1, 2],
            next_attempt: 1
        }
    );

    let effects = step_file_ops(&mut state, FileOpsEvent::ConfirmAccepted);
    assert_eq!(
        effects,
        vec![FileOpsEffect::MoveToTrash {
            attempt: 1,
            files: vec![1, 2]
        }]
    );
    assert_eq!(
        state,
        FileOpsState::Pending {
            attempt: 1,
            op: PendingOp::MoveToTrash { files: vec![1, 2] },
            next_attempt: 2
        }
    );

    step_file_ops(
        &mut state,
        FileOpsEvent::EngineReply(MutateReply::MovedToTrash { attempt: 1 }),
    );
    assert_eq!(state, FileOpsState::Idle { next_attempt: 2 });
}

#[test]
fn confirmation_dismiss_loses_nothing_and_empty_requests_are_noops() {
    let mut state = FileOpsState::default();
    for event in [
        FileOpsEvent::MoveToTrashRequested {
            files: vec![],
            user_id: ME,
        },
        FileOpsEvent::DeletePermanentlyRequested {
            files: vec![],
            user_id: ME,
        },
        FileOpsEvent::RestoreRequested {
            files: vec![],
            user_id: ME,
        },
        FileOpsEvent::ArchiveFilesRequested {
            files: vec![],
            user_id: ME,
        },
        FileOpsEvent::UnarchiveFilesRequested {
            files: vec![],
            user_id: ME,
        },
    ] {
        assert!(step_file_ops(&mut state, event).is_empty());
        assert_eq!(state, FileOpsState::default());
    }

    step_file_ops(
        &mut state,
        FileOpsEvent::DeletePermanentlyRequested {
            files: vec![sel(9, ME)],
            user_id: ME,
        },
    );
    assert_eq!(
        state,
        FileOpsState::Confirming {
            kind: ConfirmKind::DeletePermanently,
            files: vec![9],
            next_attempt: 1
        }
    );
    let effects = step_file_ops(&mut state, FileOpsEvent::ConfirmDismissed);
    assert!(effects.is_empty());
    assert_eq!(state, FileOpsState::Idle { next_attempt: 1 });
}

#[test]
fn archive_files_skips_confirmation_and_restore_chooses_destination() {
    let mut state = FileOpsState::default();
    let effects = step_file_ops(
        &mut state,
        FileOpsEvent::ArchiveFilesRequested {
            files: vec![sel(3, ME)],
            user_id: ME,
        },
    );
    assert_eq!(
        effects,
        vec![FileOpsEffect::SetFileVisibility {
            attempt: 1,
            files: vec![3],
            visibility: LibraryVisibility::Archived
        }]
    );

    let mut state = FileOpsState::default();
    step_file_ops(
        &mut state,
        FileOpsEvent::RestoreRequested {
            files: vec![sel(4, ME)],
            user_id: ME,
        },
    );
    assert_eq!(
        state,
        FileOpsState::ChoosingDestination {
            files: vec![4],
            next_attempt: 1
        }
    );
    let effects = step_file_ops(&mut state, FileOpsEvent::DestinationChosen { collection: 42 });
    assert_eq!(
        effects,
        vec![FileOpsEffect::Restore {
            attempt: 1,
            collection: 42,
            files: vec![4]
        }]
    );

    let mut state = FileOpsState::default();
    step_file_ops(
        &mut state,
        FileOpsEvent::RestoreRequested {
            files: vec![sel(4, ME)],
            user_id: ME,
        },
    );
    assert!(step_file_ops(&mut state, FileOpsEvent::DestinationCancelled).is_empty());
    assert_eq!(state, FileOpsState::Idle { next_attempt: 1 });
}

#[test]
fn pending_ignores_stale_and_foreign_replies_and_failed_retries_fresh() {
    let mut state = FileOpsState::Pending {
        attempt: 5,
        op: PendingOp::MoveToTrash { files: vec![1] },
        next_attempt: 6,
    };
    for reply in [
        MutateReply::MovedToTrash { attempt: 4 },
        MutateReply::DeletedPermanently { attempt: 5 },
        MutateReply::TrashEmptied { attempt: 5 },
        MutateReply::Refused {
            attempt: 4,
            reason: MutateRefusal::Closed,
        },
    ] {
        assert!(step_file_ops(&mut state, FileOpsEvent::EngineReply(reply)).is_empty());
        assert!(matches!(state, FileOpsState::Pending { attempt: 5, .. }));
    }

    step_file_ops(
        &mut state,
        FileOpsEvent::EngineReply(MutateReply::Failed {
            attempt: 5,
            reason: MutateFailure::Transient,
        }),
    );
    assert_eq!(
        state,
        FileOpsState::Failed {
            op: PendingOp::MoveToTrash { files: vec![1] },
            next_attempt: 6
        }
    );

    let effects = step_file_ops(&mut state, FileOpsEvent::RetryRequested);
    assert_eq!(
        effects,
        vec![FileOpsEffect::MoveToTrash {
            attempt: 6,
            files: vec![1]
        }]
    );
    assert_eq!(
        state,
        FileOpsState::Pending {
            attempt: 6,
            op: PendingOp::MoveToTrash { files: vec![1] },
            next_attempt: 7
        }
    );
}

#[test]
fn trash_view_pages_append_only_for_the_live_attempt() {
    let mut state = TrashViewState::Loading {
        attempt: 1,
        next_attempt: 2,
    };
    assert!(
        step_trash_view(
            &mut state,
            TrashViewEvent::PageLoaded {
                trash_cursor: 100,
                attempt: 9,
                items: vec![item(1)],
                total: 1,
                next_offset: None,
            }
        )
        .is_empty()
    );
    assert!(matches!(state, TrashViewState::Loading { attempt: 1, .. }));

    step_trash_view(
        &mut state,
        TrashViewEvent::PageLoaded {
            trash_cursor: 100,
            attempt: 1,
            items: vec![item(1)],
            total: 2,
            next_offset: Some(1),
        },
    );
    assert!(matches!(state, TrashViewState::Ready { .. }));

    let effects = step_trash_view(&mut state, TrashViewEvent::LoadMoreRequested);
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 2, offset: 1 }]);

    step_trash_view(
        &mut state,
        TrashViewEvent::PageLoaded {
            trash_cursor: 100,
            attempt: 2,
            items: vec![item(2)],
            total: 2,
            next_offset: None,
        },
    );
    match &state {
        TrashViewState::Ready { page } => {
            assert_eq!(page.items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![1, 2]);
            assert_eq!(page.next_offset, None);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn trash_view_empty_flow_confirms_reloads_and_retries() {
    let mut state = TrashViewState::Ready {
        page: TrashPageData {
            trash_cursor: 100,
            items: vec![item(1)],
            total: 1,
            next_offset: None,
            next_attempt: 3,
        },
    };
    step_trash_view(&mut state, TrashViewEvent::EmptyTrashRequested);
    assert!(matches!(state, TrashViewState::ConfirmingEmpty { .. }));

    // Dismiss restores the exact list.
    step_trash_view(&mut state, TrashViewEvent::EmptyDismissed);
    assert!(matches!(state, TrashViewState::Ready { ref page } if page.items.len() == 1));

    step_trash_view(&mut state, TrashViewEvent::EmptyTrashRequested);
    let effects = step_trash_view(&mut state, TrashViewEvent::EmptyConfirmed);
    assert_eq!(
        effects,
        vec![TrashViewEffect::EmptyTrash {
            attempt: 3,
            last_updated_at: 100
        }]
    );

    // A failure keeps the list and offers a fresh-attempt retry.
    step_trash_view(
        &mut state,
        TrashViewEvent::EngineReply(MutateReply::Refused {
            attempt: 3,
            reason: MutateRefusal::Closed,
        }),
    );
    match &state {
        TrashViewState::Failed { failed, page } => {
            assert_eq!(*failed, FailedOp::EmptyTrash);
            assert_eq!(page.items.len(), 1);
        }
        other => panic!("expected Failed, got {other:?}"),
    }

    // Retry reloads instead of resending: emptying needs a fresh confirmation
    // covering anything trashed since the failed attempt.
    let effects = step_trash_view(&mut state, TrashViewEvent::RetryRequested);
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 4, offset: 0 }]);
    assert!(matches!(state, TrashViewState::Loading { attempt: 4, .. }));
}

#[test]
fn trash_view_load_requested_during_load_more_restarts_the_chain() {
    let mut state = TrashViewState::Ready {
        page: TrashPageData {
            trash_cursor: 100,
            items: vec![item(2)],
            total: 2,
            next_offset: Some(1),
            next_attempt: 3,
        },
    };
    let effects = step_trash_view(&mut state, TrashViewEvent::LoadMoreRequested);
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 3, offset: 1 }]);

    // A sync invalidates the offset chain: LoadRequested restarts at page one
    // and the in-flight continuation answer becomes stale.
    let effects = step_trash_view(&mut state, TrashViewEvent::LoadRequested);
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 4, offset: 0 }]);
    assert!(matches!(state, TrashViewState::Loading { attempt: 4, .. }));
    step_trash_view(
        &mut state,
        TrashViewEvent::PageLoaded {
            trash_cursor: 100,
            attempt: 3,
            items: vec![item(1)],
            total: 1,
            next_offset: None,
        },
    );
    assert!(matches!(state, TrashViewState::Loading { attempt: 4, .. }));
}

#[test]
fn trash_view_empty_request_on_empty_trash_is_noop_and_first_load_failure_retries() {
    let mut state = TrashViewState::Ready {
        page: TrashPageData {
            trash_cursor: 100,
            items: vec![],
            total: 0,
            next_offset: None,
            next_attempt: 2,
        },
    };
    assert!(step_trash_view(&mut state, TrashViewEvent::EmptyTrashRequested).is_empty());
    assert!(matches!(state, TrashViewState::Ready { .. }));

    let mut state = TrashViewState::Loading {
        attempt: 1,
        next_attempt: 2,
    };
    step_trash_view(&mut state, TrashViewEvent::PageFailed { attempt: 1 });
    assert!(matches!(
        state,
        TrashViewState::Failed {
            failed: FailedOp::LoadFirstPage,
            ..
        }
    ));
    let effects = step_trash_view(&mut state, TrashViewEvent::RetryRequested);
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 2, offset: 0 }]);
}

#[test]
fn trash_view_load_requested_over_default_state_emits_first_page() {
    let mut state = TrashViewState::default();
    let effects = step_trash_view(&mut state, TrashViewEvent::LoadRequested);
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 2, offset: 0 }]);
    assert_eq!(
        state,
        TrashViewState::Loading {
            attempt: 2,
            next_attempt: 3
        }
    );
}

#[test]
fn trash_view_empty_trash_keys_on_total_not_loaded_items() {
    // A page can hold no readable items while total is positive (unreadable
    // rows dominated the scan); Empty trash must still be offered.
    let mut state = TrashViewState::Ready {
        page: TrashPageData {
            trash_cursor: 100,
            items: vec![],
            total: 4,
            next_offset: Some(2),
            next_attempt: 2,
        },
    };
    assert!(step_trash_view(&mut state, TrashViewEvent::EmptyTrashRequested).is_empty());
    assert!(matches!(state, TrashViewState::ConfirmingEmpty { .. }));
}

#[test]
fn mixed_owner_selection_sends_only_owned_files() {
    let mixed = || vec![sel(1, ME), sel(2, 99), sel(3, ME)];

    // Move to trash: confirmation carries owned ids only.
    let mut state = FileOpsState::default();
    step_file_ops(
        &mut state,
        FileOpsEvent::MoveToTrashRequested {
            files: mixed(),
            user_id: ME,
        },
    );
    assert_eq!(
        state,
        FileOpsState::Confirming {
            kind: ConfirmKind::MoveToTrash,
            files: vec![1, 3],
            next_attempt: 1
        }
    );
    let effects = step_file_ops(&mut state, FileOpsEvent::ConfirmAccepted);
    assert_eq!(
        effects,
        vec![FileOpsEffect::MoveToTrash {
            attempt: 1,
            files: vec![1, 3]
        }]
    );

    // Archive acts at once on owned ids only.
    let mut state = FileOpsState::default();
    let effects = step_file_ops(
        &mut state,
        FileOpsEvent::ArchiveFilesRequested {
            files: mixed(),
            user_id: ME,
        },
    );
    assert_eq!(
        effects,
        vec![FileOpsEffect::SetFileVisibility {
            attempt: 1,
            files: vec![1, 3],
            visibility: LibraryVisibility::Archived
        }]
    );

    // A selection with no owned files is a no-op in every flow.
    let mut state = FileOpsState::default();
    for event in [
        FileOpsEvent::MoveToTrashRequested {
            files: vec![sel(2, 99)],
            user_id: ME,
        },
        FileOpsEvent::ArchiveFilesRequested {
            files: vec![sel(2, 99)],
            user_id: ME,
        },
        FileOpsEvent::UnarchiveFilesRequested {
            files: vec![sel(2, 99)],
            user_id: ME,
        },
    ] {
        assert!(step_file_ops(&mut state, event).is_empty());
        assert_eq!(state, FileOpsState::default());
    }
}

#[test]
fn unarchive_files_emits_visible_for_owned_files() {
    let mut state = FileOpsState::default();
    let effects = step_file_ops(
        &mut state,
        FileOpsEvent::UnarchiveFilesRequested {
            files: vec![sel(5, ME)],
            user_id: ME,
        },
    );
    assert_eq!(
        effects,
        vec![FileOpsEffect::SetFileVisibility {
            attempt: 1,
            files: vec![5],
            visibility: LibraryVisibility::Visible
        }]
    );
    step_file_ops(
        &mut state,
        FileOpsEvent::EngineReply(MutateReply::FileVisibilitySet { attempt: 1 }),
    );
    assert_eq!(state, FileOpsState::Idle { next_attempt: 2 });
}

#[test]
fn trash_view_refresh_during_empty_confirmation_reloads() {
    let mut state = TrashViewState::Ready {
        page: TrashPageData {
            trash_cursor: 100,
            items: vec![item(1)],
            total: 1,
            next_offset: None,
            next_attempt: 3,
        },
    };
    step_trash_view(&mut state, TrashViewEvent::EmptyTrashRequested);
    assert!(matches!(state, TrashViewState::ConfirmingEmpty { .. }));
    let effects = step_trash_view(&mut state, TrashViewEvent::LoadRequested);
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 3, offset: 0 }]);
    assert!(matches!(state, TrashViewState::Loading { attempt: 3, .. }));
}

fn archive_file(id: i64) -> StoreFile {
    StoreFile {
        id,
        owner_id: ME,
        title: format!("photo-{id}.jpg"),
        creation_time: 1_000_000,
        kind: "image".into(),
        width: Some(10),
        height: Some(10),
        visibility: "archived".into(),
    }
}

#[test]
fn trash_view_empty_page_with_continuation_auto_loads_the_next_page() {
    // The producer skips unreadable rows (`crates/ente-sync/src/query.rs:608`), so a
    // page can return empty with a continuation while `total` stays positive: the
    // step keeps paging instead of settling in Ready on the empty state.
    let mut state = TrashViewState::default();
    let effects = step_trash_view(
        &mut state,
        TrashViewEvent::PageLoaded {
            attempt: 1,
            trash_cursor: 100,
            items: vec![],
            total: 9,
            next_offset: Some(40),
        },
    );
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 2, offset: 40 }]);
    assert_eq!(
        state,
        TrashViewState::LoadingMore {
            page: TrashPageData {
                trash_cursor: 100,
                items: vec![],
                total: 9,
                next_offset: Some(40),
                next_attempt: 3,
            },
            offset: 40,
            attempt: 2,
        }
    );
    // A second empty page advances again, carrying the minted attempt.
    let effects = step_trash_view(
        &mut state,
        TrashViewEvent::PageLoaded {
            attempt: 2,
            trash_cursor: 100,
            items: vec![],
            total: 9,
            next_offset: Some(80),
        },
    );
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 3, offset: 80 }]);
    // Readable items land in Ready.
    let effects = step_trash_view(
        &mut state,
        TrashViewEvent::PageLoaded {
            attempt: 3,
            trash_cursor: 100,
            items: vec![item(1)],
            total: 9,
            next_offset: None,
        },
    );
    assert!(effects.is_empty());
    assert!(matches!(state, TrashViewState::Ready { .. }));
}

#[test]
fn trash_view_cursor_change_between_pages_restarts_from_page_one() {
    // Page one was read under cursor 100; a sync moves the cursor to 200 before the
    // continuation lands. Appending would widen the Empty trash cutoff to 200 and
    // delete files trashed after page one that the user never saw
    // (`docs/design/trash-archive.md:102-104`), so the chain restarts at page one.
    let mut state = TrashViewState::Ready {
        page: TrashPageData {
            trash_cursor: 100,
            items: vec![item(1)],
            total: 2,
            next_offset: Some(1),
            next_attempt: 3,
        },
    };
    let effects = step_trash_view(&mut state, TrashViewEvent::LoadMoreRequested);
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 3, offset: 1 }]);
    let effects = step_trash_view(
        &mut state,
        TrashViewEvent::PageLoaded {
            attempt: 3,
            trash_cursor: 200,
            items: vec![item(2)],
            total: 3,
            next_offset: None,
        },
    );
    assert_eq!(
        effects,
        vec![TrashViewEffect::LoadTrashPage { attempt: 4, offset: 0 }],
        "a moved cursor discards the continuation and reloads page one"
    );
    assert!(matches!(state, TrashViewState::Loading { attempt: 4, .. }));
    let effects = step_trash_view(
        &mut state,
        TrashViewEvent::PageLoaded {
            attempt: 4,
            trash_cursor: 100,
            items: vec![item(1)],
            total: 2,
            next_offset: None,
        },
    );
    assert!(effects.is_empty());
    step_trash_view(&mut state, TrashViewEvent::EmptyTrashRequested);
    let effects = step_trash_view(&mut state, TrashViewEvent::EmptyConfirmed);
    assert_eq!(
        effects,
        vec![TrashViewEffect::EmptyTrash {
            attempt: 5,
            last_updated_at: 100
        }],
        "Empty trash still posts the cursor the confirmed page was read under"
    );
}

#[test]
fn trash_view_empty_continuation_without_progress_settles_instead_of_spinning() {
    // A continuation at the offset just loaded (0 on the first page) cannot advance:
    // settle in Ready with no second load, rather than paging forever.
    let mut state = TrashViewState::default();
    let effects = step_trash_view(
        &mut state,
        TrashViewEvent::PageLoaded {
            attempt: 1,
            trash_cursor: 100,
            items: vec![],
            total: 9,
            next_offset: Some(0),
        },
    );
    assert!(effects.is_empty());
    assert!(matches!(state, TrashViewState::Ready { .. }));
}

#[test]
fn archive_view_empty_page_with_continuation_auto_loads_the_next_page() {
    let mut state = ArchiveViewState::default();
    let effects = step_archive_view(
        &mut state,
        ArchiveViewEvent::PageLoaded {
            attempt: 1,
            items: vec![],
            total: 9,
            next_offset: Some(40),
        },
    );
    assert_eq!(
        effects,
        vec![ArchiveViewEffect::LoadArchivePage { attempt: 2, offset: 40 }]
    );
    assert!(matches!(
        state,
        ArchiveViewState::LoadingMore {
            offset: 40,
            attempt: 2,
            ..
        }
    ));
    let effects = step_archive_view(
        &mut state,
        ArchiveViewEvent::PageLoaded {
            attempt: 2,
            items: vec![archive_file(1)],
            total: 9,
            next_offset: None,
        },
    );
    assert!(effects.is_empty());
    assert!(matches!(state, ArchiveViewState::Ready { .. }));
}

#[ignore = "slice T1: engine answers MoveToTrash against a mock server"]
#[test]
fn engine_move_to_trash_round_trip() {}

#[ignore = "slice T4: shell selection-to-trash agent journey"]
#[test]
fn shell_selection_trash_journey() {}
