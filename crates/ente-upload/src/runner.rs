//! Effect runner for the per-file upload machine. It owns per-job artifact bundles,
//! bounded admission and result publication; it never creates a runtime. The host
//! supplies [`Spawn`] (run blocking work on its existing background runtime) and
//! [`AnswerSink`] (route answers/wakes back through the host command boundary).
mod bundle;
mod effects;
mod job;
mod md5;
mod seams;
mod stage;
mod work;
pub use bundle::JobSpec;
use job::{Job, Waiting, WorkState};
pub use md5::content_md5_base64;
pub use seams::{
    CommitEvidenceRecord, CreateFileRequest, DedupeClaim, DuplicateKey, DuplicateMatch, JobId, JournalEntry,
    LinkRequest, MagicPayload, MediaKind, MetadataInput, MetadataPayload, MetadataReader, ObjectDescriptor,
    OpenedSource, PublicBlobDescriptor, Seams, Source, SourceError, SourceId, SourceStamp, Spool, SpoolId, Store,
    StoreError, Thumbnail, ThumbnailInput, Thumbnailer, Transport, TransportError, UploadUrl, UploadUrlRequest,
};
pub use work::{Answer, AnswerSink, Spawn, Work, WorkKind, WorkProgress, WorkResult};

use crate::{Attempt, Failure, Outcome, Stage, UploadEvent, UploadState};
use seams::CancelToken;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

/// Electron's four upload workers (`upload-manager.ts:156,507-569`).
pub const MAX_ADMITTED: usize = 4;
/// Per-file stages are bounded by the design's two CPU-heavy admissions.
pub const MAX_CPU_STAGES: usize = 2;
/// Job descriptors held in memory; the durable journal takes over beyond this.
pub const MAX_JOBS: usize = 64;
/// Local title bytes retained per descriptor; aggregate title memory is bounded by
/// `MAX_JOBS * MAX_TITLE_BYTES`.
pub const MAX_TITLE_BYTES: usize = 4096;

#[derive(Debug)]
pub enum Command {
    Start(JobSpec),
    Retry(JobId),
    Cancel(JobId),
    Shutdown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    DuplicateJob,
    UnknownJob,
    TooManyJobs,
    OversizedJob,
    Closed,
}

pub enum Input {
    Command(Command),
    Answer(Box<Answer>),
    Progress(WorkProgress),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Queued {
        job: JobId,
    },
    Progress {
        job: JobId,
        stage: Stage,
        done: u64,
        total: u64,
    },
    Finished {
        job: JobId,
        outcome: Outcome,
    },
    Failed {
        job: JobId,
        reason: Failure,
    },
    Cancelled {
        job: JobId,
    },
    Unresolved {
        job: JobId,
        reason: Failure,
    },
    Exhausted {
        job: JobId,
    },
    Refused {
        job: JobId,
        reason: Refusal,
    },
}

pub struct Runner {
    seams: Arc<Seams>,
    answers: Arc<dyn AnswerSink>,
    spawn: Arc<dyn Spawn>,
    jobs: BTreeMap<JobId, Job>,
    waiting: VecDeque<JobId>,
    admitted: usize,
    cpu_running: usize,
    closing: bool,
}

impl Runner {
    pub fn new(answers: Arc<dyn AnswerSink>, spawn: Arc<dyn Spawn>, seams: Arc<Seams>) -> Self {
        Self {
            seams,
            answers,
            spawn,
            jobs: BTreeMap::new(),
            waiting: VecDeque::new(),
            admitted: 0,
            cpu_running: 0,
            closing: false,
        }
    }

    pub fn closing(&self) -> bool {
        self.closing
    }

    /// True when no worker or pending dispatch remains. The host must observe this
    /// (after `Shutdown`) before dropping the runner.
    pub fn quiescent(&self) -> bool {
        self.jobs.values().all(|job| matches!(job.work, WorkState::Idle))
    }

    pub fn handle(&mut self, input: Input) -> Vec<Event> {
        let mut events = Vec::new();
        match input {
            Input::Command(command) => self.on_command(command, &mut events),
            Input::Answer(answer) => self.on_answer(*answer, &mut events),
            Input::Progress(progress) => self.on_progress(progress, &mut events),
        }
        self.pump(&mut events);
        events
    }

    fn on_command(&mut self, command: Command, events: &mut Vec<Event>) {
        match command {
            Command::Start(spec) => {
                if self.closing {
                    events.push(Event::Refused {
                        job: spec.job,
                        reason: Refusal::Closed,
                    });
                } else if self.jobs.contains_key(&spec.job) {
                    events.push(Event::Refused {
                        job: spec.job,
                        reason: Refusal::DuplicateJob,
                    });
                } else if self.jobs.len() >= MAX_JOBS {
                    events.push(Event::Refused {
                        job: spec.job,
                        reason: Refusal::TooManyJobs,
                    });
                } else if spec.title.len() > MAX_TITLE_BYTES {
                    events.push(Event::Refused {
                        job: spec.job,
                        reason: Refusal::OversizedJob,
                    });
                } else {
                    let job = spec.job;
                    self.jobs.insert(job, Job::new(spec));
                    self.waiting.push_back(job);
                    events.push(Event::Queued { job });
                }
            }
            Command::Retry(id) => self.on_retry(id, events),
            Command::Cancel(id) => self.on_cancel(id, events),
            Command::Shutdown => {
                if self.closing {
                    return;
                }
                self.closing = true;
                self.waiting.clear();
                let ids: Vec<JobId> = self
                    .jobs
                    .iter()
                    .filter(|(_, job)| {
                        matches!(
                            job.state,
                            UploadState::Queued | UploadState::Running { .. } | UploadState::Reconciling { .. }
                        )
                    })
                    .map(|(id, _)| *id)
                    .collect();
                for id in ids {
                    if let Some(mut job) = self.jobs.remove(&id) {
                        self.feed(&mut job, UploadEvent::Cancel, events);
                        let done = self.finish_job(&mut job);
                        if !done {
                            self.jobs.insert(id, job);
                        }
                    }
                }
            }
        }
    }

    fn on_retry(&mut self, id: JobId, events: &mut Vec<Event>) {
        if self.closing {
            events.push(Event::Refused {
                job: id,
                reason: Refusal::Closed,
            });
            return;
        }
        let Some(mut job) = self.jobs.remove(&id) else {
            events.push(Event::Refused {
                job: id,
                reason: Refusal::UnknownJob,
            });
            return;
        };
        let retryable = matches!(
            job.state,
            UploadState::Failed { .. } | UploadState::Unresolved { .. } | UploadState::SettlementExhausted(_)
        );
        if !retryable || job.waiting.is_some() {
            self.jobs.insert(id, job);
            return;
        }
        if self.admitted < MAX_ADMITTED {
            self.admit(&mut job, Waiting::Retry, events);
            let done = self.finish_job(&mut job);
            if !done {
                self.jobs.insert(id, job);
            }
        } else {
            job.waiting = Some(Waiting::Retry);
            self.waiting.push_back(id);
            self.jobs.insert(id, job);
            events.push(Event::Queued { job: id });
        }
    }

    fn on_cancel(&mut self, id: JobId, events: &mut Vec<Event>) {
        if self.closing {
            events.push(Event::Refused {
                job: id,
                reason: Refusal::Closed,
            });
            return;
        }
        let Some(mut job) = self.jobs.remove(&id) else {
            events.push(Event::Refused {
                job: id,
                reason: Refusal::UnknownJob,
            });
            return;
        };
        job.waiting = None;
        self.waiting.retain(|queued| *queued != id);
        self.feed(&mut job, UploadEvent::Cancel, events);
        let done = self.finish_job(&mut job);
        if !done {
            self.jobs.insert(id, job);
        }
    }

    fn on_progress(&mut self, progress: WorkProgress, events: &mut Vec<Event>) {
        let Some(mut job) = self.jobs.remove(&progress.job) else {
            return;
        };
        let matches = matches!(
            &job.work,
            WorkState::Running {
                attempt,
                kind: WorkKind::Stage(stage),
                ..
            } if *attempt == progress.attempt && *stage == progress.stage
        );
        if matches {
            self.feed(
                &mut job,
                UploadEvent::Progress {
                    attempt: progress.attempt,
                    stage: progress.stage,
                    done: progress.done,
                    total: progress.total,
                },
                events,
            );
            let done = self.finish_job(&mut job);
            if done {
                return;
            }
        }
        self.jobs.insert(progress.job, job);
    }

    fn on_answer(&mut self, answer: Answer, events: &mut Vec<Event>) {
        let Answer {
            job: id,
            attempt,
            kind,
            bundle,
            evidence,
            result,
        } = answer;
        let Some(mut job) = self.jobs.remove(&id) else {
            self.discard_orphan(bundle);
            return;
        };
        let aborting = match (&job.work, kind) {
            (
                WorkState::Running {
                    attempt: a, kind: k, ..
                },
                _,
            ) => *a == attempt && *k == kind,
            (WorkState::Aborting { attempt: a, stage, .. }, WorkKind::Stage(answer_stage)) => {
                *a == attempt && *stage == answer_stage
            }
            _ => false,
        };
        if !aborting {
            self.discard_orphan(bundle);
            self.jobs.insert(id, job);
            return;
        }
        let was_aborting = matches!(job.work, WorkState::Aborting { .. });
        let cpu_stage = match &job.work {
            WorkState::Running {
                kind: WorkKind::Stage(stage),
                ..
            }
            | WorkState::Aborting { stage, .. } => is_cpu_stage(*stage),
            WorkState::Idle | WorkState::Pending { .. } | WorkState::Running { .. } => false,
        };
        if cpu_stage {
            self.cpu_running = self.cpu_running.saturating_sub(1);
        }
        job.work = WorkState::Idle;
        if let Some(bundle) = bundle {
            job.bundle = Some(bundle);
        }
        if let Some(evidence) = evidence
            && let Some(bundle) = job.bundle.as_mut()
        {
            bundle.evidence = Some(evidence);
        }
        match kind {
            WorkKind::Stage(stage) if was_aborting => {
                self.abort_settle(&mut job, attempt, stage, result, events);
            }
            WorkKind::Stage(stage) => {
                let event = match result {
                    WorkResult::Succeeded => Some(UploadEvent::Succeeded { attempt, stage }),
                    WorkResult::Duplicate(found) => Some(UploadEvent::Duplicate { attempt, found }),
                    WorkResult::Created(file_id) => Some(UploadEvent::Created { attempt, file_id }),
                    WorkResult::Failed(reason) => Some(UploadEvent::Failed { attempt, stage, reason }),
                    WorkResult::Panicked => Some(UploadEvent::Failed {
                        attempt,
                        stage,
                        reason: Failure::Panic,
                    }),
                    // A cancel token is only set through Abort; a Cancelled answer
                    // in an ordinary stage is defensive, not a user cancellation.
                    WorkResult::Cancelled => Some(UploadEvent::Failed {
                        attempt,
                        stage,
                        reason: Failure::Transient,
                    }),
                    WorkResult::Committed(_) | WorkResult::Absent => None,
                };
                if let Some(event) = event {
                    self.feed(&mut job, event, events);
                }
            }
            WorkKind::Reconcile => {
                let result = match result {
                    WorkResult::Committed(file_id) => Some(crate::ReconcileResult::Committed { file_id }),
                    WorkResult::Absent => Some(crate::ReconcileResult::Absent),
                    WorkResult::Failed(reason) => Some(crate::ReconcileResult::Failed(reason)),
                    WorkResult::Panicked => Some(crate::ReconcileResult::Failed(Failure::Panic)),
                    _ => Some(crate::ReconcileResult::Failed(Failure::Io)),
                };
                if let Some(result) = result {
                    self.feed(&mut job, UploadEvent::Reconciled { attempt, result }, events);
                }
            }
            WorkKind::Settle { stage } => self.settle_answer(&mut job, attempt, stage, result, events),
        }
        let done = self.finish_job(&mut job);
        if !done {
            self.jobs.insert(id, job);
        }
    }

    fn abort_settle(
        &mut self,
        job: &mut Job,
        attempt: Attempt,
        stage: Stage,
        result: WorkResult,
        events: &mut Vec<Event>,
    ) {
        let before = job.state;
        match result {
            WorkResult::Created(file_id) => {
                self.feed(job, UploadEvent::Created { attempt, file_id }, events);
            }
            WorkResult::Succeeded if matches!(stage, Stage::LinkExisting { .. }) => {
                self.feed(job, UploadEvent::Succeeded { attempt, stage }, events);
            }
            _ => {}
        }
        // A committing stage can return a positive fact that the machine rejects
        // only if the stage/attempt was wrong; a real commit still wins through
        // the reconciliation query.
        if matches!(job.state, UploadState::Cancelling { .. }) {
            self.settle_after_exit(job, attempt, stage, events);
        }
        self.observe(job, before, events);
    }

    fn settle_after_exit(&mut self, job: &mut Job, attempt: Attempt, stage: Stage, events: &mut Vec<Event>) {
        if committing(stage)
            && let Some(evidence) = job.bundle.as_mut().and_then(|bundle| bundle.evidence.take())
        {
            let Some(commit) = commit_stage(stage) else {
                self.advance(job, UploadEvent::Stopped { attempt }, events);
                return;
            };
            let token = CancelToken::default();
            job.work = WorkState::Running {
                attempt,
                kind: WorkKind::Settle { stage: commit },
                token: token.clone(),
            };
            self.spawn.spawn(Work::query(
                Arc::clone(&self.answers),
                Arc::clone(&self.seams),
                job.id,
                attempt,
                WorkKind::Settle { stage: commit },
                evidence,
            ));
            return;
        }
        self.advance(job, UploadEvent::Stopped { attempt }, events);
    }

    fn settle_answer(
        &mut self,
        job: &mut Job,
        attempt: Attempt,
        stage: crate::CommitStage,
        result: WorkResult,
        events: &mut Vec<Event>,
    ) {
        match result {
            WorkResult::Committed(file_id) => match stage {
                crate::CommitStage::Finalize => {
                    self.feed(job, UploadEvent::Created { attempt, file_id }, events);
                }
                crate::CommitStage::LinkExisting { file_id: expected } if file_id == expected => {
                    self.feed(
                        job,
                        UploadEvent::Succeeded {
                            attempt,
                            stage: stage.stage(),
                        },
                        events,
                    );
                }
                crate::CommitStage::LinkExisting { .. } => {
                    self.feed(
                        job,
                        UploadEvent::SettlementFailed {
                            attempt,
                            reason: Failure::Io,
                        },
                        events,
                    );
                }
            },
            WorkResult::Absent => {
                self.feed(job, UploadEvent::Stopped { attempt }, events);
            }
            WorkResult::Failed(reason) => {
                self.feed(job, UploadEvent::SettlementFailed { attempt, reason }, events);
            }
            WorkResult::Panicked => {
                self.feed(
                    job,
                    UploadEvent::SettlementFailed {
                        attempt,
                        reason: Failure::Panic,
                    },
                    events,
                );
            }
            _ => {
                self.feed(
                    job,
                    UploadEvent::SettlementFailed {
                        attempt,
                        reason: Failure::Io,
                    },
                    events,
                );
            }
        }
    }
}

fn is_cpu_stage(stage: Stage) -> bool {
    matches!(stage, Stage::Hash | Stage::Metadata | Stage::Thumbnail | Stage::Encrypt)
}

fn committing(stage: Stage) -> bool {
    matches!(stage, Stage::Finalize | Stage::LinkExisting { .. })
}

fn commit_stage(stage: Stage) -> Option<crate::CommitStage> {
    match stage {
        Stage::Finalize => Some(crate::CommitStage::Finalize),
        Stage::LinkExisting { file_id } => Some(crate::CommitStage::LinkExisting { file_id }),
        Stage::Read
        | Stage::Hash
        | Stage::Dedupe
        | Stage::Metadata
        | Stage::Thumbnail
        | Stage::Encrypt
        | Stage::UploadUrls
        | Stage::Put => None,
    }
}

#[cfg(test)]
#[path = "runner/fixture_tests.rs"]
mod fixture;
#[cfg(test)]
#[path = "runner/scenario_tests.rs"]
mod scenario_tests;
#[cfg(test)]
#[path = "runner/tests.rs"]
mod tests;
