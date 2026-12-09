//! Transition tests for both machines (pure, no I/O) plus named stubs for the
//! wiring slices that own the journeys.

use ente_sync::{LibraryVisibility, MutateFailure, MutateRefusal, MutateReply, TrashItem};

use crate::machine::{
    ConfirmKind, FailedOp, FileOpsEffect, FileOpsEvent, FileOpsState, PendingOp, TrashPageData, TrashViewEffect,
    TrashViewEvent, TrashViewState,
};
use crate::step::{step_file_ops, step_trash_view};

fn item(id: i64) -> TrashItem {
    TrashItem {
        id,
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
    let effects = step_file_ops(&mut state, FileOpsEvent::MoveToTrashRequested { files: vec![1, 2] });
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
        FileOpsEvent::MoveToTrashRequested { files: vec![] },
        FileOpsEvent::DeletePermanentlyRequested { files: vec![] },
        FileOpsEvent::RestoreRequested { files: vec![] },
        FileOpsEvent::ArchiveFilesRequested { files: vec![] },
        FileOpsEvent::UnarchiveFilesRequested { files: vec![] },
    ] {
        assert!(step_file_ops(&mut state, event).is_empty());
        assert_eq!(state, FileOpsState::default());
    }

    step_file_ops(&mut state, FileOpsEvent::DeletePermanentlyRequested { files: vec![9] });
    let effects = step_file_ops(&mut state, FileOpsEvent::ConfirmDismissed);
    assert!(effects.is_empty());
    assert_eq!(state, FileOpsState::Idle { next_attempt: 1 });
}

#[test]
fn archive_files_skips_confirmation_and_restore_chooses_destination() {
    let mut state = FileOpsState::default();
    let effects = step_file_ops(&mut state, FileOpsEvent::ArchiveFilesRequested { files: vec![3] });
    assert_eq!(
        effects,
        vec![FileOpsEffect::SetFileVisibility {
            attempt: 1,
            files: vec![3],
            visibility: LibraryVisibility::Archived
        }]
    );

    let mut state = FileOpsState::default();
    step_file_ops(&mut state, FileOpsEvent::RestoreRequested { files: vec![4] });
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
    step_file_ops(&mut state, FileOpsEvent::RestoreRequested { files: vec![4] });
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
    assert_eq!(effects, vec![TrashViewEffect::EmptyTrash { attempt: 3 }]);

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

    let effects = step_trash_view(&mut state, TrashViewEvent::RetryRequested);
    assert_eq!(effects, vec![TrashViewEffect::EmptyTrash { attempt: 4 }]);

    let effects = step_trash_view(
        &mut state,
        TrashViewEvent::EngineReply(MutateReply::TrashEmptied { attempt: 4 }),
    );
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 5, offset: 0 }]);
    assert!(matches!(state, TrashViewState::Loading { attempt: 5, .. }));
}

#[test]
fn trash_view_empty_request_on_empty_trash_is_noop_and_first_load_failure_retries() {
    let mut state = TrashViewState::Ready {
        page: TrashPageData {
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
    assert_eq!(effects, vec![TrashViewEffect::LoadTrashPage { attempt: 1, offset: 0 }]);
    assert_eq!(
        state,
        TrashViewState::Loading {
            attempt: 1,
            next_attempt: 2
        }
    );
}

#[test]
fn trash_view_empty_trash_keys_on_total_not_loaded_items() {
    // A page can hold no readable items while total is positive (unreadable
    // rows dominated the scan); Empty trash must still be offered.
    let mut state = TrashViewState::Ready {
        page: TrashPageData {
            items: vec![],
            total: 4,
            next_offset: Some(2),
            next_attempt: 2,
        },
    };
    assert!(step_trash_view(&mut state, TrashViewEvent::EmptyTrashRequested).is_empty());
    assert!(matches!(state, TrashViewState::ConfirmingEmpty { .. }));
}

#[ignore = "slice T1: engine answers MoveToTrash against a mock server"]
#[test]
fn engine_move_to_trash_round_trip() {}

#[ignore = "slice T2: trash screen and confirmation dialog scenes"]
#[test]
fn trash_view_renders_named_scenes() {}

#[ignore = "slice T4: shell selection-to-trash agent journey"]
#[test]
fn shell_selection_trash_journey() {}
