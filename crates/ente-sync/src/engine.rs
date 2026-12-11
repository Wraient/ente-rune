//! Pure scheduling machine for the engine's signed-in work: diff sync and thumbnail
//! jobs. `step` performs no I/O; the runner (`runner.rs`) owns the tasks and
//! performs every returned effect. Stale answers are dropped here by attempt: a sync
//! finish names its attempt, a media finish names its ticket, and a thumbnail is delivered
//! only for the current generation. (Visibility is re-checked by the runner at publish.)

use std::collections::HashMap;

use crate::{Operation, ThumbOwner, ThumbRequest};

/// One started media job. `Running` may still deliver its answer; `Cancelling` was
/// aborted and its completion is dropped without delivering. Both variants stay counted
/// in `active` until their completion arrives, so at most `MAX_ACTIVE` tasks ever run:
/// a cancel never overlaps fresh jobs beyond the cap, and a cancellation marker can
/// never exist without its active job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobPhase {
    Running(Job),
    Cancelling(Job),
}

impl JobPhase {
    fn job(self) -> Job {
        match self {
            JobPhase::Running(job) | JobPhase::Cancelling(job) => job,
        }
    }
}
pub(crate) const MAX_ACTIVE: usize = 8;
pub(crate) const MAX_PENDING: usize = 256;
/// Undrained UI events at which no new media job starts (the queue holds 64).
pub(crate) const MAX_BACKLOG: usize = 48;
/// Thumbnail bytes written between cache trims while a batch is still running.
pub(crate) const TRIM_EVERY_BYTES: usize = 8 * 1024 * 1024;

/// Names one started media job; never reused within an engine's lifetime.
pub(crate) type Ticket = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Job {
    pub id: i64,
    /// Thumbnail generation.
    pub generation: u64,
    /// Per-attempt token; a thumbnail's admission minted it.
    pub token: u64,
    pub priority: u8,
    /// Which consumer admitted this attempt; supersede and cancel rules never cross owners.
    pub owner: crate::ThumbOwner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncPhase {
    Idle,
    Running {
        attempt: u64,
    },
    /// A sync is running and one more was requested meanwhile (for example a
    /// mutation's post-success reconcile): it starts when the running attempt
    /// finishes. Further requests change nothing — one queued reconcile is
    /// enough, and syncs never run concurrently.
    ReconcileQueued {
        attempt: u64,
    },
}

/// Work owned by one signed-in session. Signing out drops it whole.
pub(crate) struct Work<S> {
    session: S,
    sync: SyncPhase,
    pending: Vec<Job>,
    active: HashMap<Ticket, JobPhase>,
    cache_bytes_since_trim: usize,
    /// Per-owner thumbnail fence: the newest generation each consumer admitted. A batch
    /// older than its owner's fence is stale (its consumer already reset); a newer one
    /// fences that owner's older jobs without touching other owners.
    thumb_current: HashMap<ThumbOwner, u64>,
}

pub(crate) enum EngineState<S> {
    SignedOut,
    SignedIn(Work<S>),
    /// Logout stopped all work but could not record the sign-out durably, so nothing was
    /// revoked or cleared. The session is kept only to revoke it when `SignOut` is retried.
    SignOutAborted(S),
}

/// Id sources that must stay monotonic across sign-ins, so an answer for an attempt of a
/// previous session can never match an attempt of the next one.
#[derive(Default)]
pub(crate) struct Counters {
    sync_attempts: u64,
    tickets: Ticket,
}

pub(crate) struct Scheduler<S> {
    state: EngineState<S>,
    counters: Counters,
}

pub(crate) enum EngineEvent<S> {
    SignedIn(S),
    /// Logout: stop and await all work, then clean up local state.
    SignOut,
    /// The runner's periodic timer elapsed (every 5 minutes, official
    /// `use-gallery-library.ts:223-226` at rev 82415edd). While signed in this
    /// is a sync request coalesced by `SyncPhase` like any other; while signed
    /// out it is ignored silently (no error event, no log) so the idle timer
    /// never churns the UI.
    SyncTimerElapsed,
    /// The `SignedOut` effect could not write its durable record and changed nothing.
    SignOutAborted(S),
    SyncRequested,
    SyncFinished {
        attempt: u64,
    },
    Thumbnails {
        requests: Vec<ThumbRequest>,
        priority: u8,
        generation: u64,
        owner: ThumbOwner,
    },
    CancelThumbnails {
        requests: Vec<ThumbRequest>,
        generation: u64,
        owner: ThumbOwner,
    },
    /// Start whatever may run now. `backlog` is the number of undrained UI events.
    /// Only jobs at their owner's current fence start; one consumer's fence never
    /// retains or drops another's jobs.
    Pump {
        backlog: usize,
    },
    MediaFinished {
        ticket: Ticket,
    },
    /// Bytes the runner added to the thumbnail cache after a `MediaFinished`.
    Published {
        bytes: usize,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EngineEffect<S> {
    LoginRequired(Operation),
    StartSync {
        attempt: u64,
        session: S,
    },
    /// Abort the running sync and wait for it to stop.
    StopSync,
    StartMedia {
        ticket: Ticket,
        job: Job,
        session: S,
    },
    /// Stop one job.
    Abort(Ticket),
    /// Wait for every media job to finish before the next effect.
    DrainMedia,
    /// Publish the result of this finished job (errors included).
    Deliver(Job),
    /// These requested thumbnails were not queued: the pending queue is full.
    /// `watermark` is the highest attempt token in the batch this notice covers, so the
    /// gallery can tell a pre-notice attempt (defer when the list truncates) from a
    /// post-notice re-admission (leave alone): tokens only grow.
    Overloaded {
        generation: u64,
        requests: Vec<ThumbRequest>,
        watermark: u64,
        owner: ThumbOwner,
    },
    TrimCache,
    /// All work has stopped; clean up local state, revoking `session` if there was one.
    SignedOut {
        session: Option<S>,
    },
}

impl<S: Clone> Scheduler<S> {
    pub fn new(session: Option<S>) -> Self {
        Self {
            state: session.map_or(EngineState::SignedOut, |s| EngineState::SignedIn(Work::new(s))),
            counters: Counters::default(),
        }
    }

    pub fn session(&self) -> Option<&S> {
        match &self.state {
            EngineState::SignedIn(work) => Some(&work.session),
            EngineState::SignedOut | EngineState::SignOutAborted(_) => None,
        }
    }

    // New State/Event variants must be answered here explicitly, never by a wildcard.
    #[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
    pub fn step(&mut self, event: EngineEvent<S>) -> Vec<EngineEffect<S>> {
        use EngineEffect as Fx;
        use EngineEvent as Ev;
        let counters = &mut self.counters;
        match (&mut self.state, event) {
            (state, Ev::SignedIn(session)) => {
                let mut effects = match state {
                    EngineState::SignedIn(work) => work.stop(),
                    EngineState::SignedOut | EngineState::SignOutAborted(_) => Vec::new(),
                };
                *state = EngineState::SignedIn(Work::new(session));
                effects.retain(|e| !matches!(e, Fx::SignedOut { .. }));
                effects
            }
            (state, Ev::SignOut) => {
                let effects = match state {
                    EngineState::SignedIn(work) => work.stop(),
                    EngineState::SignedOut => vec![Fx::SignedOut { session: None }],
                    EngineState::SignOutAborted(session) => vec![Fx::SignedOut {
                        session: Some(session.clone()),
                    }],
                };
                *state = EngineState::SignedOut;
                effects
            }
            (state, Ev::SignOutAborted(session)) => {
                if matches!(state, EngineState::SignedOut) {
                    *state = EngineState::SignOutAborted(session);
                }
                Vec::new()
            }
            (EngineState::SignedOut | EngineState::SignOutAborted(_), event) => match event {
                Ev::SyncRequested => vec![Fx::LoginRequired(Operation::Sync)],
                Ev::Thumbnails { .. } => vec![Fx::LoginRequired(Operation::Thumbnail)],
                // SignedIn/SignOut/SignOutAborted never reach here (answered above for every
                // state); the rest are ignored while signed out. Listed so a new EngineEvent
                // variant forces an answer here instead of silently falling through.
                Ev::SignedIn(_)
                | Ev::SignOut
                | Ev::SignOutAborted(_)
                | Ev::SyncTimerElapsed
                | Ev::SyncFinished { .. }
                | Ev::CancelThumbnails { .. }
                | Ev::Pump { .. }
                | Ev::MediaFinished { .. }
                | Ev::Published { .. } => Vec::new(),
            },
            (EngineState::SignedIn(work), Ev::SyncRequested | Ev::SyncTimerElapsed) => match work.sync {
                SyncPhase::Idle => {
                    counters.sync_attempts += 1;
                    let attempt = counters.sync_attempts;
                    work.sync = SyncPhase::Running { attempt };
                    vec![Fx::StartSync {
                        attempt,
                        session: work.session.clone(),
                    }]
                }
                SyncPhase::Running { attempt } => {
                    work.sync = SyncPhase::ReconcileQueued { attempt };
                    Vec::new()
                }
                SyncPhase::ReconcileQueued { .. } => Vec::new(),
            },
            (EngineState::SignedIn(work), Ev::SyncFinished { attempt }) => match work.sync {
                SyncPhase::Running { attempt: running } if running == attempt => {
                    work.sync = SyncPhase::Idle;
                    Vec::new()
                }
                SyncPhase::ReconcileQueued { attempt: running } if running == attempt => {
                    counters.sync_attempts += 1;
                    let next = counters.sync_attempts;
                    work.sync = SyncPhase::Running { attempt: next };
                    vec![Fx::StartSync {
                        attempt: next,
                        session: work.session.clone(),
                    }]
                }
                SyncPhase::Idle => Vec::new(),
                SyncPhase::Running { .. } => Vec::new(),
                SyncPhase::ReconcileQueued { .. } => Vec::new(),
            },
            (
                EngineState::SignedIn(work),
                Ev::Thumbnails {
                    requests,
                    priority,
                    generation,
                    owner,
                },
            ) => {
                if !work.thumb_fence(owner, generation) {
                    return Vec::new();
                }
                let mut effects = work.supersede(generation, owner);
                // Pending work stays bounded; what does not fit is reported, never dropped.
                // The notice covers every token in this batch: tokens only grow, so any
                // admission minted after this batch has a larger token than `watermark`.
                // Same-owner requests dedupe and supersede exactly as before; another
                // owner's jobs for the same file coexist, so one feature's album cover
                // never aborts the other feature's timeline tile for the same file.
                let watermark = requests.iter().map(|r| r.token).max().unwrap_or(0);
                let mut rejected = Vec::new();
                for req in requests {
                    let queued_same = work.pending.iter().any(|p| {
                        p.owner == owner && p.id == req.id && p.generation == generation && p.token == req.token
                    });
                    // A cancelled ticket can never deliver (its completion is dropped), so a
                    // re-request of the same attempt must not dedupe against it: deduping
                    // would leave the attempt queued nowhere and answered never.
                    let running_same = work.active.values().any(|phase| {
                        let p = phase.job();
                        p.owner == owner
                            && p.id == req.id
                            && p.generation == generation
                            && p.token == req.token
                            && matches!(phase, JobPhase::Running(_))
                    });
                    if queued_same || running_same {
                        continue;
                    }
                    // A newer admission of the same tile supersedes the older one: drop the
                    // queued stale-token job and abort the running one, so its late answer
                    // (keyed by the old token) can never be mistaken for this request's.
                    // Scoped to this owner: another consumer's attempt for the same file
                    // keeps its own job and its own answer.
                    work.pending
                        .retain(|p| p.owner != owner || !(p.id == req.id && p.generation == generation));
                    effects.extend(
                        work.abort_matching(|p| p.owner == owner && p.id == req.id && p.generation == generation),
                    );
                    if work.pending.len() >= MAX_PENDING {
                        rejected.push(req);
                        continue;
                    }
                    work.pending.push(Job {
                        id: req.id,
                        generation,
                        token: req.token,
                        priority,
                        owner,
                    });
                }
                if !rejected.is_empty() {
                    effects.push(Fx::Overloaded {
                        generation,
                        requests: rejected,
                        watermark,
                        owner,
                    });
                }
                effects
            }
            (
                EngineState::SignedIn(work),
                Ev::CancelThumbnails {
                    requests,
                    generation,
                    owner,
                },
            ) => {
                if !work.thumb_fence(owner, generation) {
                    return Vec::new();
                }
                work.cancel_ids(&requests, generation, owner)
            }
            (EngineState::SignedIn(work), Ev::Pump { backlog }) => {
                let thumb_current = &work.thumb_current;
                work.pending
                    .retain(|p| thumb_current.get(&p.owner).is_some_and(|cur| *cur == p.generation));
                work.pending.sort_by_key(|p| std::cmp::Reverse(p.priority));
                let mut effects = Vec::new();
                while work.active.len() < MAX_ACTIVE && backlog < MAX_BACKLOG {
                    let Some(job) = next_pending(&mut work.pending) else {
                        break;
                    };
                    counters.tickets += 1;
                    let ticket = counters.tickets;
                    work.active.insert(ticket, JobPhase::Running(job));
                    effects.push(Fx::StartMedia {
                        ticket,
                        job,
                        session: work.session.clone(),
                    });
                }
                effects
            }
            (EngineState::SignedIn(work), Ev::MediaFinished { ticket }) => {
                let Some(phase) = work.active.remove(&ticket) else {
                    return Vec::new();
                };
                // A `Cancelling` job was aborted by an id cancel or a supersede: the runner
                // already stopped the task, and no newer admission may ever see this answer.
                // It stayed counted in `active` until now so replacements never overlap
                // aborted jobs beyond `MAX_ACTIVE`.
                match phase {
                    JobPhase::Cancelling(_) => Vec::new(),
                    JobPhase::Running(job) => {
                        if work
                            .thumb_current
                            .get(&job.owner)
                            .is_some_and(|cur| *cur == job.generation)
                        {
                            vec![Fx::Deliver(job)]
                        } else {
                            Vec::new()
                        }
                    }
                }
            }
            (EngineState::SignedIn(work), Ev::Published { bytes }) => {
                work.cache_bytes_since_trim += bytes;
                let idle = work.active.is_empty() && work.pending.is_empty();
                if work.cache_bytes_since_trim >= TRIM_EVERY_BYTES || idle {
                    work.cache_bytes_since_trim = 0;
                    vec![Fx::TrimCache]
                } else {
                    Vec::new()
                }
            }
        }
    }
}

impl<S: Clone> Work<S> {
    fn new(session: S) -> Self {
        Self {
            session,
            sync: SyncPhase::Idle,
            pending: Vec::new(),
            active: HashMap::new(),
            cache_bytes_since_trim: 0,
            thumb_current: HashMap::new(),
        }
    }

    /// The fence for `owner`: batches below it are stale, batches above it move it.
    /// An unknown owner records its first batch, so only older batches are ever stale.
    fn thumb_fence(&mut self, owner: ThumbOwner, generation: u64) -> bool {
        if self
            .thumb_current
            .get(&owner)
            .is_some_and(|current| generation < *current)
        {
            return false;
        }
        self.thumb_current.insert(owner, generation);
        true
    }

    /// Marks the matching running jobs `Cancelling` and returns one `Abort` per job. Aborted
    /// jobs stay counted in `active` until their completion arrives (which `MediaFinished`
    /// then drops without delivering), so `Pump` never starts replacements beyond `MAX_ACTIVE`
    /// while they wind down. Re-aborting an already-`Cancelling` job still emits its `Abort`
    /// (the runner tolerates the duplicate); only its completion clears the entry.
    fn abort_matching(&mut self, mut matches: impl FnMut(&Job) -> bool) -> Vec<EngineEffect<S>> {
        let mut stale: Vec<Ticket> = self
            .active
            .iter()
            .filter(|(_, phase)| matches(&phase.job()))
            .map(|(t, _)| *t)
            .collect();
        stale.sort_unstable();
        for ticket in &stale {
            if let Some(JobPhase::Running(job)) = self.active.get(ticket).copied() {
                self.active.insert(*ticket, JobPhase::Cancelling(job));
            }
        }
        stale.into_iter().map(EngineEffect::Abort).collect()
    }

    /// A newer generation discards queued stale thumbnails and aborts running ones, for
    /// this owner only. Every job the scheduler owns is a thumbnail: cancel predicates
    /// cannot name viewer work (the leased fetch/decode lane lives in `ViewerRunner`,
    /// outside this scheduler), so no cancel path can strand viewer work without an answer.
    fn supersede(&mut self, generation: u64, owner: ThumbOwner) -> Vec<EngineEffect<S>> {
        self.pending.retain(|p| p.owner != owner || p.generation == generation);
        self.abort_matching(|p| p.owner == owner && p.generation != generation)
    }

    /// Aborts only dropped thumbnails: queued/running jobs matching a cancelled
    /// `(id, token)` pair of this owner, plus stale-generation thumbnails of this owner
    /// left by a target-size change (which drops every entry). Retained tiles keep their
    /// in-flight fetch, so a `Rest` or scroll reversal never restarts visible downloads
    /// (issue #18). A re-admission of a dropped tile mints a new token, so even if its cancel
    /// was dropped with a full command queue, its new request supersedes the orphan at admission
    /// and the orphan's late answer (keyed by the old token) can never be mistaken for the
    /// new request's; only the orphaned batch's bandwidth is wasted.
    /// Jobs marked `Cancelling` leave `active` only when their completion arrives, so a late
    /// completion for one is a no-op (its bytes still fold into the trim budget via the
    /// gate); only `Running` jobs can still deliver.
    ///
    /// Another owner's jobs are never touched: one feature's cancel or fence never aborts
    /// the other feature's in-flight thumbnails, even for the same file.
    fn cancel_ids(&mut self, requests: &[ThumbRequest], generation: u64, owner: ThumbOwner) -> Vec<EngineEffect<S>> {
        self.pending.retain(|p| {
            p.owner != owner
                || (p.generation == generation && !requests.iter().any(|r| r.id == p.id && r.token == p.token))
        });
        self.abort_matching(|p| {
            p.owner == owner
                && (p.generation != generation || requests.iter().any(|r| r.id == p.id && r.token == p.token))
        })
    }

    fn stop(&mut self) -> Vec<EngineEffect<S>> {
        let mut effects = Vec::new();
        if self.sync != SyncPhase::Idle {
            effects.push(EngineEffect::StopSync);
        }
        let mut tickets: Vec<Ticket> = self.active.keys().copied().collect();
        tickets.sort_unstable();
        effects.extend(tickets.into_iter().map(EngineEffect::Abort));
        effects.push(EngineEffect::DrainMedia);
        effects.push(EngineEffect::SignedOut {
            session: Some(self.session.clone()),
        });
        effects
    }
}

/// Next runnable job, in queue order.
fn next_pending(pending: &mut Vec<Job>) -> Option<Job> {
    if pending.is_empty() {
        return None;
    }
    Some(pending.remove(0))
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
