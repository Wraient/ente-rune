//! File-operations and trash-view types ([`crate::step`]); official flow at rev `82415edd`:
//! Move/Delete permanently ask first
//! (`dialog-attributes.tsx:5`, `use-file-context-actions.ts:76`); Restore opens the selector (`use-file-context-actions.ts:90`); Archive/Unarchive act at once (`utils/file/index.ts:104`); Empty trash asks (`CollectionHeader.tsx:354,935`).

use ente_sync::{LibraryVisibility, MutateReply, TrashItem};

/// Next attempt plus successor; `None` at exhaustion (0 is never minted).
pub(crate) fn mint(next: u64) -> Option<(u64, u64)> {
    Some((next, next.checked_add(1)?))
}

/// One selected file: id plus owner, so only the signed-in user's files dispatch (`use-selected-file-operations.ts:204`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionFile {
    pub id: i64,
    pub owner_id: i64,
}

/// The owned ids of a selection, in selection order.
pub(crate) fn owned_ids(files: &[SelectionFile], user_id: i64) -> Vec<i64> {
    files.iter().filter(|f| f.owner_id == user_id).map(|f| f.id).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmKind {
    MoveToTrash,
    DeletePermanently,
}

/// One operation awaiting its engine answer.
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

/// Selection operations over files; album archive lives in T3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileOpsState {
    Idle {
        next_attempt: u64,
    },
    /// Confirmation dialog open; dismissing loses nothing.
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
    /// Engine holds the live attempt; only its reply applies.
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
    MoveToTrashRequested { files: Vec<SelectionFile>, user_id: i64 },
    DeletePermanentlyRequested { files: Vec<SelectionFile>, user_id: i64 },
    RestoreRequested { files: Vec<SelectionFile>, user_id: i64 },
    ArchiveFilesRequested { files: Vec<SelectionFile>, user_id: i64 },
    UnarchiveFilesRequested { files: Vec<SelectionFile>, user_id: i64 },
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

/// How a reply answers the pending operation: success, failure, or not ours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplyClass {
    Succeeded,
    Failed,
}

pub(crate) fn classify(reply: MutateReply, attempt: u64, op: &PendingOp) -> Option<ReplyClass> {
    if reply.attempt() != attempt {
        return None;
    }
    use MutateReply as R;
    match reply {
        R::Failed { .. } | R::Refused { .. } => Some(ReplyClass::Failed),
        R::MovedToTrash { .. } if matches!(op, PendingOp::MoveToTrash { .. }) => Some(ReplyClass::Succeeded),
        R::DeletedPermanently { .. } if matches!(op, PendingOp::DeletePermanently { .. }) => {
            Some(ReplyClass::Succeeded)
        }
        R::Restored { .. } if matches!(op, PendingOp::Restore { .. }) => Some(ReplyClass::Succeeded),
        R::FileVisibilitySet { .. } if matches!(op, PendingOp::SetFileVisibility { .. }) => Some(ReplyClass::Succeeded),
        R::MovedToTrash { .. }
        | R::DeletedPermanently { .. }
        | R::Restored { .. }
        | R::FileVisibilitySet { .. }
        | R::TrashEmptied { .. }
        | R::CollectionVisibilitySet { .. }
        | R::FilesHidden { .. }
        | R::FilesUnhidden { .. } => None,
    }
}

/// Which load or mutation a [`TrashViewState::Failed`] retries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailedOp {
    LoadFirstPage,
    LoadMore,
    EmptyTrash,
}

/// Loaded pages plus next-attempt typing, carried through confirm/empty/failure.
#[derive(Clone, Debug, PartialEq)]
pub struct TrashPageData {
    /// Trash cursor the pages were read under; Empty trash posts it as cutoff.
    pub trash_cursor: i64,
    pub items: Vec<TrashItem>,
    pub total: u64,
    pub next_offset: Option<usize>,
    pub next_attempt: u64,
}

/// Trash screen over `Query::Trash` pages; labels format `delete_by` relative to now (`FileList.tsx:1215,1278`).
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
        trash_cursor: i64,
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
    EmptyTrash { attempt: u64, last_updated_at: i64 },
}
