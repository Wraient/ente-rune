//! Runner-owned per-job bookkeeping. The protocol state lives in `UploadState`; this
//! file only tracks admission and which effect is currently dispatched.
use super::work::WorkKind;
use super::{
    bundle::{Bundle, JobSpec},
    seams::{CancelToken, JobId},
};
use crate::{Attempt, Stage, UploadState};

#[derive(Clone, Copy)]
pub(crate) enum Waiting {
    Start,
    Retry,
}

pub(crate) enum WorkState {
    Idle,
    Pending {
        attempt: Attempt,
        stage: Stage,
    },
    Running {
        attempt: Attempt,
        kind: WorkKind,
        token: CancelToken,
    },
    Aborting {
        attempt: Attempt,
        stage: Stage,
    },
}

pub(crate) struct Job {
    pub(crate) id: JobId,
    pub(crate) state: UploadState,
    pub(crate) admitted: bool,
    pub(crate) waiting: Option<Waiting>,
    pub(crate) spec: Option<JobSpec>,
    pub(crate) bundle: Option<Bundle>,
    pub(crate) work: WorkState,
}

impl Job {
    pub(crate) fn new(spec: JobSpec) -> Self {
        Self {
            id: spec.job,
            state: UploadState::Queued,
            admitted: false,
            waiting: Some(Waiting::Start),
            spec: Some(spec),
            bundle: None,
            work: WorkState::Idle,
        }
    }

    pub(crate) fn terminal(&self) -> bool {
        matches!(
            self.state,
            UploadState::Complete(_) | UploadState::Cancelled | UploadState::Exhausted
        )
    }
}
