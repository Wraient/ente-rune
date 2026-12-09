//! Effect application: dispatch, settlement and artifact lifetime. Kept out of the
//! public runner surface so the command/answer boundary stays readable.
use super::{
    Event, MAX_ADMITTED, MAX_CPU_STAGES, Runner,
    bundle::Bundle,
    is_cpu_stage,
    job::{Job, Waiting, WorkState},
    seams::{CancelToken, JobId, JournalEntry},
    work::{Work, WorkKind},
};
use crate::{Attempt, Failure, Stage, UploadEffect, UploadEvent, UploadState, machine};
use std::sync::Arc;

impl Runner {
    pub(crate) fn feed(&mut self, job: &mut Job, event: UploadEvent, events: &mut Vec<Event>) {
        let before = job.state;
        self.advance(job, event, events);
        self.observe(job, before, events);
    }

    /// Feed an event from inside another effect batch. The outermost `feed` owns
    /// publication, so a nested failure is reported exactly once.
    pub(crate) fn advance(&mut self, job: &mut Job, event: UploadEvent, events: &mut Vec<Event>) {
        let effects = machine::step(&mut job.state, event);
        self.apply(job, effects, events);
    }

    pub(crate) fn apply(&mut self, job: &mut Job, effects: Vec<UploadEffect>, events: &mut Vec<Event>) {
        for effect in effects {
            match effect {
                UploadEffect::Run { attempt, stage } => {
                    if job.bundle.is_none() {
                        let Some(spec) = job.spec.take() else {
                            self.advance(
                                job,
                                UploadEvent::Failed {
                                    attempt,
                                    stage,
                                    reason: Failure::Io,
                                },
                                events,
                            );
                            continue;
                        };
                        job.bundle = Some(Bundle::new(spec, attempt));
                    }
                    job.work = WorkState::Pending { attempt, stage };
                }
                UploadEffect::Restart {
                    previous,
                    attempt,
                    stage,
                } => {
                    let Some(mut bundle) = job.bundle.take() else {
                        self.advance(
                            job,
                            UploadEvent::Failed {
                                attempt,
                                stage,
                                reason: Failure::Io,
                            },
                            events,
                        );
                        continue;
                    };
                    if Bundle::needs_fresh_artifacts(stage) && self.seams.spool.discard(bundle.spool_id()).is_err() {
                        bundle.attempt = previous;
                        job.bundle = Some(bundle);
                        self.advance(
                            job,
                            UploadEvent::Failed {
                                attempt,
                                stage,
                                reason: Failure::Io,
                            },
                            events,
                        );
                        continue;
                    }
                    if Bundle::needs_fresh_artifacts(stage) {
                        bundle.generation = bundle.generation.saturating_add(1);
                    }
                    bundle.retire(stage);
                    bundle.attempt = attempt;
                    job.bundle = Some(bundle);
                    job.work = WorkState::Pending { attempt, stage };
                }
                UploadEffect::Abort { attempt, stage } => {
                    self.abort(job, attempt, stage, events);
                }
                UploadEffect::Reconcile { attempt, evidence: _ } => {
                    let Some(record) = job.bundle.as_mut().and_then(|bundle| bundle.evidence.take()) else {
                        // Evidence is recorded before the committing request starts, so
                        // without one no remote change can exist. Settle the intent as
                        // confirmed absent instead of stranding the job in Unresolved:
                        // a pre-commit source failure must stay retryable and cancellable.
                        self.advance(
                            job,
                            UploadEvent::Reconciled {
                                attempt,
                                result: crate::ReconcileResult::Absent,
                            },
                            events,
                        );
                        continue;
                    };
                    let token = CancelToken::default();
                    job.work = WorkState::Running {
                        attempt,
                        kind: WorkKind::Reconcile,
                        token,
                    };
                    self.spawn.spawn(Work::query(
                        Arc::clone(&self.answers),
                        Arc::clone(&self.seams),
                        job.id,
                        attempt,
                        WorkKind::Reconcile,
                        record,
                    ));
                }
                UploadEffect::Discard { attempt } => {
                    if job.bundle.as_ref().is_some_and(|bundle| bundle.attempt == attempt)
                        && let Some(bundle) = job.bundle.take()
                    {
                        let _ = self.seams.spool.discard(bundle.spool_id());
                    }
                    // A stale `Committing` row after a failed settlement write is
                    // resolved by `Store::find_commit` on restart; it cannot resend.
                    let _ = self.seams.store.journal(JournalEntry::Settled { job: job.id, attempt });
                    // The bundle is gone: release its within-run dedupe claim.
                    self.seams.store.forget_job(job.id);
                }
                UploadEffect::Progress { stage, done, total } => {
                    events.push(Event::Progress {
                        job: job.id,
                        stage,
                        done,
                        total,
                    });
                }
                UploadEffect::Finished(outcome) => {
                    events.push(Event::Finished { job: job.id, outcome });
                }
            }
        }
    }

    pub(crate) fn abort(&mut self, job: &mut Job, attempt: Attempt, stage: Stage, events: &mut Vec<Event>) {
        let work = std::mem::replace(&mut job.work, WorkState::Idle);
        match work {
            WorkState::Running {
                attempt: current,
                kind: WorkKind::Stage(current_stage),
                token,
            } if current == attempt && current_stage == stage => {
                token.cancel();
                job.work = WorkState::Aborting { attempt, stage };
            }
            WorkState::Pending {
                attempt: current,
                stage: current_stage,
            } if current == attempt && current_stage == stage => {
                self.settle_after_exit(job, attempt, stage, events);
            }
            other @ WorkState::Aborting { .. } => job.work = other,
            WorkState::Idle => self.settle_after_exit(job, attempt, stage, events),
            other => job.work = other,
        }
    }

    pub(crate) fn observe(&mut self, job: &mut Job, before: UploadState, events: &mut Vec<Event>) {
        if before == job.state {
            return;
        }
        match job.state {
            UploadState::Failed { reason, .. } => events.push(Event::Failed { job: job.id, reason }),
            UploadState::Cancelled => events.push(Event::Cancelled { job: job.id }),
            UploadState::Unresolved { reason, .. } => events.push(Event::Unresolved { job: job.id, reason }),
            UploadState::Exhausted => events.push(Event::Exhausted { job: job.id }),
            UploadState::Queued
            | UploadState::Running { .. }
            | UploadState::Cancelling { .. }
            | UploadState::Reconciling { .. }
            | UploadState::SettlementExhausted(_)
            | UploadState::Complete(_) => {}
        }
    }

    /// Releases active admission and removes the local bundle at a terminal state.
    /// A failed/unresolved job keeps its bundle for an explicit retry.
    pub(crate) fn finish_job(&mut self, job: &mut Job) -> bool {
        if matches!(
            job.state,
            UploadState::Failed { .. } | UploadState::Unresolved { .. } | UploadState::SettlementExhausted(_)
        ) {
            job.waiting = None;
            self.release_slot(job);
            return false;
        }
        if !job.terminal() {
            return false;
        }
        job.waiting = None;
        if let Some(bundle) = job.bundle.take() {
            let _ = self.seams.spool.discard(bundle.spool_id());
        }
        self.release_slot(job);
        true
    }

    pub(crate) fn release_slot(&mut self, job: &mut Job) {
        if job.admitted {
            job.admitted = false;
            self.admitted = self.admitted.saturating_sub(1);
        }
    }

    pub(crate) fn admit(&mut self, job: &mut Job, waiting: Waiting, events: &mut Vec<Event>) {
        job.admitted = true;
        job.waiting = None;
        self.admitted += 1;
        let event = match waiting {
            Waiting::Start => UploadEvent::Start,
            Waiting::Retry => UploadEvent::Retry,
        };
        self.feed(job, event, events);
    }

    pub(crate) fn pump(&mut self, events: &mut Vec<Event>) {
        while !self.closing && self.admitted < MAX_ADMITTED {
            let Some(id) = self.waiting.pop_front() else {
                break;
            };
            let Some(mut job) = self.jobs.remove(&id) else {
                continue;
            };
            let Some(waiting) = job.waiting.take() else {
                self.jobs.insert(id, job);
                continue;
            };
            if job.admitted {
                self.jobs.insert(id, job);
                continue;
            }
            self.admit(&mut job, waiting, events);
            let done = self.finish_job(&mut job);
            if !done {
                self.jobs.insert(id, job);
            }
        }
        if self.closing {
            return;
        }
        loop {
            let ids: Vec<JobId> = self
                .jobs
                .iter()
                .filter(|(_, job)| matches!(job.work, WorkState::Pending { .. }))
                .map(|(id, _)| *id)
                .collect();
            let mut dispatched = false;
            for id in ids {
                let Some(job) = self.jobs.get(&id) else {
                    continue;
                };
                let WorkState::Pending { stage, .. } = job.work else {
                    continue;
                };
                if is_cpu_stage(stage) && self.cpu_running >= MAX_CPU_STAGES {
                    continue;
                }
                self.dispatch(id, events);
                dispatched = true;
            }
            if !dispatched {
                break;
            }
        }
    }

    pub(crate) fn dispatch(&mut self, id: JobId, events: &mut Vec<Event>) {
        let Some(mut job) = self.jobs.remove(&id) else {
            return;
        };
        let WorkState::Pending { attempt, stage } = job.work else {
            self.jobs.insert(id, job);
            return;
        };
        let Some(bundle) = job.bundle.take() else {
            self.feed(
                &mut job,
                UploadEvent::Failed {
                    attempt,
                    stage,
                    reason: Failure::Io,
                },
                events,
            );
            let done = self.finish_job(&mut job);
            if !done {
                self.jobs.insert(id, job);
            }
            return;
        };
        let token = CancelToken::default();
        if is_cpu_stage(stage) {
            self.cpu_running += 1;
        }
        job.work = WorkState::Running {
            attempt,
            kind: WorkKind::Stage(stage),
            token: token.clone(),
        };
        self.spawn.spawn(Work::stage(
            Arc::clone(&self.answers),
            Arc::clone(&self.seams),
            id,
            attempt,
            stage,
            bundle,
            token,
        ));
        self.jobs.insert(id, job);
    }

    pub(crate) fn discard_orphan(&self, bundle: Option<Bundle>) {
        if let Some(bundle) = bundle {
            let _ = self.seams.spool.discard(bundle.spool_id());
        }
    }
}
