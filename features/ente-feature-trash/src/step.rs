//! Pure transitions for both machines: every state × event pair named,
//! unhandled pairs return no effects and change nothing.

use ente_sync::{LibraryVisibility, MutateReply};

use crate::machine::{
    ConfirmKind, FailedOp, FileOpsEffect, FileOpsEvent, FileOpsState, PendingOp, ReplyClass, TrashPageData,
    TrashViewEffect, TrashViewEvent, TrashViewState, classify, effect_for, mint, owned_ids,
};

fn pending_op(kind: ConfirmKind, files: Vec<i64>) -> PendingOp {
    match kind {
        ConfirmKind::MoveToTrash => PendingOp::MoveToTrash { files },
        ConfirmKind::DeletePermanently => PendingOp::DeletePermanently { files },
    }
}

/// Idle confirmation request: empty selection stays idle.
fn idle_confirm(
    state: &mut FileOpsState,
    idle: FileOpsState,
    kind: ConfirmKind,
    files: Vec<i64>,
    next_attempt: u64,
) -> Vec<FileOpsEffect> {
    *state = if files.is_empty() {
        idle
    } else {
        FileOpsState::Confirming {
            kind,
            files,
            next_attempt,
        }
    };
    vec![]
}

fn idle_visibility(
    state: &mut FileOpsState,
    idle: FileOpsState,
    next_attempt: u64,
    files: Vec<i64>,
    visibility: LibraryVisibility,
) -> Vec<FileOpsEffect> {
    if files.is_empty() {
        *state = idle;
        vec![]
    } else {
        let op = PendingOp::SetFileVisibility { files, visibility };
        start_pending(state, next_attempt, op, || FileOpsState::Idle { next_attempt })
    }
}

/// Enters `Pending` with its effect, or restores when no attempt can be minted.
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
            E::MoveToTrashRequested { files, user_id } => {
                let files = owned_ids(&files, user_id);
                idle_confirm(state, s, ConfirmKind::MoveToTrash, files, next_attempt)
            }
            E::DeletePermanentlyRequested { files, user_id } => {
                let files = owned_ids(&files, user_id);
                idle_confirm(state, s, ConfirmKind::DeletePermanently, files, next_attempt)
            }
            E::RestoreRequested { files, user_id } => {
                let files = owned_ids(&files, user_id);
                *state = if files.is_empty() {
                    s
                } else {
                    S::ChoosingDestination { files, next_attempt }
                };
                vec![]
            }
            E::ArchiveFilesRequested { files, user_id } => {
                let files = owned_ids(&files, user_id);
                idle_visibility(state, s, next_attempt, files, LibraryVisibility::Archived)
            }
            E::UnarchiveFilesRequested { files, user_id } => {
                let files = owned_ids(&files, user_id);
                idle_visibility(state, s, next_attempt, files, LibraryVisibility::Visible)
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

fn empty_page(trash_cursor: i64, next_attempt: u64) -> TrashPageData {
    TrashPageData {
        trash_cursor,
        items: vec![],
        total: 0,
        next_offset: None,
        next_attempt,
    }
}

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

fn start_loading_more(
    state: &mut TrashViewState,
    mut page: TrashPageData,
    offset: usize,
    restore: impl FnOnce(TrashPageData) -> TrashViewState,
) -> Vec<TrashViewEffect> {
    match mint(page.next_attempt) {
        Some((attempt, after)) => {
            page.next_attempt = after;
            *state = TrashViewState::LoadingMore { page, offset, attempt };
            vec![TrashViewEffect::LoadTrashPage { attempt, offset }]
        }
        None => {
            *state = restore(page);
            vec![]
        }
    }
}

fn start_emptying(
    state: &mut TrashViewState,
    mut page: TrashPageData,
    restore: impl FnOnce(TrashPageData) -> TrashViewState,
) -> Vec<TrashViewEffect> {
    match mint(page.next_attempt) {
        Some((attempt, after)) => {
            page.next_attempt = after;
            let effect = TrashViewEffect::EmptyTrash {
                attempt,
                last_updated_at: page.trash_cursor,
            };
            *state = TrashViewState::Emptying { attempt, page };
            vec![effect]
        }
        None => {
            *state = restore(page);
            vec![]
        }
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step_trash_view(state: &mut TrashViewState, event: TrashViewEvent) -> Vec<TrashViewEffect> {
    use TrashViewEvent as E;
    use TrashViewState as S;
    let old = std::mem::take(state);
    match old {
        S::Loading { attempt, next_attempt } => match event {
            E::PageLoaded {
                attempt: a,
                trash_cursor,
                items,
                total,
                next_offset,
            } => {
                if a != attempt {
                    *state = S::Loading { attempt, next_attempt };
                    return vec![];
                }
                let page = TrashPageData {
                    trash_cursor,
                    items,
                    total,
                    next_offset,
                    next_attempt,
                };
                // An empty first page with a continuation is not an empty trash: the
                // producer skips unreadable rows (`crates/ente-sync/src/query.rs:608`
                // in `trash()`), so every scanned row can miss while more remain.
                // Auto-request the next page instead of stranding the user on the
                // empty state; a continuation that does not advance the offset
                // (`off == 0` here) falls through to Ready so a producer that makes
                // no progress cannot spin loads forever.
                if page.items.is_empty()
                    && let Some(off) = page.next_offset
                    && off != 0
                {
                    return start_loading_more(state, page, off, |page| S::Ready { page });
                }
                *state = S::Ready { page };
                vec![]
            }
            E::PageFailed { attempt: a } => {
                *state = if a == attempt {
                    let page = empty_page(0, next_attempt);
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
            // Mint afresh: a refresh supersedes the in-flight first page.
            E::LoadRequested => start_load(state, next_attempt, 0, || S::Loading { attempt, next_attempt }),
        },
        S::Ready { page } => match event {
            E::LoadRequested => {
                let next = page.next_attempt;
                start_load(state, next, 0, || S::Ready { page })
            }
            E::LoadMoreRequested => match page.next_offset {
                Some(offset) => start_loading_more(state, page, offset, |page| S::Ready { page }),
                None => {
                    *state = S::Ready { page };
                    vec![]
                }
            },
            E::EmptyTrashRequested => {
                // Gate on `total` (`CollectionHeader.tsx:935`), not loaded items.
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
                trash_cursor,
                items: more,
                total,
                next_offset,
            } => {
                if a != attempt {
                    *state = S::LoadingMore { page, offset, attempt };
                    return vec![];
                }
                if trash_cursor != page.trash_cursor {
                    // A sync landed between pages and the cursor moved: appending
                    // would widen the Empty trash cutoff (`last_updated_at`, the
                    // cursor page one was read under — `docs/design/trash-archive.md:102-104`)
                    // to files trashed after page one that the user never saw.
                    // Discard this continuation and restart the chain from page one.
                    let next = page.next_attempt;
                    return start_load(state, next, 0, || S::LoadingMore { page, offset, attempt });
                }
                let mut page = page;
                page.trash_cursor = trash_cursor;
                page.items.extend(more);
                page.total = total;
                page.next_offset = next_offset;
                // Still nothing readable and a continuation waits: keep paging in
                // this step (see the Loading arm), unless the offset did not
                // advance past the page just loaded, which would spin forever.
                if page.items.is_empty()
                    && let Some(off) = page.next_offset
                    && off != offset
                {
                    return start_loading_more(state, page, off, |page| S::Ready { page });
                }
                *state = S::Ready { page };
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
            E::LoadRequested => {
                let next = page.next_attempt;
                start_load(state, next, 0, || S::LoadingMore { page, offset, attempt })
            }
            E::LoadMoreRequested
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
            E::EmptyConfirmed => start_emptying(state, page, |page| S::ConfirmingEmpty { page }),
            E::EmptyDismissed => {
                *state = S::Ready { page };
                vec![]
            }
            E::LoadRequested => {
                let next = page.next_attempt;
                start_load(state, next, 0, || S::ConfirmingEmpty { page })
            }
            E::LoadMoreRequested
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
                    let page = empty_page(page.trash_cursor, page.next_attempt);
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
                    Some(offset) => start_loading_more(state, page, offset, |page| S::Failed { page, failed }),
                    None => {
                        *state = S::Failed { page, failed };
                        vec![]
                    }
                },
                // Reload instead of resending: emptying needs fresh confirmation.
                FailedOp::EmptyTrash => {
                    let next = page.next_attempt;
                    start_load(state, next, 0, || S::Failed { page, failed })
                }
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
