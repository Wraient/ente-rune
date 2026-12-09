//! Types for the file-operations and trash-view machines ([`crate::step`]).
//! Official flow at rev `82415edd`: Move to trash asks first
//! (`dialog-attributes.tsx:5`), Delete permanently asks first
//! (`use-file-context-actions.ts:76`), Restore opens the collection selector
//! with no confirmation (`use-file-context-actions.ts:90`), Archive/Unarchive
//! files act at once (`utils/file/index.ts:104`), Empty trash asks first and
//! its button shows only for a non-empty trash
//! (`CollectionHeader.tsx:354,935`). Only owned files are ever handed in
//! (`use-selected-file-operations.ts:204`). Foreign or stale engine replies
//! change nothing.

use ente_sync::{LibraryVisibility, MutateReply, TrashItem};

/// Next attempt to mint, plus its successor; `None` at exhaustion (attempt 0
/// is never minted).
pub(crate) fn mint(next: u64) -> Option<(u64, u64)> {
    Some((next, next.checked_add(1)?))
}

/// The two operations behind a confirmation dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmKind {
    MoveToTrash,
    DeletePermanently,
}

/// One operation awaiting its engine answer. Variants carry only the data
/// valid for that operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingOp {
    MoveToTrash {
        files: Vec<i64>,
    },
    DeletePermanently {
        files: Vec<i64>,
    },
    Restore {
        files: Vec<i64>,
        destination: i64,
    },
    SetFileVisibility {
        files: Vec<i64>,
        visibility: LibraryVisibility,
    },
}

/// Selection operations over files: trash, permanent delete, restore and
/// file archive. Album archive lives in `ente-feature-albums` (T3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileOpsState {
    Idle {
        next_attempt: u64,
    },
    /// A confirmation dialog is open; dismissing loses nothing.
    Confirming {
        kind: ConfirmKind,
        files: Vec<i64>,
        next_attempt: u64,
    },
    /// The restore destination selector is open.
    ChoosingDestination {
        files: Vec<i64>,
        next_attempt: u64,
    },
    /// The engine holds the live attempt; only its reply applies.
    Pending {
        attempt: u64,
        op: PendingOp,
        next_attempt: u64,
    },
    /// The live attempt failed; Retry re-sends the same operation afresh.
    Failed {
        op: PendingOp,
        next_attempt: u64,
    },
}

impl Default for FileOpsState {
    fn default() -> Self {
        Self::Idle { next_attempt: 1 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileOpsEvent {
    MoveToTrashRequested { files: Vec<i64> },
    DeletePermanentlyRequested { files: Vec<i64> },
    RestoreRequested { files: Vec<i64> },
    ArchiveFilesRequested { files: Vec<i64> },
    UnarchiveFilesRequested { files: Vec<i64> },
    DestinationChosen { collection: i64 },
    DestinationCancelled,
    ConfirmAccepted,
    ConfirmDismissed,
    EngineReply(MutateReply),
    RetryRequested,
    FailureDismissed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileOpsEffect {
    MoveToTrash {
        attempt: u64,
        files: Vec<i64>,
    },
    DeletePermanently {
        attempt: u64,
        files: Vec<i64>,
    },
    Restore {
        attempt: u64,
        collection: i64,
        files: Vec<i64>,
    },
    SetFileVisibility {
        attempt: u64,
        files: Vec<i64>,
        visibility: LibraryVisibility,
    },
}

pub(crate) fn effect_for(attempt: u64, op: &PendingOp) -> FileOpsEffect {
    match op {
        PendingOp::MoveToTrash { files } => FileOpsEffect::MoveToTrash {
            attempt,
            files: files.clone(),
        },
        PendingOp::DeletePermanently { files } => FileOpsEffect::DeletePermanently {
            attempt,
            files: files.clone(),
        },
        PendingOp::Restore { files, destination } => FileOpsEffect::Restore {
            attempt,
            collection: *destination,
            files: files.clone(),
        },
        PendingOp::SetFileVisibility { files, visibility } => FileOpsEffect::SetFileVisibility {
            attempt,
            files: files.clone(),
            visibility: *visibility,
        },
    }
}

/// How a reply answers the pending operation: its own success, its failure,
/// or not ours at all (foreign attempt, or a success kind that does not match
/// the operation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplyClass {
    Succeeded,
    Failed,
}

pub(crate) fn classify(reply: MutateReply, attempt: u64, op: &PendingOp) -> Option<ReplyClass> {
    use MutateReply as R;
    match reply {
        R::MovedToTrash { attempt: a } if a == attempt && matches!(op, PendingOp::MoveToTrash { .. }) => {
            Some(ReplyClass::Succeeded)
        }
        R::DeletedPermanently { attempt: a } if a == attempt && matches!(op, PendingOp::DeletePermanently { .. }) => {
            Some(ReplyClass::Succeeded)
        }
        R::Restored { attempt: a, .. } if a == attempt && matches!(op, PendingOp::Restore { .. }) => {
            Some(ReplyClass::Succeeded)
        }
        R::FileVisibilitySet { attempt: a } if a == attempt && matches!(op, PendingOp::SetFileVisibility { .. }) => {
            Some(ReplyClass::Succeeded)
        }
        R::TrashEmptied { .. } | R::CollectionVisibilitySet { .. } => None,
        R::Failed { attempt: a, .. } | R::Refused { attempt: a, .. } if a == attempt => Some(ReplyClass::Failed),
        R::MovedToTrash { .. }
        | R::DeletedPermanently { .. }
        | R::Restored { .. }
        | R::FileVisibilitySet { .. }
        | R::Failed { .. }
        | R::Refused { .. } => None,
    }
}

/// Which load or mutation a [`TrashViewState::Failed`] retries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailedOp {
    LoadFirstPage,
    LoadMore,
    EmptyTrash,
}

/// One loaded page set plus typing for the next attempt. Carried unchanged
/// through the confirm/empty/failure states so dismissing restores `Ready`
/// exactly.
#[derive(Clone, Debug, PartialEq)]
pub struct TrashPageData {
    pub items: Vec<TrashItem>,
    pub total: u64,
    pub next_offset: Option<usize>,
    pub next_attempt: u64,
}

/// The Trash screen: paged trash rows plus Empty trash. Page answers arrive
/// from the host loader running `Query::Trash`; mutations answer through the
/// engine. Each tile's days-left label formats its `delete_by` relative to
/// now (official `FileList.tsx:1215,1278`).
#[derive(Clone, Debug, PartialEq)]
pub enum TrashViewState {
    Loading {
        attempt: u64,
        next_attempt: u64,
    },
    Ready {
        page: TrashPageData,
    },
    LoadingMore {
        page: TrashPageData,
        offset: usize,
        attempt: u64,
    },
    /// The Empty trash confirmation is open; dismissing restores `Ready`.
    ConfirmingEmpty {
        page: TrashPageData,
    },
    Emptying {
        attempt: u64,
        page: TrashPageData,
    },
    Failed {
        page: TrashPageData,
        failed: FailedOp,
    },
}

impl Default for TrashViewState {
    fn default() -> Self {
        Self::Loading {
            attempt: 1,
            next_attempt: 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrashViewEvent {
    LoadRequested,
    LoadMoreRequested,
    PageLoaded {
        attempt: u64,
        items: Vec<TrashItem>,
        total: u64,
        next_offset: Option<usize>,
    },
    PageFailed {
        attempt: u64,
    },
    EmptyTrashRequested,
    EmptyConfirmed,
    EmptyDismissed,
    EngineReply(MutateReply),
    RetryRequested,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrashViewEffect {
    LoadTrashPage { attempt: u64, offset: usize },
    EmptyTrash { attempt: u64 },
}
