//! Per-file protocol. Effects run after step; artifacts stay in the runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attempt(u64);
impl Attempt {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub fn number(self) -> u64 {
        self.0
    }
    /// Test-only constructor for stale-answer journeys.
    #[cfg(test)]
    pub(crate) const fn from_number(value: u64) -> Self {
        Self(value)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Read,
    Hash,
    Dedupe,
    Metadata,
    Thumbnail,
    Encrypt,
    UploadUrls,
    Put,
    Finalize,
    LinkExisting { file_id: i64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Io,
    SourceChanged,
    SourceMissing,
    Authentication,
    Quota,
    Unsupported,
    Transient,
    /// A stage worker panicked. The worker exited, so its bundle is free; a
    /// committing stage still reconciles before any retry because the panic may
    /// have happened after the request reached the server.
    Panic,
    /// A signed PUT URL expired (403). Retry re-enters `UploadUrls` for a fresh
    /// URL and replays the spooled ciphertext; no re-encryption happens.
    Expired,
    /// The source is zero-sized; selection never admits it as a retryable failure.
    ZeroSize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Uploaded(i64),
    AlreadyPresent(i64),
    AddedToCollection(i64),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Duplicate {
    InCollection(i64),
    OtherCollection(i64),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageProgress {
    Unknown,
    Bytes { done: u64, total: u64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitStage {
    Finalize,
    LinkExisting { file_id: i64 },
}
impl CommitStage {
    pub fn stage(self) -> Stage {
        match self {
            Self::Finalize => Stage::Finalize,
            Self::LinkExisting { file_id } => Stage::LinkExisting { file_id },
        }
    }
}
/// References the original artifact bundle, including object/key/collection evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitEvidence {
    pub attempt: Attempt,
    pub stage: CommitStage,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconcileIntent {
    Cancel,
    Retry,
    RestartSource,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconcileResult {
    Committed { file_id: i64 },
    Absent,
    Failed(Failure),
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UploadState {
    #[default]
    Queued,
    Running {
        attempt: Attempt,
        stage: Stage,
        progress: StageProgress,
    },
    Failed {
        attempt: Attempt,
        stage: Stage,
        reason: Failure,
    },
    /// Abort owns settlement. Ordinary worker failures cannot replace it.
    Cancelling {
        attempt: Attempt,
        stage: Stage,
    },
    Reconciling {
        evidence: CommitEvidence,
        attempt: Attempt,
        intent: ReconcileIntent,
    },
    Unresolved {
        evidence: CommitEvidence,
        attempt: Attempt,
        intent: ReconcileIntent,
        reason: Failure,
    },
    /// Cannot allocate another query token; retain evidence, never claim cancellation.
    SettlementExhausted(CommitEvidence),
    Complete(Outcome),
    Cancelled,
    Exhausted,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadEvent {
    Start,
    Succeeded {
        attempt: Attempt,
        stage: Stage,
    },
    Duplicate {
        attempt: Attempt,
        found: Duplicate,
    },
    Created {
        attempt: Attempt,
        file_id: i64,
    },
    Failed {
        attempt: Attempt,
        stage: Stage,
        reason: Failure,
    },
    Progress {
        attempt: Attempt,
        stage: Stage,
        done: u64,
        total: u64,
    },
    Cancel,
    /// Abort acknowledgement: worker exited and any remote commit is confirmed absent.
    Stopped {
        attempt: Attempt,
    },
    /// Abort's own failure answer, distinct from the ordinary Run/Restart result.
    SettlementFailed {
        attempt: Attempt,
        reason: Failure,
    },
    /// Answers only the fresh query ticket, not the original stage attempt.
    Reconciled {
        attempt: Attempt,
        result: ReconcileResult,
    },
    Retry,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadEffect {
    Run {
        attempt: Attempt,
        stage: Stage,
    },
    /// Retire previous artifacts before restarting; Encrypt uses a fresh key/header.
    /// A committing predecessor is already confirmed absent before this is emitted.
    Restart {
        previous: Attempt,
        attempt: Attempt,
        stage: Stage,
    },
    /// Own settlement, suppress ordinary negative results, answer Stopped or
    /// SettlementFailed. Confirmed Created/link facts remain valid.
    Abort {
        attempt: Attempt,
        stage: Stage,
    },
    /// Retain evidence until committed/absent is confirmed and all predecessor I/O
    /// is settled. Answer Reconciled with this query's fresh attempt.
    Reconcile {
        attempt: Attempt,
        evidence: CommitEvidence,
    },
    Discard {
        attempt: Attempt,
    },
    Progress {
        stage: Stage,
        done: u64,
        total: u64,
    },
    Finished(Outcome),
}
fn evidence(attempt: Attempt, stage: Stage) -> Option<CommitEvidence> {
    let stage = match stage {
        Stage::Finalize => CommitStage::Finalize,
        Stage::LinkExisting { file_id } => CommitStage::LinkExisting { file_id },
        Stage::Read
        | Stage::Hash
        | Stage::Dedupe
        | Stage::Metadata
        | Stage::Thumbnail
        | Stage::Encrypt
        | Stage::UploadUrls
        | Stage::Put => return None,
    };
    Some(CommitEvidence { attempt, stage })
}
fn run(state: &mut UploadState, attempt: Attempt, stage: Stage) -> Vec<UploadEffect> {
    *state = UploadState::Running {
        attempt,
        stage,
        progress: StageProgress::Unknown,
    };
    vec![UploadEffect::Run { attempt, stage }]
}
fn finish(state: &mut UploadState, attempt: Attempt, outcome: Outcome) -> Vec<UploadEffect> {
    *state = UploadState::Complete(outcome);
    vec![UploadEffect::Discard { attempt }, UploadEffect::Finished(outcome)]
}
fn linked(state: &mut UploadState, attempt: Attempt, stage: Stage) -> Vec<UploadEffect> {
    match stage {
        Stage::LinkExisting { file_id } => finish(state, attempt, Outcome::AddedToCollection(file_id)),
        Stage::Read
        | Stage::Hash
        | Stage::Dedupe
        | Stage::Metadata
        | Stage::Thumbnail
        | Stage::Encrypt
        | Stage::UploadUrls
        | Stage::Put
        | Stage::Finalize => vec![],
    }
}
fn succeeded(state: &mut UploadState, attempt: Attempt, stage: Stage) -> Vec<UploadEffect> {
    let next = match stage {
        Stage::Read => Stage::Hash,
        Stage::Hash => Stage::Dedupe,
        Stage::Dedupe => Stage::Metadata,
        Stage::Metadata => Stage::Thumbnail,
        Stage::Thumbnail => Stage::Encrypt,
        Stage::Encrypt => Stage::UploadUrls,
        Stage::UploadUrls => Stage::Put,
        Stage::Put => Stage::Finalize,
        Stage::Finalize => return vec![],
        Stage::LinkExisting { .. } => return linked(state, attempt, stage),
    };
    run(state, attempt, next)
}
fn retry_plan(stage: Stage, reason: Failure) -> (Stage, ReconcileIntent) {
    match reason {
        Failure::SourceChanged | Failure::SourceMissing | Failure::ZeroSize => {
            (Stage::Read, ReconcileIntent::RestartSource)
        }
        // Expired signed URLs refresh without re-encryption: restart at UploadUrls
        // replays the same spool ciphertext under a fresh URL (bounded by attempts).
        Failure::Expired => (Stage::UploadUrls, ReconcileIntent::Retry),
        Failure::Io
        | Failure::Authentication
        | Failure::Quota
        | Failure::Unsupported
        | Failure::Transient
        | Failure::Panic => (stage, ReconcileIntent::Retry),
    }
}
fn restart(state: &mut UploadState, previous: Attempt, attempt: Attempt, stage: Stage) -> Vec<UploadEffect> {
    *state = UploadState::Running {
        attempt,
        stage,
        progress: StageProgress::Unknown,
    };
    vec![UploadEffect::Restart {
        previous,
        attempt,
        stage,
    }]
}
fn reconcile(
    state: &mut UploadState,
    evidence: CommitEvidence,
    previous: Attempt,
    intent: ReconcileIntent,
) -> Vec<UploadEffect> {
    let Some(next) = previous.0.checked_add(1) else {
        *state = UploadState::SettlementExhausted(evidence);
        return vec![];
    };
    let attempt = Attempt(next);
    *state = UploadState::Reconciling {
        evidence,
        attempt,
        intent,
    };
    vec![UploadEffect::Reconcile { attempt, evidence }]
}
fn unresolved(
    state: &mut UploadState,
    evidence: CommitEvidence,
    attempt: Attempt,
    intent: ReconcileIntent,
    reason: Failure,
) -> Vec<UploadEffect> {
    *state = UploadState::Unresolved {
        evidence,
        attempt,
        intent,
        reason,
    };
    vec![]
}
fn reconciled(
    state: &mut UploadState,
    evidence: CommitEvidence,
    attempt: Attempt,
    intent: ReconcileIntent,
    result: ReconcileResult,
) -> Vec<UploadEffect> {
    match result {
        ReconcileResult::Committed { file_id } => match evidence.stage {
            CommitStage::Finalize => finish(state, evidence.attempt, Outcome::Uploaded(file_id)),
            CommitStage::LinkExisting { file_id: expected } if file_id == expected => {
                finish(state, evidence.attempt, Outcome::AddedToCollection(file_id))
            }
            CommitStage::LinkExisting { .. } => unresolved(state, evidence, attempt, intent, Failure::Io),
        },
        ReconcileResult::Failed(reason) => {
            // A replaced or missing source discovered by the query upgrades a
            // plain retry: the later Absent must restart at Read and retire the
            // stale ciphertext, never resume the committing stage (item 99).
            let intent = match reason {
                Failure::SourceChanged => match intent {
                    ReconcileIntent::Retry => ReconcileIntent::RestartSource,
                    ReconcileIntent::Cancel => ReconcileIntent::Cancel,
                    ReconcileIntent::RestartSource => ReconcileIntent::RestartSource,
                },
                Failure::SourceMissing => match intent {
                    ReconcileIntent::Retry => ReconcileIntent::RestartSource,
                    ReconcileIntent::Cancel => ReconcileIntent::Cancel,
                    ReconcileIntent::RestartSource => ReconcileIntent::RestartSource,
                },
                Failure::Io => intent,
                Failure::Authentication => intent,
                Failure::Quota => intent,
                Failure::Unsupported => intent,
                Failure::Transient => intent,
                Failure::Panic => intent,
                Failure::Expired => intent,
                Failure::ZeroSize => intent,
            };
            unresolved(state, evidence, attempt, intent, reason)
        }
        ReconcileResult::Absent => match intent {
            ReconcileIntent::Cancel => {
                *state = UploadState::Cancelled;
                vec![UploadEffect::Discard {
                    attempt: evidence.attempt,
                }]
            }
            ReconcileIntent::Retry => restart(state, evidence.attempt, attempt, evidence.stage.stage()),
            ReconcileIntent::RestartSource => restart(state, evidence.attempt, attempt, Stage::Read),
        },
    }
}

/// Route by job identity AND attempt. Settlement acknowledgements have their own
/// event types; never relabel an ordinary worker failure as a settlement answer.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut UploadState, event: UploadEvent) -> Vec<UploadEffect> {
    use UploadEvent as E;
    use UploadState as S;
    match (*state, event) {
        (S::Queued, E::Start) => run(state, Attempt(1), Stage::Read),
        (S::Running { attempt, stage, .. }, E::Succeeded { attempt: a, stage: s }) => {
            if a == attempt && s == stage {
                succeeded(state, attempt, stage)
            } else {
                vec![]
            }
        }
        (S::Running { attempt, stage, .. }, E::Duplicate { attempt: a, found }) => {
            if a != attempt || stage != Stage::Dedupe {
                return vec![];
            }
            match found {
                Duplicate::InCollection(id) => finish(state, attempt, Outcome::AlreadyPresent(id)),
                Duplicate::OtherCollection(file_id) => run(state, attempt, Stage::LinkExisting { file_id }),
            }
        }
        (S::Running { attempt, stage, .. } | S::Cancelling { attempt, stage }, E::Created { attempt: a, file_id }) => {
            if a == attempt && stage == Stage::Finalize {
                finish(state, attempt, Outcome::Uploaded(file_id))
            } else {
                vec![]
            }
        }
        (
            S::Reconciling { evidence, .. } | S::Unresolved { evidence, .. } | S::SettlementExhausted(evidence),
            E::Created { attempt: a, file_id },
        ) => {
            if a == evidence.attempt && evidence.stage == CommitStage::Finalize {
                finish(state, evidence.attempt, Outcome::Uploaded(file_id))
            } else {
                vec![]
            }
        }
        (
            S::Running { attempt, stage, .. },
            E::Failed {
                attempt: a,
                stage: s,
                reason,
            },
        ) => {
            if a == attempt && s == stage {
                *state = S::Failed { attempt, stage, reason };
            }
            vec![]
        }
        (
            S::Running {
                attempt,
                stage,
                progress,
            },
            E::Progress {
                attempt: a,
                stage: s,
                done,
                total,
            },
        ) => {
            let advances = match progress {
                StageProgress::Unknown => true,
                StageProgress::Bytes { done: old, total: t } => total == t && done > old,
            };
            if a != attempt || s != stage || done > total || !advances {
                return vec![];
            }
            *state = S::Running {
                attempt,
                stage,
                progress: StageProgress::Bytes { done, total },
            };
            vec![UploadEffect::Progress { stage, done, total }]
        }
        (S::Running { attempt, stage, .. }, E::Cancel) => {
            *state = S::Cancelling { attempt, stage };
            vec![UploadEffect::Abort { attempt, stage }]
        }
        (S::Queued, E::Cancel) => {
            *state = S::Cancelled;
            vec![]
        }
        (S::Failed { attempt, stage, .. }, E::Cancel) => match evidence(attempt, stage) {
            Some(evidence) => reconcile(state, evidence, attempt, ReconcileIntent::Cancel),
            None => {
                *state = S::Cancelled;
                vec![UploadEffect::Discard { attempt }]
            }
        },
        (S::Cancelling { attempt, stage }, E::SettlementFailed { attempt: a, reason }) => {
            if a != attempt {
                return vec![];
            }
            match evidence(attempt, stage) {
                Some(evidence) => unresolved(state, evidence, attempt, ReconcileIntent::Cancel, reason),
                None => {
                    *state = S::Failed { attempt, stage, reason };
                    vec![]
                }
            }
        }
        (S::Cancelling { attempt, stage }, E::Succeeded { attempt: a, stage: s }) => {
            if a == attempt && s == stage {
                linked(state, attempt, stage)
            } else {
                vec![]
            }
        }
        (
            S::Reconciling { evidence, .. } | S::Unresolved { evidence, .. } | S::SettlementExhausted(evidence),
            E::Succeeded { attempt: a, stage: s },
        ) => {
            if a == evidence.attempt && s == evidence.stage.stage() {
                linked(state, evidence.attempt, s)
            } else {
                vec![]
            }
        }
        (S::Cancelling { attempt, .. }, E::Stopped { attempt: a }) => {
            if a != attempt {
                return vec![];
            }
            *state = S::Cancelled;
            vec![UploadEffect::Discard { attempt }]
        }
        (
            S::Failed {
                attempt: previous,
                stage,
                reason,
            },
            E::Retry,
        ) => {
            let (next_stage, intent) = retry_plan(stage, reason);
            if let Some(evidence) = evidence(previous, stage) {
                return reconcile(state, evidence, previous, intent);
            }
            let Some(next) = previous.0.checked_add(1) else {
                *state = S::Exhausted;
                return vec![UploadEffect::Discard { attempt: previous }];
            };
            restart(state, previous, Attempt(next), next_stage)
        }
        (
            S::Reconciling {
                evidence,
                attempt,
                intent,
            },
            E::Reconciled { attempt: a, result },
        ) => {
            if a == attempt {
                reconciled(state, evidence, attempt, intent, result)
            } else {
                vec![]
            }
        }
        (S::Reconciling { evidence, attempt, .. }, E::Cancel) => {
            *state = S::Reconciling {
                evidence,
                attempt,
                intent: ReconcileIntent::Cancel,
            };
            vec![]
        }
        (
            S::Unresolved {
                evidence,
                attempt,
                intent,
                ..
            },
            E::Retry,
        ) => reconcile(state, evidence, attempt, intent),
        (S::Unresolved { evidence, attempt, .. }, E::Cancel) => {
            reconcile(state, evidence, attempt, ReconcileIntent::Cancel)
        }
        (
            S::Queued,
            E::Succeeded { .. }
            | E::Duplicate { .. }
            | E::Created { .. }
            | E::Failed { .. }
            | E::Progress { .. }
            | E::Stopped { .. }
            | E::SettlementFailed { .. }
            | E::Reconciled { .. }
            | E::Retry,
        )
        | (
            S::Running { .. },
            E::Start | E::Stopped { .. } | E::SettlementFailed { .. } | E::Reconciled { .. } | E::Retry,
        )
        | (
            S::Failed { .. },
            E::Start
            | E::Succeeded { .. }
            | E::Duplicate { .. }
            | E::Created { .. }
            | E::Failed { .. }
            | E::Progress { .. }
            | E::Stopped { .. }
            | E::SettlementFailed { .. }
            | E::Reconciled { .. },
        )
        | (
            S::Cancelling { .. },
            E::Start
            | E::Duplicate { .. }
            | E::Failed { .. }
            | E::Progress { .. }
            | E::Cancel
            | E::Reconciled { .. }
            | E::Retry,
        )
        | (
            S::Reconciling { .. },
            E::Start
            | E::Duplicate { .. }
            | E::Failed { .. }
            | E::Progress { .. }
            | E::Stopped { .. }
            | E::SettlementFailed { .. }
            | E::Retry,
        )
        | (
            S::Unresolved { .. },
            E::Start
            | E::Duplicate { .. }
            | E::Failed { .. }
            | E::Progress { .. }
            | E::Stopped { .. }
            | E::SettlementFailed { .. }
            | E::Reconciled { .. },
        )
        | (
            S::SettlementExhausted(..),
            E::Start
            | E::Duplicate { .. }
            | E::Failed { .. }
            | E::Progress { .. }
            | E::Cancel
            | E::Stopped { .. }
            | E::SettlementFailed { .. }
            | E::Reconciled { .. }
            | E::Retry,
        )
        | (
            S::Complete(..) | S::Cancelled | S::Exhausted,
            E::Start
            | E::Succeeded { .. }
            | E::Duplicate { .. }
            | E::Created { .. }
            | E::Failed { .. }
            | E::Progress { .. }
            | E::Cancel
            | E::Stopped { .. }
            | E::SettlementFailed { .. }
            | E::Reconciled { .. }
            | E::Retry,
        ) => vec![],
    }
}
#[cfg(test)]
mod tests;
