//! Engine-facing upload contract: [`UploadCommand`] in, [`UploadReply`] out.
//!
//! Types only: the pump owning an `ente_upload::Runner` lands in wiring slice U1
//! (`docs/design/upload.md`); until then every command is answered terminally with
//! [`UploadRefusal::Closed`] via [`not_wired_reply`]. Ids are caller-minted and
//! echoed verbatim. The pump registers each path with `FileSource` under a fresh
//! `SourceId` and derives titles from file names. No secrets, no `Debug`.
use std::path::PathBuf;

use ente_upload::{Failure, JobId, Outcome, Stage};

/// Jobs held per session in memory by the runner (`ente_upload::MAX_JOBS`); the durable
/// journal spill that lifts this bound is slice 4a. A larger `Start` is refused whole.
pub const MAX_UPLOAD_FILES: usize = 64;

/// One user upload session: one destination collection and its files.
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

/// One file as the engine receives it. The pump reopens `path` per stage through the
/// registered `FileSource`; a path replaced between stages is detected by stamp and
/// restarts the job, never resumed against stale ciphertext.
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

/// Start one session uploading `files` into `collection_id`.
pub struct UploadStart {
    pub session: UploadSession,
    pub collection_id: i64,
    pub files: Vec<UploadFileInput>,
}

/// Commands for the upload pump. `Retry` with `job: None` retries every failed file
/// (the official panel's Retry-failed action); `Some(job)` retries one file.
pub enum UploadCommand {
    Start(UploadStart),
    Cancel { session: UploadSession },
    Retry { session: UploadSession, job: Option<JobId> },
}

/// Why the engine refused a command before any job ran. Runner refusals past admission
/// (`DuplicateJob`, `OversizedJob`) are pump-internal and map onto `Closed` here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadRefusal {
    Closed,
    /// `Start` carried more than [`MAX_UPLOAD_FILES`] files.
    TooManyFiles,
    /// Cancel/Retry named a session the pump does not hold.
    UnknownSession,
}

/// Per-job replies, mirroring `ente_upload::Event` minus `Queued` (the UI's pending
/// state covers it). Every admitted job receives exactly one terminal reply
/// (`Finished`, `Failed`, `Cancelled`, `Unresolved` or `Exhausted`); `Progress` is
/// coalesced at the pump and `Refused` settles admission failures.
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
}

/// Interface-stub answer (terminal); slice U1 replaces it with the real pump.
pub(crate) fn not_wired_reply(command: &UploadCommand) -> UploadReply {
    match command {
        UploadCommand::Start(start) => UploadReply::Refused {
            session: start.session,
            job: None,
            reason: UploadRefusal::Closed,
        },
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
    }
}
