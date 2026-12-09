//! The user-facing upload session: picker/drop intake, album choice, progress,
//! stop confirmation and retry — as one explicit machine, [`step`].
//!
//! Mirrors the official flow at ente rev `82415edd`: button disabled while
//! uploading (`PhotosNavigationShell.tsx:469`); drop onto a writable active album
//! uploads directly, else the collection selector opens (`Upload.tsx:556-589`);
//! phases derive from per-file states (`index.ts:227-228`); Stop confirms unless
//! done (`UploadProgress.tsx:62`); Retry-failed resets only retryable files
//! (`UploadProgressDetails.tsx:205-208`). Foreign-session replies change nothing;
//! paths survive only until session start (engine reopens per stage).

use std::path::PathBuf;

use ente_sync::{MAX_UPLOAD_FILES, UploadFileInput, UploadRefusal, UploadReply, UploadSession};
use ente_upload::{Failure, JobId, Outcome, Stage};

/// Per-file UI state, mirroring the runner's terminal answers one-to-one.
#[derive(Clone, Debug, PartialEq)]
pub enum FileUiState {
    Pending,
    Uploading { stage: Stage, done: u64, total: u64 },
    Finished { outcome: Outcome },
    Failed { reason: Failure },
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

/// One selected file and its progress; replies correlate on `(session, job)`.
#[derive(Clone, Debug, PartialEq)]
pub struct UploadFileUi {
    pub path: PathBuf,
    pub job: JobId,
    pub state: FileUiState,
}

/// `next_session` rides through pre-start states; it advances only at session start.
#[derive(Clone, Debug, PartialEq)]
pub enum UploadUiState {
    Idle {
        next_session: u64,
    },
    AwaitingPicker {
        next_session: u64,
    },
    ChoosingCollection {
        next_session: u64,
        sources: Vec<PathBuf>,
    },
    /// A new-album create is in flight (effect `CreateCollection`).
    CreatingCollection {
        next_session: u64,
        sources: Vec<PathBuf>,
        name: String,
    },
    CollectionFailed {
        next_session: u64,
        sources: Vec<PathBuf>,
        name: String,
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
    /// The Upload button (disabled while uploading, hence a no-op there).
    UploadRequested,
    /// The picker returned paths; empty means nothing was selected.
    PickerChosen {
        paths: Vec<PathBuf>,
    },
    PickerCancelled,
    /// Files dropped on the window. `Some(collection)` is the writable active
    /// album: the official direct-upload case.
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
        collection: i64,
    },
    CollectionCreateFailed,
    CollectionSelectorCancelled,
    EngineReply(UploadReply),
    CancelRequested,
    StopConfirmed,
    StopDismissed,
    /// Retry every failed file (the panel's Retry-failed action).
    RetryRequested,
    CloseRequested,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UploadUiEffect {
    OpenFilePicker,
    CreateCollection {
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
}

/// Intake bound = the engine's in-memory job cap until slice 4a's journal spill;
/// excess drops at admission (picker slice surfaces the cap in its copy).
pub(crate) fn intake(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut paths = paths;
    paths.truncate(MAX_UPLOAD_FILES);
    paths
}

/// Caller-minted job ids, unique per session: `session * MAX_UPLOAD_FILES + index`.
fn job_at(session: UploadSession, index: usize) -> JobId {
    JobId::new(
        session
            .get()
            .saturating_mul(MAX_UPLOAD_FILES as u64)
            .saturating_add(index as u64 + 1),
    )
}

/// The session id for `next_session` plus the counter after it, or `None` at
/// exhaustion (2^64 sessions): the machine then stays put instead of reusing ids.
fn mint(next_session: u64) -> Option<(UploadSession, u64)> {
    Some((UploadSession::new(next_session), next_session.checked_add(1)?))
}

fn session_files(session: UploadSession, sources: Vec<PathBuf>) -> Vec<UploadFileUi> {
    sources
        .into_iter()
        .enumerate()
        .map(|(index, path)| UploadFileUi {
            path,
            job: job_at(session, index),
            state: FileUiState::Pending,
        })
        .collect()
}

fn start_effect(session: UploadSession, collection: i64, files: &[UploadFileUi]) -> UploadUiEffect {
    UploadUiEffect::StartSession {
        session,
        collection,
        files: files
            .iter()
            .map(|f| UploadFileInput {
                job: f.job,
                path: f.path.clone(),
            })
            .collect(),
    }
}

/// Enters `Uploading` and emits the one start effect, or restores the caller's
/// pre-start state via `restore` at counter exhaustion.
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
    let files = session_files(session, sources);
    let effect = start_effect(session, collection, &files);
    *state = UploadUiState::Uploading {
        session,
        next_session: after,
        collection,
        files,
    };
    vec![effect]
}

fn reply_session(reply: &UploadReply) -> UploadSession {
    use UploadReply as R;
    match reply {
        R::Progress { session, .. }
        | R::Finished { session, .. }
        | R::Failed { session, .. }
        | R::Cancelled { session, .. }
        | R::Unresolved { session, .. }
        | R::Exhausted { session, .. }
        | R::Refused { session, .. } => *session,
    }
}

/// Applies one reply: unknown jobs and settled files ignore it; progress must
/// advance within the same total (repeats/regressions never move the panel back).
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
                    FileUiState::Uploading { done: p, total: t, .. } => total == *t && done > *p,
                    _ => false,
                };
                if accept {
                    file.state = FileUiState::Uploading { stage, done, total };
                }
            }
        }
        R::Finished { job, outcome, .. } => set_unsettled(files, job, FileUiState::Finished { outcome }),
        R::Failed { job, reason, .. } => set_unsettled(files, job, FileUiState::Failed { reason }),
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

/// Resets retryable files; false when none, so an empty Retry emits no effect.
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

/// Applies a reply within one session state, promoting to `Done` once every file
/// has settled. Foreign-session replies change nothing.
pub(crate) fn settle(
    session: UploadSession,
    next_session: u64,
    collection: i64,
    mut files: Vec<UploadFileUi>,
    reply: UploadReply,
    rebuild: impl FnOnce(UploadSession, u64, i64, Vec<UploadFileUi>) -> UploadUiState,
) -> UploadUiState {
    if reply_session(&reply) == session {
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
