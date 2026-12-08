//! Blocking work units and the host boundary. `Work::run` is the only code the host
//! executes off its command loop; it catches panics and answers exactly once.
use super::{
    bundle::Bundle,
    seams::{CancelToken, CommitEvidenceRecord, JobId, Seams, StoreError},
    stage,
};
use crate::{Attempt, Failure, Stage};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkKind {
    Stage(Stage),
    Reconcile,
    Settle { stage: crate::CommitStage },
}

#[derive(Clone, Copy, Debug)]
pub enum WorkResult {
    Succeeded,
    Duplicate(crate::Duplicate),
    Created(i64),
    Cancelled,
    Failed(Failure),
    Panicked,
    Committed(i64),
    Absent,
}

pub struct Answer {
    pub job: JobId,
    pub attempt: Attempt,
    pub kind: WorkKind,
    /// Only stage work carries the bundle back.
    pub bundle: Option<Bundle>,
    /// Only query work carries the reconciliation record back.
    pub evidence: Option<CommitEvidenceRecord>,
    pub result: WorkResult,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkProgress {
    pub job: JobId,
    pub attempt: Attempt,
    pub stage: Stage,
    pub done: u64,
    pub total: u64,
}

/// Runs one blocking unit on the host's existing background runtime. It must not
/// run `work` inline on the caller's thread, and it must call `Work::run` exactly
/// once (a blocking job already running is never silently abandoned).
pub trait Spawn: Send + Sync + 'static {
    fn spawn(&self, work: Work);
}

/// Routes worker outcomes back into the host command loop and wakes it.
///
/// `complete` must enqueue or forward the answer before it returns; a panic before
/// that point loses the answer, which the runner cannot reconstruct after moving it.
/// A panic after enqueue is recovered by `Work`'s wake guard.
pub trait AnswerSink: Send + Sync + 'static {
    fn complete(&self, answer: Answer);
    fn progress(&self, progress: WorkProgress);
    fn wake(&self);
}

/// One blocking stage or reconciliation query. `run` catches panics so the bundle
/// is dropped only after the worker stops using it, and answers exactly once.
pub struct Work {
    answers: Arc<dyn AnswerSink>,
    seams: Arc<Seams>,
    job: JobId,
    attempt: Attempt,
    pub(crate) kind: WorkKind,
    bundle: Option<Bundle>,
    evidence: Option<CommitEvidenceRecord>,
    cancel: CancelToken,
}

impl Work {
    pub(crate) fn stage(
        answers: Arc<dyn AnswerSink>,
        seams: Arc<Seams>,
        job: JobId,
        attempt: Attempt,
        stage: Stage,
        bundle: Bundle,
        cancel: CancelToken,
    ) -> Self {
        Self {
            answers,
            seams,
            job,
            attempt,
            kind: WorkKind::Stage(stage),
            bundle: Some(bundle),
            evidence: None,
            cancel,
        }
    }

    pub(crate) fn query(
        answers: Arc<dyn AnswerSink>,
        seams: Arc<Seams>,
        job: JobId,
        attempt: Attempt,
        kind: WorkKind,
        evidence: CommitEvidenceRecord,
    ) -> Self {
        Self {
            answers,
            seams,
            job,
            attempt,
            kind,
            bundle: None,
            evidence: Some(evidence),
            cancel: CancelToken::default(),
        }
    }

    pub fn run(mut self) {
        let answers = Arc::clone(&self.answers);
        let seams = Arc::clone(&self.seams);
        let cancel = self.cancel.clone();
        let (job, attempt, kind) = (self.job, self.attempt, self.kind);
        let mut bundle = self.bundle.take();
        let evidence = self.evidence.take();
        let outcome = catch_unwind(AssertUnwindSafe(|| match kind {
            WorkKind::Stage(stage) => {
                let Some(bundle) = bundle.as_mut() else {
                    return WorkResult::Failed(Failure::Io);
                };
                let mut report = |done, total| {
                    answers.progress(WorkProgress {
                        job,
                        attempt,
                        stage,
                        done,
                        total,
                    });
                };
                match stage::run(bundle, stage, &seams, &cancel, &mut report) {
                    stage::StageResult::Succeeded => WorkResult::Succeeded,
                    stage::StageResult::Duplicate(found) => WorkResult::Duplicate(found),
                    stage::StageResult::Created(file_id) => WorkResult::Created(file_id),
                    stage::StageResult::Failed(reason) => WorkResult::Failed(reason),
                    stage::StageResult::Cancelled => WorkResult::Cancelled,
                }
            }
            WorkKind::Reconcile | WorkKind::Settle { .. } => {
                let Some(evidence) = evidence.as_ref() else {
                    return WorkResult::Failed(Failure::Io);
                };
                match seams.store.find_commit(evidence) {
                    Ok(Some(file_id)) => WorkResult::Committed(file_id),
                    Ok(None) => WorkResult::Absent,
                    Err(error) => WorkResult::Failed(store_failure(error)),
                }
            }
        }));
        let result = match outcome {
            Ok(result) => result,
            Err(_) => WorkResult::Panicked,
        };
        let wake = WakeGuard(Arc::clone(&answers));
        answers.complete(Answer {
            job,
            attempt,
            kind,
            bundle,
            evidence,
            result,
        });
        drop(wake);
    }
}

/// A panicking answer sink must not strand the host without a wake.
struct WakeGuard(Arc<dyn AnswerSink>);
impl Drop for WakeGuard {
    fn drop(&mut self) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.0.wake()));
    }
}

fn store_failure(error: StoreError) -> Failure {
    match error {
        StoreError::Transient => Failure::Transient,
        StoreError::Corrupt => Failure::Io,
    }
}
