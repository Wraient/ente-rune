//! Per-file protocol. Effects run only after step returns; artifacts stay in the runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attempt(u64);
impl Attempt {
    pub fn number(self) -> u64 {
        self.0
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
    Cancelling {
        attempt: Attempt,
        stage: Stage,
    },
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
    /// Worker exited; for Finalize/LinkExisting, remote non-commit is confirmed.
    Stopped {
        attempt: Attempt,
    },
    Retry,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadEffect {
    Run {
        attempt: Attempt,
        stage: Stage,
    },
    /// Settle the previous stage before restarting. Encrypt gets a fresh key/header;
    /// Committing stages reconcile uncertainty rather than blindly mutating again.
    Restart {
        previous: Attempt,
        attempt: Attempt,
        stage: Stage,
    },
    Abort {
        attempt: Attempt,
        stage: Stage,
    },
    /// A settled committing worker may still have committed remotely. Answer with
    /// Created/link success, or Stopped only after confirming non-commit; on query
    /// failure, Failed keeps artifacts and permits explicit Retry/Cancel again.
    Reconcile {
        attempt: Attempt,
        stage: Stage,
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
        Stage::Finalize => return vec![], // Only Created confirms a server commit.
        Stage::LinkExisting { file_id } => return finish(state, attempt, Outcome::AddedToCollection(file_id)),
    };
    run(state, attempt, next)
}

/// Host routes by job identity AND attempt. Every result answers the named stage;
/// a result for an old stage/attempt changes nothing. No I/O or timers inside step.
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
        (S::Failed { attempt, stage, .. }, E::Cancel) => match stage {
            Stage::Finalize | Stage::LinkExisting { .. } => {
                *state = S::Cancelling { attempt, stage };
                vec![UploadEffect::Reconcile { attempt, stage }]
            }
            Stage::Read
            | Stage::Hash
            | Stage::Dedupe
            | Stage::Metadata
            | Stage::Thumbnail
            | Stage::Encrypt
            | Stage::UploadUrls
            | Stage::Put => {
                *state = S::Cancelled;
                vec![UploadEffect::Discard { attempt }]
            }
        },
        (
            S::Cancelling { attempt, stage },
            E::Failed {
                attempt: a,
                stage: s,
                reason,
            },
        ) => {
            if a == attempt && s == stage {
                match stage {
                    Stage::Finalize | Stage::LinkExisting { .. } => *state = S::Failed { attempt, stage, reason },
                    Stage::Read
                    | Stage::Hash
                    | Stage::Dedupe
                    | Stage::Metadata
                    | Stage::Thumbnail
                    | Stage::Encrypt
                    | Stage::UploadUrls
                    | Stage::Put => {}
                }
            }
            vec![]
        }
        (S::Cancelling { attempt, stage }, E::Succeeded { attempt: a, stage: s }) => {
            if a != attempt || s != stage {
                return vec![];
            }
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
            let stage = match reason {
                Failure::SourceChanged | Failure::SourceMissing => Stage::Read,
                Failure::Io | Failure::Authentication | Failure::Quota | Failure::Unsupported | Failure::Transient => {
                    stage
                }
            };
            // Overflow safety only: reaching this needs 2^64 attempts.
            let Some(next) = previous.0.checked_add(1) else {
                *state = S::Exhausted;
                return vec![UploadEffect::Discard { attempt: previous }];
            };
            let attempt = Attempt(next);
            *state = S::Running {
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
        (
            S::Queued,
            E::Succeeded { .. }
            | E::Duplicate { .. }
            | E::Created { .. }
            | E::Failed { .. }
            | E::Progress { .. }
            | E::Stopped { .. }
            | E::Retry,
        )
        | (S::Running { .. }, E::Start | E::Stopped { .. } | E::Retry)
        | (
            S::Failed { .. },
            E::Start
            | E::Succeeded { .. }
            | E::Duplicate { .. }
            | E::Created { .. }
            | E::Failed { .. }
            | E::Progress { .. }
            | E::Stopped { .. },
        )
        | (S::Cancelling { .. }, E::Start | E::Duplicate { .. } | E::Progress { .. } | E::Cancel | E::Retry)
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
            | E::Retry,
        ) => vec![],
    }
}

#[cfg(test)]
mod tests;
