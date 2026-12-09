//! Upload session machine ([`UploadUiState`]/event/effect + `step` in [`crate::step`]).
//! Official flow at rev `82415edd`: button disabled while uploading (`PhotosNavigationShell.tsx:469`);
//! drop to writable active album uploads directly, else selector (`Upload.tsx:556-589`); phases
//! from per-file states (`index.ts:227-228`); Stop confirms unless done (`UploadProgress.tsx:62`);
//! Retry-failed resets only retryable (`UploadProgressDetails.tsx:205-208`). Foreign replies ignored.

use std::path::PathBuf;

use ente_sync::{MAX_UPLOAD_FILES, SkipReason, UploadFileInput, UploadRefusal, UploadReply, UploadSession};
use ente_upload::{Failure, JobId, Outcome, Stage};

#[derive(Clone, Debug, PartialEq)]
pub enum FileUiState {
    Pending,
    Uploading { stage: Stage, done: u64, total: u64 },
    Finished { outcome: Outcome },
    Failed { reason: Failure },
    Skipped { reason: SkipReason },
    Refused { reason: UploadRefusal },
    Cancelled,
    Unresolved { reason: Failure },
    Exhausted,
}

impl FileUiState {
    /// Settled files never wait again; `Unresolved` settles display but stays retryable.
    pub fn settled(&self) -> bool {
        matches!(
            self,
            Self::Finished { .. }
                | Self::Failed { .. }
                | Self::Skipped { .. }
                | Self::Refused { .. }
                | Self::Cancelled
                | Self::Unresolved { .. }
                | Self::Exhausted
        )
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Failed { .. } | Self::Refused { .. } | Self::Unresolved { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UploadFileUi {
    pub path: PathBuf,
    pub job: JobId,
    pub state: FileUiState,
}

/// Choice-surface phase; `Creating` answers apply only for the minted attempt.
#[derive(Clone, Debug, PartialEq)]
pub enum ChoicePhase {
    Choosing,
    Creating { name: String, attempt: u64 },
    Failed { name: String },
}

/// `next_session` rides pre-start states; advances at session start (creates consume
/// one id too). The picker is modal/shell-owned: its answer lands in `Idle`.
#[derive(Clone, Debug, PartialEq)]
pub enum UploadUiState {
    Idle {
        next_session: u64,
    },
    ChoosingCollection {
        next_session: u64,
        sources: Vec<PathBuf>,
        phase: ChoicePhase,
    },
    Uploading {
        session: UploadSession,
        next_session: u64,
        collection: i64,
        files: Vec<UploadFileUi>,
    },
    /// The Stop confirmation dialog is open; dismissing restores `Uploading` exactly.
    ConfirmingStop {
        session: UploadSession,
        next_session: u64,
        collection: i64,
        files: Vec<UploadFileUi>,
    },
    Cancelling {
        session: UploadSession,
        next_session: u64,
        collection: i64,
        files: Vec<UploadFileUi>,
    },
    /// Every file settled. The panel offers Retry (failed files) or Close.
    Done {
        session: UploadSession,
        next_session: u64,
        collection: i64,
        files: Vec<UploadFileUi>,
    },
}

impl Default for UploadUiState {
    fn default() -> Self {
        Self::Idle { next_session: 1 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum UploadUiEvent {
    UploadRequested,
    PickerChosen {
        paths: Vec<PathBuf>,
    },
    FilesDropped {
        paths: Vec<PathBuf>,
        active_collection: Option<i64>,
    },
    CollectionChosen {
        collection: i64,
    },
    NewAlbumNamed {
        name: String,
    },
    CollectionCreated {
        attempt: u64,
        collection: i64,
    },
    CollectionCreateFailed {
        attempt: u64,
    },
    CollectionSelectorCancelled,
    EngineReply(UploadReply),
    CancelRequested,
    StopConfirmed,
    StopDismissed,
    RetryRequested,
    CloseRequested,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UploadUiEffect {
    OpenFilePicker,
    CreateCollection {
        attempt: u64,
        name: String,
    },
    StartSession {
        session: UploadSession,
        collection: i64,
        files: Vec<UploadFileInput>,
    },
    CancelSession {
        session: UploadSession,
    },
    RetrySession {
        session: UploadSession,
        job: Option<JobId>,
    },
    DismissSession {
        session: UploadSession,
    },
}

fn job_at(session: UploadSession, index: usize) -> JobId {
    JobId::new(
        session
            .get()
            .saturating_mul(MAX_UPLOAD_FILES as u64)
            .saturating_add(index as u64 + 1),
    )
}

/// Session id for `next_session` plus its successor, or `None` at exhaustion.
pub(crate) fn mint(next_session: u64) -> Option<(UploadSession, u64)> {
    Some((UploadSession::new(next_session), next_session.checked_add(1)?))
}

/// Enters `Uploading` with the start effect, or restores via `restore` at exhaustion.
pub(crate) fn start_upload(
    state: &mut UploadUiState,
    next_session: u64,
    collection: i64,
    sources: Vec<PathBuf>,
    restore: impl FnOnce(Vec<PathBuf>) -> UploadUiState,
) -> Vec<UploadUiEffect> {
    let Some((session, after)) = mint(next_session) else {
        *state = restore(sources);
        return vec![];
    };
    let files: Vec<UploadFileUi> = sources
        .into_iter()
        .enumerate()
        .map(|(index, path)| UploadFileUi {
            path,
            job: job_at(session, index),
            state: FileUiState::Pending,
        })
        .collect();
    let effect = UploadUiEffect::StartSession {
        session,
        collection,
        files: files
            .iter()
            .map(|f| UploadFileInput {
                job: f.job,
                path: f.path.clone(),
            })
            .collect(),
    };
    *state = UploadUiState::Uploading {
        session,
        next_session: after,
        collection,
        files,
    };
    vec![effect]
}

/// Applies one reply (unknown/settled ignore it). Progress is per-stage: a new stage
/// re-bases on its own total; within a stage it must advance on the same total.
fn apply_reply(files: &mut [UploadFileUi], reply: UploadReply) {
    use UploadReply as R;
    match reply {
        R::Refused { job: None, reason, .. } => {
            for file in files.iter_mut() {
                if !file.state.settled() {
                    file.state = FileUiState::Refused { reason };
                }
            }
        }
        R::Refused {
            job: Some(job), reason, ..
        } => set_unsettled(files, job, FileUiState::Refused { reason }),
        R::Progress {
            job,
            stage,
            done,
            total,
            ..
        } => {
            if let Some(file) = files.iter_mut().find(|f| f.job == job) {
                let accept = match &file.state {
                    FileUiState::Pending => total > 0,
                    FileUiState::Uploading {
                        stage: prev_stage,
                        done: p,
                        total: t,
                    } => (stage != *prev_stage && total > 0) || (stage == *prev_stage && total == *t && done > *p),
                    FileUiState::Finished { .. }
                    | FileUiState::Failed { .. }
                    | FileUiState::Skipped { .. }
                    | FileUiState::Refused { .. }
                    | FileUiState::Cancelled
                    | FileUiState::Unresolved { .. }
                    | FileUiState::Exhausted => false,
                };
                if accept {
                    file.state = FileUiState::Uploading { stage, done, total };
                }
            }
        }
        R::Finished { job, outcome, .. } => set_unsettled(files, job, FileUiState::Finished { outcome }),
        // Permanent ineligibility is terminal Skipped, never retryable Failed.
        R::Failed {
            job,
            reason: Failure::Unsupported,
            ..
        } => set_unsettled(
            files,
            job,
            FileUiState::Skipped {
                reason: SkipReason::Unsupported,
            },
        ),
        R::Failed { job, reason, .. } => set_unsettled(files, job, FileUiState::Failed { reason }),
        R::Skipped { job, reason, .. } => set_unsettled(files, job, FileUiState::Skipped { reason }),
        R::CollectionCreated { .. } | R::CollectionCreateFailed { .. } => {}
        R::Cancelled { job, .. } => set_unsettled(files, job, FileUiState::Cancelled),
        R::Unresolved { job, reason, .. } => set_unsettled(files, job, FileUiState::Unresolved { reason }),
        R::Exhausted { job, .. } => set_unsettled(files, job, FileUiState::Exhausted),
    }
}

fn set_unsettled(files: &mut [UploadFileUi], job: JobId, state: FileUiState) {
    if let Some(file) = files.iter_mut().find(|f| f.job == job)
        && !file.state.settled()
    {
        file.state = state;
    }
}

fn all_settled(files: &[UploadFileUi]) -> bool {
    !files.is_empty() && files.iter().all(|f| f.state.settled())
}

pub(crate) fn reset_retryable(files: &mut [UploadFileUi]) -> bool {
    let mut reset = false;
    for file in files.iter_mut() {
        if file.state.retryable() {
            file.state = FileUiState::Pending;
            reset = true;
        }
    }
    reset
}

/// Applies a reply in one session state, promoting to `Done` when all settle.
pub(crate) fn settle(
    session: UploadSession,
    next_session: u64,
    collection: i64,
    mut files: Vec<UploadFileUi>,
    reply: UploadReply,
    rebuild: impl FnOnce(UploadSession, u64, i64, Vec<UploadFileUi>) -> UploadUiState,
) -> UploadUiState {
    let belongs = match &reply {
        UploadReply::Progress { session: s2, .. }
        | UploadReply::Finished { session: s2, .. }
        | UploadReply::Failed { session: s2, .. }
        | UploadReply::Skipped { session: s2, .. }
        | UploadReply::Cancelled { session: s2, .. }
        | UploadReply::Unresolved { session: s2, .. }
        | UploadReply::Exhausted { session: s2, .. }
        | UploadReply::Refused { session: s2, .. } => *s2 == session,
        UploadReply::CollectionCreated { .. } | UploadReply::CollectionCreateFailed { .. } => false,
    };
    if belongs {
        apply_reply(&mut files, reply);
        if all_settled(&files) {
            return UploadUiState::Done {
                session,
                next_session,
                collection,
                files,
            };
        }
    }
    rebuild(session, next_session, collection, files)
}
