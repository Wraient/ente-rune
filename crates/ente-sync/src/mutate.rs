//! Write commands for library mutations: trash, permanent delete, restore and
//! visibility (archive). One terminal [`MutateReply`] per admitted request,
//! echoing the caller-minted attempt; only the reply carrying the live attempt
//! applies.
//!
//! This is the contract only (interface PR, `docs/design/trash-archive.md`):
//! the runner answers every request with [`MutateReply::Refused`] `Closed`
//! until slice T1 lands the real store/network work, and no product code sends
//! one yet, so nothing can hang.
//!
//! Official endpoints at rev `82415edd`: `POST /files/trash`
//! (`collection.ts:783`), `POST /trash/delete` (`collection.ts:801`),
//! `POST /trash/empty` (`trash.ts:139`), `POST /collections/restore-files`
//! (`collection.ts:415`), `PUT /files/magic-metadata` (`file.ts:86`) and
//! `PUT /collections/magic-metadata` / `…/sharee-magic-metadata`
//! (`collection.ts:1067,1119`). Requests carry file ids only; the engine
//! resolves each file's collection and keys from the replica.

/// Archive visibility a mutation can set. `Hidden` is deliberately absent:
/// this contract covers trash and archive only (`docs/design/trash-archive.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryVisibility {
    Visible,
    Archived,
}

/// One library mutation. `attempt` is caller-minted and echoed verbatim by the
/// reply. The engine batches large file lists internally (official batch size
/// 1,000, `file.ts:19`); a failure stops later batches while earlier ones stay
/// committed, and the following trash/collection sync reconciles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MutateRequest {
    /// Files leave every album for the trash (`/files/trash`).
    MoveToTrash { attempt: u64, files: Vec<i64> },
    /// Files in trash are permanently deleted (`/trash/delete`).
    DeletePermanently { attempt: u64, files: Vec<i64> },
    /// The whole trash is permanently deleted (`/trash/empty`). No timestamp
    /// rides along: the engine reads its own trash cursor, the value the
    /// official client posts as `lastUpdatedAt` (`trash.ts:140`).
    EmptyTrash { attempt: u64 },
    /// Trashed files return to `collection` (`/collections/restore-files`); the
    /// engine re-wraps each file key under that collection's key.
    Restore {
        attempt: u64,
        collection: i64,
        files: Vec<i64>,
    },
    /// Set individually archived/visible on files (`/files/magic-metadata`).
    SetFileVisibility {
        attempt: u64,
        files: Vec<i64>,
        visibility: LibraryVisibility,
    },
    /// Set archived/visible on one album (`/collections/magic-metadata`, or the
    /// sharee route when the album is not owned).
    SetCollectionVisibility {
        attempt: u64,
        collection: i64,
        visibility: LibraryVisibility,
    },
}

impl MutateRequest {
    pub fn attempt(&self) -> u64 {
        match self {
            Self::MoveToTrash { attempt, .. }
            | Self::DeletePermanently { attempt, .. }
            | Self::EmptyTrash { attempt }
            | Self::Restore { attempt, .. }
            | Self::SetFileVisibility { attempt, .. }
            | Self::SetCollectionVisibility { attempt, .. } => *attempt,
        }
    }
}

/// Why an admitted mutation failed. The class is all the UI acts on; raw
/// transport/server text stays in the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutateFailure {
    /// Worth retrying unchanged (network, 5xx, throttling).
    Transient,
    /// Retrying unchanged cannot succeed (version conflict, not owned).
    Permanent,
}

/// Why a request was refused before any work started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutateRefusal {
    /// No session, or the mutation runner is not wired yet (interface stub).
    Closed,
}

/// The one terminal answer to a [`MutateRequest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutateReply {
    MovedToTrash { attempt: u64 },
    DeletedPermanently { attempt: u64 },
    TrashEmptied { attempt: u64 },
    Restored { attempt: u64, collection: i64 },
    FileVisibilitySet { attempt: u64 },
    CollectionVisibilitySet { attempt: u64, collection: i64 },
    Failed { attempt: u64, reason: MutateFailure },
    Refused { attempt: u64, reason: MutateRefusal },
}

impl MutateReply {
    pub fn attempt(&self) -> u64 {
        match self {
            Self::MovedToTrash { attempt }
            | Self::DeletedPermanently { attempt }
            | Self::TrashEmptied { attempt }
            | Self::Restored { attempt, .. }
            | Self::FileVisibilitySet { attempt }
            | Self::CollectionVisibilitySet { attempt, .. }
            | Self::Failed { attempt, .. }
            | Self::Refused { attempt, .. } => *attempt,
        }
    }
}

/// Dispatches one write request. Interface stub: every request is refused
/// terminally until slice T1 replaces this with the real work.
pub(crate) fn handle(request: &MutateRequest) -> Vec<MutateReply> {
    vec![MutateReply::Refused {
        attempt: request.attempt(),
        reason: MutateRefusal::Closed,
    }]
}
