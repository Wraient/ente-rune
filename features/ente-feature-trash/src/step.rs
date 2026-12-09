//! Pure transitions for both machines: every state × event pair named,
//! unhandled pairs return no effects and change nothing.

use ente_sync::{LibraryVisibility, MutateReply};

use crate::machine::{
    ConfirmKind, FailedOp, FileOpsEffect, FileOpsEvent, FileOpsState, PendingOp, ReplyClass, TrashPageData,
    TrashViewEffect, TrashViewEvent, TrashViewState, classify, effect_for, mint,
};

fn pending_op(kind: ConfirmKind, files: Vec<i64>) -> PendingOp {
    match kind {
        ConfirmKind::MoveToTrash => PendingOp::MoveToTrash { files },
        ConfirmKind::DeletePermanently => PendingOp::DeletePermanently { files },
    }
}

/// Enters `Pending` with the operation's effect, or restores via `restore`
/// when no attempt can be minted.
fn start_pending(
    state: &mut FileOpsState,
    next_attempt: u64,
    op: PendingOp,
    restore: impl FnOnce() -> FileOpsState,
) -> Vec<FileOpsEffect> {
    match mint(next_attempt) {
        Some((attempt, after)) => {
            let effect = effect_for(attempt, &op);
            *state = FileOpsState::Pending {
                attempt,
                op,
                next_attempt: after,
            };
            vec![effect]
        }
        None => {
            *state = restore();
            vec![]
        }
    }
}

/// Every pair named; unhandled pairs change nothing.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step_file_ops(state: &mut FileOpsState, event: FileOpsEvent) -> Vec<FileOpsEffect> {
    use FileOpsEvent as E;
    use FileOpsState as S;
    let old = std::mem::take(state);
    match old {
        s @ S::Idle { next_attempt } => match event {
            E::MoveToTrashRequested { files } => {
                *state = if files.is_empty() {
                    s
                } else {
                    S::Confirming {
                        kind: ConfirmKind::MoveToTrash,
                        files,
                        next_attempt,
                    }
                };
                vec![]
            }
            E::DeletePermanentlyRequested { files } => {
                *state = if files.is_empty() {
                    s
                } else {
                    S::Confirming {
                        kind: ConfirmKind::DeletePermanently,
                        files,
                        next_attempt,
                    }
                };
                vec![]
            }
            E::RestoreRequested { files } => {
                *state = if files.is_empty() {
                    s
                } else {
                    S::ChoosingDestination { files, next_attempt }
                };
                vec![]
            }
            E::ArchiveFilesRequested { files } => {
                if files.is_empty() {
                    *state = s;
                    vec![]
                } else {
                    let op = PendingOp::SetFileVisibility {
                        files,
                        visibility: LibraryVisibility::Archived,
                    };
                    start_pending(state, next_attempt, op, || S::Idle { next_attempt })
                }
            }
            E::UnarchiveFilesRequested { files } => {
                if files.is_empty() {
                    *state = s;
                    vec![]
                } else {
                    let op = PendingOp::SetFileVisibility {
                        files,
                        visibility: LibraryVisibility::Visible,
                    };
                    start_pending(state, next_attempt, op, || S::Idle { next_attempt })
                }
            }
            E::DestinationChosen { .. }
            | E::DestinationCancelled
            | E::ConfirmAccepted
            | E::ConfirmDismissed
            | E::EngineReply(..)
            | E::RetryRequested
            | E::FailureDismissed => {
                *state = s;
                vec![]
            }
        },
        S::Confirming {
            kind,
            files,
            next_attempt,
        } => match event {
            E::ConfirmAccepted => {
                let op = pending_op(kind, files.clone());
                start_pending(state, next_attempt, op, || S::Confirming {
                    kind,
                    files,
                    next_attempt,
                })
            }
            E::ConfirmDismissed => {
                *state = S::Idle { next_attempt };
                vec![]
            }
            E::MoveToTrashRequested { .. }
            | E::DeletePermanentlyRequested { .. }
            | E::RestoreRequested { .. }
            | E::ArchiveFilesRequested { .. }
            | E::UnarchiveFilesRequested { .. }
            | E::DestinationChosen { .. }
            | E::DestinationCancelled
            | E::EngineReply(..)
            | E::RetryRequested
            | E::FailureDismissed => {
                *state = S::Confirming {
                    kind,
                    files,
                    next_attempt,
                };
                vec![]
            }
        },
        S::ChoosingDestination { files, next_attempt } => match event {
            E::DestinationChosen { collection } => {
                let op = PendingOp::Restore {
                    files: files.clone(),
                    destination: collection,
                };
                start_pending(state, next_attempt, op, || S::ChoosingDestination {
                    files,
                    next_attempt,
                })
            }
            E::DestinationCancelled => {
                *state = S::Idle { next_attempt };
                vec![]
            }
            E::MoveToTrashRequested { .. }
            | E::DeletePermanentlyRequested { .. }
            | E::RestoreRequested { .. }
            | E::ArchiveFilesRequested { .. }
            | E::UnarchiveFilesRequested { .. }
            | E::ConfirmAccepted
            | E::ConfirmDismissed
            | E::EngineReply(..)
            | E::RetryRequested
            | E::FailureDismissed => {
                *state = S::ChoosingDestination { files, next_attempt };
                vec![]
            }
        },
        S::Pending {
            attempt,
            op,
            next_attempt,
        } => match event {
            E::EngineReply(reply) => match classify(reply, attempt, &op) {
                Some(ReplyClass::Succeeded) => {
                    *state = S::Idle { next_attempt };
                    vec![]
                }
                Some(ReplyClass::Failed) => {
                    *state = S::Failed { op, next_attempt };
                    vec![]
                }
                None => {
                    *state = S::Pending {
                        attempt,
                        op,
                        next_attempt,
                    };
                    vec![]
                }
            },
            E::MoveToTrashRequested { .. }
            | E::DeletePermanentlyRequested { .. }
            | E::RestoreRequested { .. }
            | E::ArchiveFilesRequested { .. }
            | E::UnarchiveFilesRequested { .. }
            | E::DestinationChosen { .. }
            | E::DestinationCancelled
            | E::ConfirmAccepted
            | E::ConfirmDismissed
            | E::RetryRequested
            | E::FailureDismissed => {
                *state = S::Pending {
                    attempt,
                    op,
                    next_attempt,
                };
                vec![]
            }
        },
        S::Failed { op, next_attempt } => match event {
            E::RetryRequested => start_pending(state, next_attempt, op.clone(), || S::Failed { op, next_attempt }),
            E::FailureDismissed => {
                *state = S::Idle { next_attempt };
                vec![]
            }
            E::MoveToTrashRequested { .. }
            | E::DeletePermanentlyRequested { .. }
            | E::RestoreRequested { .. }
            | E::ArchiveFilesRequested { .. }
            | E::UnarchiveFilesRequested { .. }
            | E::DestinationChosen { .. }
            | E::DestinationCancelled
            | E::ConfirmAccepted
            | E::ConfirmDismissed
            | E::EngineReply(..) => {
                *state = S::Failed { op, next_attempt };
                vec![]
            }
        },
    }
}

/// Enters `Loading` for `offset` with its load effect, or restores via
/// `restore` when no attempt can be minted.
fn start_load(
    state: &mut TrashViewState,
    next_attempt: u64,
    offset: usize,
    restore: impl FnOnce() -> TrashViewState,
) -> Vec<TrashViewEffect> {
    match mint(next_attempt) {
        Some((attempt, after)) => {
            *state = TrashViewState::Loading {
                attempt,
                next_attempt: after,
            };
            vec![TrashViewEffect::LoadTrashPage { attempt, offset }]
        }
        None => {
            *state = restore();
            vec![]
        }
    }
}

/// Every pair named; unhandled pairs change nothing.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step_trash_view(state: &mut TrashViewState, event: TrashViewEvent) -> Vec<TrashViewEffect> {
    use TrashViewEvent as E;
    use TrashViewState as S;
    let old = std::mem::take(state);
    match old {
        S::Loading { attempt, next_attempt } => match event {
            E::PageLoaded {
                attempt: a,
                items,
                total,
                next_offset,
            } => {
                *state = if a == attempt {
                    S::Ready {
                        page: TrashPageData {
                            items,
                            total,
                            next_offset,
                            next_attempt,
                        },
                    }
                } else {
                    S::Loading { attempt, next_attempt }
                };
                vec![]
            }
            E::PageFailed { attempt: a } => {
                *state = if a == attempt {
                    let page = TrashPageData {
                        items: vec![],
                        total: 0,
                        next_offset: None,
                        next_attempt,
                    };
                    S::Failed {
                        page,
                        failed: FailedOp::LoadFirstPage,
                    }
                } else {
                    S::Loading { attempt, next_attempt }
                };
                vec![]
            }
            E::LoadMoreRequested
            | E::EmptyTrashRequested
            | E::EmptyConfirmed
            | E::EmptyDismissed
            | E::EngineReply(..)
            | E::RetryRequested => {
                *state = S::Loading { attempt, next_attempt };
                vec![]
            }
            // The host sends this once when the screen opens (including over
            // the default state); re-issuing the live attempt's page is safe
            // because the first answer wins and later ones are stale.
            E::LoadRequested => {
                *state = S::Loading { attempt, next_attempt };
                vec![TrashViewEffect::LoadTrashPage { attempt, offset: 0 }]
            }
        },
        S::Ready { page } => match event {
            E::LoadRequested => {
                let next = page.next_attempt;
                start_load(state, next, 0, || S::Ready { page })
            }
            E::LoadMoreRequested => match page.next_offset {
                Some(offset) => match mint(page.next_attempt) {
                    Some((attempt, after)) => {
                        let mut page = page;
                        page.next_attempt = after;
                        *state = S::LoadingMore { page, offset, attempt };
                        vec![TrashViewEffect::LoadTrashPage { attempt, offset }]
                    }
                    None => {
                        *state = S::Ready { page };
                        vec![]
                    }
                },
                None => {
                    *state = S::Ready { page };
                    vec![]
                }
            },
            E::EmptyTrashRequested => {
                // `total`, not the loaded items: a page can hold no readable
                // items while unreadable rows remain (official gates the
                // button on the trash count, `CollectionHeader.tsx:935`).
                *state = if page.total == 0 {
                    S::Ready { page }
                } else {
                    S::ConfirmingEmpty { page }
                };
                vec![]
            }
            E::PageLoaded { .. }
            | E::PageFailed { .. }
            | E::EmptyConfirmed
            | E::EmptyDismissed
            | E::EngineReply(..)
            | E::RetryRequested => {
                *state = S::Ready { page };
                vec![]
            }
        },
        S::LoadingMore { page, offset, attempt } => match event {
            E::PageLoaded {
                attempt: a,
                items: more,
                total,
                next_offset,
            } => {
                if a == attempt {
                    let mut page = page;
                    page.items.extend(more);
                    page.total = total;
                    page.next_offset = next_offset;
                    *state = S::Ready { page };
                } else {
                    *state = S::LoadingMore { page, offset, attempt };
                }
                vec![]
            }
            E::PageFailed { attempt: a } => {
                *state = if a == attempt {
                    S::Failed {
                        page,
                        failed: FailedOp::LoadMore,
                    }
                } else {
                    S::LoadingMore { page, offset, attempt }
                };
                vec![]
            }
            E::LoadRequested
            | E::LoadMoreRequested
            | E::EmptyTrashRequested
            | E::EmptyConfirmed
            | E::EmptyDismissed
            | E::EngineReply(..)
            | E::RetryRequested => {
                *state = S::LoadingMore { page, offset, attempt };
                vec![]
            }
        },
        S::ConfirmingEmpty { page } => match event {
            E::EmptyConfirmed => match mint(page.next_attempt) {
                Some((attempt, after)) => {
                    let mut page = page;
                    page.next_attempt = after;
                    *state = S::Emptying { attempt, page };
                    vec![TrashViewEffect::EmptyTrash { attempt }]
                }
                None => {
                    *state = S::ConfirmingEmpty { page };
                    vec![]
                }
            },
            E::EmptyDismissed => {
                *state = S::Ready { page };
                vec![]
            }
            E::LoadRequested
            | E::LoadMoreRequested
            | E::PageLoaded { .. }
            | E::PageFailed { .. }
            | E::EmptyTrashRequested
            | E::EngineReply(..)
            | E::RetryRequested => {
                *state = S::ConfirmingEmpty { page };
                vec![]
            }
        },
        S::Emptying { attempt, page } => match event {
            E::EngineReply(MutateReply::TrashEmptied { attempt: a }) if a == attempt => match mint(page.next_attempt) {
                Some((fresh, after)) => {
                    *state = S::Loading {
                        attempt: fresh,
                        next_attempt: after,
                    };
                    vec![TrashViewEffect::LoadTrashPage {
                        attempt: fresh,
                        offset: 0,
                    }]
                }
                None => {
                    let page = TrashPageData {
                        items: vec![],
                        total: 0,
                        next_offset: None,
                        next_attempt: page.next_attempt,
                    };
                    *state = S::Ready { page };
                    vec![]
                }
            },
            E::EngineReply(MutateReply::Failed { attempt: a, .. } | MutateReply::Refused { attempt: a, .. })
                if a == attempt =>
            {
                *state = S::Failed {
                    page,
                    failed: FailedOp::EmptyTrash,
                };
                vec![]
            }
            E::EngineReply(..) => {
                *state = S::Emptying { attempt, page };
                vec![]
            }
            E::LoadRequested
            | E::LoadMoreRequested
            | E::PageLoaded { .. }
            | E::PageFailed { .. }
            | E::EmptyTrashRequested
            | E::EmptyConfirmed
            | E::EmptyDismissed
            | E::RetryRequested => {
                *state = S::Emptying { attempt, page };
                vec![]
            }
        },
        S::Failed { page, failed } => match event {
            E::RetryRequested => match failed {
                FailedOp::LoadFirstPage => {
                    let next = page.next_attempt;
                    start_load(state, next, 0, || S::Failed { page, failed })
                }
                FailedOp::LoadMore => match page.next_offset {
                    Some(offset) => match mint(page.next_attempt) {
                        Some((attempt, after)) => {
                            let mut page = page;
                            page.next_attempt = after;
                            *state = S::LoadingMore { page, offset, attempt };
                            vec![TrashViewEffect::LoadTrashPage { attempt, offset }]
                        }
                        None => {
                            *state = S::Failed { page, failed };
                            vec![]
                        }
                    },
                    None => {
                        *state = S::Failed { page, failed };
                        vec![]
                    }
                },
                FailedOp::EmptyTrash => match mint(page.next_attempt) {
                    Some((attempt, after)) => {
                        let mut page = page;
                        page.next_attempt = after;
                        *state = S::Emptying { attempt, page };
                        vec![TrashViewEffect::EmptyTrash { attempt }]
                    }
                    None => {
                        *state = S::Failed { page, failed };
                        vec![]
                    }
                },
            },
            E::LoadRequested => {
                let next = page.next_attempt;
                start_load(state, next, 0, || S::Failed { page, failed })
            }
            E::LoadMoreRequested
            | E::PageLoaded { .. }
            | E::PageFailed { .. }
            | E::EmptyTrashRequested
            | E::EmptyConfirmed
            | E::EmptyDismissed
            | E::EngineReply(..) => {
                *state = S::Failed { page, failed };
                vec![]
            }
        },
    }
}
