//! Engine-facing upload contract: [`UploadCommand`] in, [`UploadReply`] out.
//!
//! Types only: the pump owning an `ente_upload::Runner` lands in wiring slice U1
//! (`docs/design/upload.md`); until then [`not_wired_reply`] answers every command
//! terminally (Start: `Closed`/`TooManyFiles`; CreateCollection: `CollectionCreateFailed`;
//! Cancel/Retry/Dismiss: `UnknownSession`). Ids caller-minted, echoed verbatim. The pump
//! registers paths with `FileSource` under fresh `SourceId`s. No secrets, no `Debug`.
use std::path::PathBuf;

use ente_upload::{Failure, JobId, Outcome, Stage};

/// Files per `Start`. Runner jobs accumulate across sessions: the pump evicts on
/// [`UploadCommand::Dismiss`] and refuses oversized starts. Slice 4a lifts this.
pub const MAX_UPLOAD_FILES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UploadSession(u64);

impl UploadSession {
    pub const fn new(number: u64) -> Self {
        Self(number)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One file as the engine receives it; reopened per stage by stamp, so a replaced
/// path restarts its job instead of resuming stale ciphertext.
#[derive(Clone, PartialEq, Eq)]
pub struct UploadFileInput {
    pub job: JobId,
    pub path: PathBuf,
}

impl std::fmt::Debug for UploadFileInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Paths are private filenames; debug output carries the job identity only.
        f.debug_struct("UploadFileInput")
            .field("job", &self.job)
            .finish_non_exhaustive()
    }
}

/// Caller-minted correlation token for one create-collection request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CreateAttempt(u64);

impl CreateAttempt {
    pub const fn new(number: u64) -> Self {
        Self(number)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Permanently ineligible files (`index.ts:230-241` at rev `82415edd`): terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    Unsupported,
    ZeroSize,
    TooLarge,
}

pub struct UploadStart {
    pub session: UploadSession,
    pub collection_id: i64,
    pub files: Vec<UploadFileInput>,
}

/// `Retry { job: None }` retries every failed file; `Dismiss` evicts retained jobs.
pub enum UploadCommand {
    Start(UploadStart),
    CreateCollection { attempt: CreateAttempt, name: String },
    Cancel { session: UploadSession },
    Retry { session: UploadSession, job: Option<JobId> },
    Dismiss { session: UploadSession },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadRefusal {
    Closed,
    /// `Start` carried `count` files, over [`MAX_UPLOAD_FILES`]; nothing was admitted.
    TooManyFiles {
        count: usize,
    },
    /// Cancel/Retry/Dismiss named a session the pump does not hold.
    UnknownSession,
}

/// Replies mirroring `ente_upload::Event` minus `Queued`: one terminal reply per job;
/// per-stage `Progress` coalesced at the pump; ineligible files are `Skipped`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadReply {
    Progress {
        session: UploadSession,
        job: JobId,
        stage: Stage,
        done: u64,
        total: u64,
    },
    Finished {
        session: UploadSession,
        job: JobId,
        outcome: Outcome,
    },
    Failed {
        session: UploadSession,
        job: JobId,
        reason: Failure,
    },
    Skipped {
        session: UploadSession,
        job: JobId,
        reason: SkipReason,
    },
    Cancelled {
        session: UploadSession,
        job: JobId,
    },
    Unresolved {
        session: UploadSession,
        job: JobId,
        reason: Failure,
    },
    Exhausted {
        session: UploadSession,
        job: JobId,
    },
    /// `job: None` refuses the whole session; `Some(job)` refuses one file.
    Refused {
        session: UploadSession,
        job: Option<JobId>,
        reason: UploadRefusal,
    },
    CollectionCreated {
        attempt: CreateAttempt,
        collection_id: i64,
    },
    CollectionCreateFailed {
        attempt: CreateAttempt,
    },
}

pub(crate) fn not_wired_reply(command: &UploadCommand) -> UploadReply {
    match command {
        UploadCommand::Start(start) => UploadReply::Refused {
            session: start.session,
            job: None,
            reason: if start.files.len() > MAX_UPLOAD_FILES {
                UploadRefusal::TooManyFiles {
                    count: start.files.len(),
                }
            } else {
                UploadRefusal::Closed
            },
        },
        UploadCommand::CreateCollection { attempt, .. } => UploadReply::CollectionCreateFailed { attempt: *attempt },
        UploadCommand::Cancel { session } => UploadReply::Refused {
            session: *session,
            job: None,
            reason: UploadRefusal::UnknownSession,
        },
        UploadCommand::Retry { session, job } => UploadReply::Refused {
            session: *session,
            job: *job,
            reason: UploadRefusal::UnknownSession,
        },
        UploadCommand::Dismiss { session } => UploadReply::Refused {
            session: *session,
            job: None,
            reason: UploadRefusal::UnknownSession,
        },
    }
}
