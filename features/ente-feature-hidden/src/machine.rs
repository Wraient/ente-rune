//! Hidden-gate and hidden-operations types ([`crate::step`]); official flow at rev
//! `82415edd`: entering Hidden re-authenticates when the last authentication is over
//! five minutes old (`helpers.ts:35-55`, `use-album-actions.ts:54-63`); Hide acts at
//! once (`SelectedFileOptions.tsx:229`, `utils/file/index.ts:110-118`); Unhide opens
//! the destination selector (`SelectedFileOptions.tsx:231-237`); album hide/unhide
//! act at once (`CollectionHeader.tsx:486-502`).

use ente_sync::{LibraryVisibility, MutateReply};

/// Next attempt plus successor; `None` at exhaustion (0 is never minted).
pub(crate) fn mint(next: u64) -> Option<(u64, u64)> {
    Some((next, next.checked_add(1)?))
}

/// One selected file: id plus owner, so only the signed-in user's files dispatch
/// (official `selectedOwnCount` filter, `use-selected-file-operations.ts:204`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionFile {
    pub id: i64,
    pub owner_id: i64,
}

/// The owned ids of a selection, in selection order.
pub(crate) fn owned_ids(files: &[SelectionFile], user_id: i64) -> Vec<i64> {
    files.iter().filter(|f| f.owner_id == user_id).map(|f| f.id).collect()
}

/// How long an authentication opens Hidden: five minutes (`helpers.ts:45`).
pub const AUTH_WINDOW_MICROS: i64 = 5 * 60 * 1_000_000;

/// Gate on entering the Hidden section. The shell owns the clock and the
/// password dialog; this machine owns only the lock decision, so no secret
/// ever enters a state, event or effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenGateState {
    /// Hidden is closed; entering asks for re-authentication.
    Locked { next_attempt: u64 },
    /// A re-authentication prompt is open under `attempt`; a failed answer
    /// stays here so the dialog can retry the password in place.
    Prompting { attempt: u64, next_attempt: u64 },
    /// Hidden was opened by an authentication at `authenticated_at`
    /// (host-clock epoch microseconds); re-entry within
    /// [`AUTH_WINDOW_MICROS`] needs no new prompt.
    Unlocked { authenticated_at: i64, next_attempt: u64 },
}

impl Default for HiddenGateState {
    fn default() -> Self {
        Self::Locked { next_attempt: 1 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiddenGateEvent {
    /// Enter Hidden was requested at `now_micros`. `already_inside` mirrors
    /// the official `albumMode != "hidden-albums"` condition
    /// (`use-album-actions.ts:59`) and is honored only in `Unlocked`:
    /// inside Hidden, re-entry never re-prompts; Locked/Prompting ignore it.
    EnterRequested { now_micros: i64, already_inside: bool },
    /// The password dialog answered the live attempt.
    ReauthAnswered { attempt: u64, ok: bool, now_micros: i64 },
    /// The dialog was dismissed for the live attempt.
    ReauthDismissed { attempt: u64 },
    /// Hidden was left by navigation. An open prompt closes; a completed
    /// authentication keeps its timestamp (official `lastAuthentication`
    /// persists), so re-entry inside the window does not re-prompt.
    ExitRequested,
    /// The session ended (sign-out): any authentication is forgotten.
    SessionEnded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiddenGateEffect {
    /// Open the re-authentication dialog for `attempt`.
    RequestReauth { attempt: u64 },
    /// The gate is open: the shell navigates to Hidden.
    EnterHidden,
}

/// One operation awaiting its engine answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingOp {
    HideFiles {
        files: Vec<i64>,
    },
    UnhideFiles {
        files: Vec<i64>,
        destination: i64,
    },
    SetAlbumVisibility {
        collection: i64,
        visibility: LibraryVisibility,
    },
}

/// Hide/unhide operations over files and albums; the file-operation shape of
/// the trash feature's `FileOpsState`, without trash/restore.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenOpsState {
    Idle {
        next_attempt: u64,
    },
    /// The unhide destination selector is open under `selector`; only a
    /// `DestinationChosen` echoing it applies, so a cancelled selector can
    /// never deliver its choice into a later selection.
    ChoosingDestination {
        files: Vec<i64>,
        selector: u64,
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

impl Default for HiddenOpsState {
    fn default() -> Self {
        Self::Idle { next_attempt: 1 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenOpsEvent {
    HideFilesRequested { files: Vec<SelectionFile>, user_id: i64 },
    UnhideFilesRequested { files: Vec<SelectionFile>, user_id: i64 },
    DestinationChosen { selector: u64, collection: i64 },
    DestinationCancelled,
    HideAlbumRequested { collection: i64 },
    UnhideAlbumRequested { collection: i64 },
    EngineReply(MutateReply),
    RetryRequested,
    FailureDismissed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenOpsEffect {
    HideFiles {
        attempt: u64,
        files: Vec<i64>,
    },
    UnhideFiles {
        attempt: u64,
        collection: i64,
        files: Vec<i64>,
    },
    SetCollectionVisibility {
        attempt: u64,
        collection: i64,
        visibility: LibraryVisibility,
    },
}

pub(crate) fn effect_for(attempt: u64, op: &PendingOp) -> HiddenOpsEffect {
    match op {
        PendingOp::HideFiles { files } => HiddenOpsEffect::HideFiles {
            attempt,
            files: files.clone(),
        },
        PendingOp::UnhideFiles { files, destination } => HiddenOpsEffect::UnhideFiles {
            attempt,
            collection: *destination,
            files: files.clone(),
        },
        PendingOp::SetAlbumVisibility { collection, visibility } => HiddenOpsEffect::SetCollectionVisibility {
            attempt,
            collection: *collection,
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
        R::FilesHidden { .. } if matches!(op, PendingOp::HideFiles { .. }) => Some(ReplyClass::Succeeded),
        R::FilesUnhidden { .. } if matches!(op, PendingOp::UnhideFiles { .. }) => Some(ReplyClass::Succeeded),
        R::CollectionVisibilitySet { .. } if matches!(op, PendingOp::SetAlbumVisibility { .. }) => {
            Some(ReplyClass::Succeeded)
        }
        R::FilesHidden { .. }
        | R::FilesUnhidden { .. }
        | R::CollectionVisibilitySet { .. }
        | R::MovedToTrash { .. }
        | R::DeletedPermanently { .. }
        | R::TrashEmptied { .. }
        | R::Restored { .. }
        | R::FileVisibilitySet { .. } => None,
    }
}
