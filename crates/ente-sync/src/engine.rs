//! Pure scheduling machine for the engine's signed-in work: diff sync, thumbnail and
//! full-file jobs. `step` performs no I/O; the runner (`runner.rs`) owns the tasks and
//! performs every returned effect. Stale answers are dropped here by attempt: a sync
//! finish names its attempt, a media finish names its ticket, and a thumbnail is delivered
//! only for the current generation. (Visibility is re-checked by the runner at publish.)

use std::collections::HashMap;

use crate::Operation;

/// Media jobs in flight, including aborted ones not yet joined.
pub(crate) const MAX_ACTIVE: usize = 8;
pub(crate) const MAX_PENDING: usize = 256;
/// Undrained UI events at which no new media job starts (the queue holds 64).
pub(crate) const MAX_BACKLOG: usize = 48;
/// Thumbnail bytes written between cache trims while a batch is still running.
pub(crate) const TRIM_EVERY_BYTES: usize = 8 * 1024 * 1024;

/// Names one started media job; never reused within an engine's lifetime.
pub(crate) type Ticket = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Media {
    Thumbnail,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Job {
    pub id: i64,
    /// Thumbnail generation; for a full file, the request number that names its output path.
    pub generation: u64,
    pub priority: u8,
    pub media: Media,
}

#[derive(Debug, PartialEq, Eq)]
enum SyncPhase {
    Idle,
    Running { attempt: u64 },
}

/// Work owned by one signed-in session. Signing out drops it whole.
pub(crate) struct Work<S> {
    session: S,
    sync: SyncPhase,
    pending: Vec<Job>,
    active: HashMap<Ticket, Job>,
    cache_bytes_since_trim: usize,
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
    full_requests: u64,
}

pub(crate) struct Scheduler<S> {
    state: EngineState<S>,
    counters: Counters,
}

pub(crate) enum EngineEvent<S> {
    SignedIn(S),
    /// Logout: stop and await all work, then clean up local state.
    SignOut,
    /// The `SignedOut` effect could not write its durable record and changed nothing.
    SignOutAborted(S),
    SyncRequested,
    SyncFinished {
        attempt: u64,
    },
    Thumbnails {
        ids: Vec<i64>,
        priority: u8,
        generation: u64,
        /// The engine-wide generation when the command was handled.
        current: u64,
    },
    CancelThumbnails {
        ids: Vec<i64>,
        generation: u64,
        current: u64,
    },
    FullFile {
        id: i64,
    },
    /// Start whatever may run now. `backlog` is the number of undrained UI events.
    Pump {
        current: u64,
        backlog: usize,
    },
    MediaFinished {
        ticket: Ticket,
        current: u64,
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
    /// Stop one job. A full download is signalled and later awaited, never torn down mid-write.
    Abort(Ticket),
    /// Wait for every media job to finish before the next effect.
    DrainMedia,
    /// Publish the result of this finished job (errors included).
    Deliver(Job),
    /// These requested thumbnails were not queued: the pending queue is full.
    Overloaded {
        generation: u64,
        ids: Vec<i64>,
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
                Ev::FullFile { .. } => vec![Fx::LoginRequired(Operation::Download)],
                // SignedIn/SignOut/SignOutAborted never reach here (answered above for every
                // state); the rest are ignored while signed out. Listed so a new EngineEvent
                // variant forces an answer here instead of silently falling through.
                Ev::SignedIn(_)
                | Ev::SignOut
                | Ev::SignOutAborted(_)
                | Ev::SyncFinished { .. }
                | Ev::CancelThumbnails { .. }
                | Ev::Pump { .. }
                | Ev::MediaFinished { .. }
                | Ev::Published { .. } => Vec::new(),
            },
            (EngineState::SignedIn(work), Ev::SyncRequested) => {
                if work.sync != SyncPhase::Idle {
                    return Vec::new();
                }
                counters.sync_attempts += 1;
                let attempt = counters.sync_attempts;
                work.sync = SyncPhase::Running { attempt };
                vec![Fx::StartSync {
                    attempt,
                    session: work.session.clone(),
                }]
            }
            (EngineState::SignedIn(work), Ev::SyncFinished { attempt }) => {
                if work.sync == (SyncPhase::Running { attempt }) {
                    work.sync = SyncPhase::Idle;
                }
                Vec::new()
            }
            (
                EngineState::SignedIn(work),
                Ev::Thumbnails {
                    ids,
                    priority,
                    generation,
                    current,
                },
            ) => {
                if generation != current {
                    return Vec::new();
                }
                let mut effects = work.supersede(generation);
                // Pending work stays bounded; what does not fit is reported, never dropped.
                let mut rejected = Vec::new();
                for id in ids {
                    let queued = work.pending.iter().any(|p| p.id == id && p.media == Media::Thumbnail);
                    let running = work
                        .active
                        .values()
                        .any(|p| p.id == id && p.media == Media::Thumbnail && p.generation == generation);
                    if queued || running {
                        continue;
                    }
                    if work.pending.len() >= MAX_PENDING {
                        rejected.push(id);
                        continue;
                    }
                    work.pending.push(Job {
                        id,
                        generation,
                        priority,
                        media: Media::Thumbnail,
                    });
                }
                if !rejected.is_empty() {
                    effects.push(Fx::Overloaded {
                        generation,
                        ids: rejected,
                    });
                }
                effects
            }
            (
                EngineState::SignedIn(work),
                Ev::CancelThumbnails {
                    ids,
                    generation,
                    current,
                },
            ) => {
                if generation != current {
                    return Vec::new();
                }
                work.cancel_ids(&ids, generation)
            }
            (EngineState::SignedIn(work), Ev::FullFile { id }) => {
                // Only the latest pending full-file request is kept.
                work.pending.retain(|p| p.media != Media::Full);
                if !work.active.values().any(|p| p.media == Media::Full && p.id == id) {
                    counters.full_requests += 1;
                    work.pending.push(Job {
                        id,
                        generation: counters.full_requests,
                        priority: 255,
                        media: Media::Full,
                    });
                }
                Vec::new()
            }
            (EngineState::SignedIn(work), Ev::Pump { current, backlog }) => {
                work.pending
                    .retain(|p| p.media == Media::Full || p.generation == current);
                work.pending.sort_by_key(|p| std::cmp::Reverse(p.priority));
                let mut effects = Vec::new();
                while work.active.len() < MAX_ACTIVE && backlog < MAX_BACKLOG {
                    let Some(job) = next_pending(&mut work.pending, &work.active) else {
                        break;
                    };
                    counters.tickets += 1;
                    let ticket = counters.tickets;
                    work.active.insert(ticket, job);
                    effects.push(Fx::StartMedia {
                        ticket,
                        job,
                        session: work.session.clone(),
                    });
                }
                effects
            }
            (EngineState::SignedIn(work), Ev::MediaFinished { ticket, current }) => {
                let Some(job) = work.active.remove(&ticket) else {
                    return Vec::new();
                };
                if job.media == Media::Full || job.generation == current {
                    vec![Fx::Deliver(job)]
                } else {
                    Vec::new()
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
        }
    }

    /// A newer generation discards queued stale thumbnails and aborts running ones.
    fn supersede(&mut self, generation: u64) -> Vec<EngineEffect<S>> {
        self.pending
            .retain(|p| p.media == Media::Full || p.generation == generation);
        let mut stale: Vec<Ticket> = (self.active.iter())
            .filter(|(_, p)| p.media == Media::Thumbnail && p.generation != generation)
            .map(|(t, _)| *t)
            .collect();
        stale.sort_unstable();
        stale.into_iter().map(EngineEffect::Abort).collect()
    }

    /// Aborts only dropped thumbnails: queued/running jobs for `ids`, plus any
    /// stale-generation thumbnails left by a target-size change (which bumps the
    /// generation and drops every entry). Retained tiles keep their in-flight fetch,
    /// so a `Rest` or scroll reversal never restarts visible downloads (issue #18).
    /// Aborted tickets leave `active` at once, so a late completion for one is a
    /// no-op (its bytes still fold into the trim budget via the gate); only retained
    /// jobs can still deliver.
    fn cancel_ids(&mut self, ids: &[i64], generation: u64) -> Vec<EngineEffect<S>> {
        self.pending
            .retain(|p| p.media == Media::Full || (p.generation == generation && !ids.contains(&p.id)));
        let mut stale: Vec<Ticket> = (self.active.iter())
            .filter(|(_, p)| p.media == Media::Thumbnail && (p.generation != generation || ids.contains(&p.id)))
            .map(|(t, _)| *t)
            .collect();
        stale.sort_unstable();
        for ticket in &stale {
            self.active.remove(ticket);
        }
        stale.into_iter().map(EngineEffect::Abort).collect()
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

/// Next runnable job. Full downloads are serialized: one runs, the latest one waits.
fn next_pending(pending: &mut Vec<Job>, active: &HashMap<Ticket, Job>) -> Option<Job> {
    let full_active = active.values().any(|p| p.media == Media::Full);
    let i = pending.iter().position(|p| !(p.media == Media::Full && full_active))?;
    Some(pending.remove(i))
}

#[cfg(test)]
mod tests {
    use super::*;
    use EngineEffect as Fx;
    use EngineEvent as Ev;

    fn signed_in() -> Scheduler<&'static str> {
        Scheduler::new(Some("session"))
    }

    fn thumbs(ids: &[i64], generation: u64) -> Ev<&'static str> {
        Ev::Thumbnails {
            ids: ids.to_vec(),
            priority: 1,
            generation,
            current: generation,
        }
    }

    fn started(effects: &[Fx<&'static str>]) -> Vec<(Ticket, i64, Media)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Fx::StartMedia { ticket, job, .. } => Some((*ticket, job.id, job.media)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn signed_out_requests_report_login_required_and_start_nothing() {
        let mut engine = Scheduler::<&str>::new(None);
        assert_eq!(engine.step(Ev::SyncRequested), vec![Fx::LoginRequired(Operation::Sync)]);
        assert_eq!(
            engine.step(thumbs(&[1], 0)),
            vec![Fx::LoginRequired(Operation::Thumbnail)]
        );
        assert_eq!(
            engine.step(Ev::FullFile { id: 1 }),
            vec![Fx::LoginRequired(Operation::Download)]
        );
        assert!(engine.step(Ev::Pump { current: 0, backlog: 0 }).is_empty());
    }

    #[test]
    fn sync_is_not_reentrant_and_stale_finish_is_ignored() {
        let mut engine = signed_in();
        assert_eq!(
            engine.step(Ev::SyncRequested),
            vec![Fx::StartSync {
                attempt: 1,
                session: "session"
            }]
        );
        assert!(engine.step(Ev::SyncRequested).is_empty(), "second sync while running");
        // A finish answering another attempt leaves the running sync in place.
        engine.step(Ev::SyncFinished { attempt: 7 });
        assert!(engine.step(Ev::SyncRequested).is_empty());
        engine.step(Ev::SyncFinished { attempt: 1 });
        assert!(matches!(
            engine.step(Ev::SyncRequested)[..],
            [Fx::StartSync { attempt: 2, .. }]
        ));
    }

    #[test]
    fn newer_generation_supersedes_queued_and_aborts_running_thumbnails() {
        let mut engine = signed_in();
        engine.step(thumbs(&[1, 2], 1));
        let first = started(&engine.step(Ev::Pump { current: 1, backlog: 0 }));
        assert_eq!(first.len(), 2);
        engine.step(thumbs(&[3], 1));
        // The UI moved on: generation 2 aborts both running jobs and drops queued id 3.
        let effects = engine.step(thumbs(&[4], 2));
        assert_eq!(effects, vec![Fx::Abort(first[0].0), Fx::Abort(first[1].0)]);
        let next = started(&engine.step(Ev::Pump { current: 2, backlog: 0 }));
        assert_eq!(next.iter().map(|s| s.1).collect::<Vec<_>>(), vec![4]);
        // The aborted job's answer is never delivered.
        assert!(
            engine
                .step(Ev::MediaFinished {
                    ticket: first[0].0,
                    current: 2
                })
                .is_empty()
        );
        assert_eq!(
            engine.step(Ev::MediaFinished {
                ticket: next[0].0,
                current: 2
            }),
            vec![Fx::Deliver(Job {
                id: 4,
                generation: 2,
                priority: 1,
                media: Media::Thumbnail
            })]
        );
    }

    #[test]
    fn cancellation_by_generation_only_honours_the_current_generation() {
        let mut engine = signed_in();
        engine.step(thumbs(&[1], 1));
        let running = started(&engine.step(Ev::Pump { current: 1, backlog: 0 }));
        // A request or cancel naming an old generation changes nothing.
        assert!(
            engine
                .step(Ev::CancelThumbnails {
                    ids: vec![1],
                    generation: 0,
                    current: 1
                })
                .is_empty()
        );
        let stale = Ev::Thumbnails {
            ids: vec![9],
            priority: 1,
            generation: 0,
            current: 1,
        };
        assert!(engine.step(stale).is_empty());
        engine.step(thumbs(&[2], 1));
        // The UI already bumped to 2 (the atomic moved first): the queued id is dropped too.
        assert_eq!(
            engine.step(Ev::CancelThumbnails {
                ids: vec![1, 2],
                generation: 2,
                current: 2
            }),
            vec![Fx::Abort(running[0].0)]
        );
        assert!(started(&engine.step(Ev::Pump { current: 2, backlog: 0 })).is_empty());
        // A result finishing after the generation moved is discarded.
        assert!(
            engine
                .step(Ev::MediaFinished {
                    ticket: running[0].0,
                    current: 2
                })
                .is_empty()
        );
    }

    #[test]
    fn cancel_by_ids_aborts_only_dropped_thumbnails_without_a_generation_bump() {
        // Issue #18: a Rest that drops the prefetch ring must not restart visible tiles.
        let mut engine = signed_in();
        // All four start running (4 < MAX_ACTIVE): visible 1, 2 and ring 3, 4.
        engine.step(thumbs(&[1, 2, 3, 4], 0));
        let running = started(&engine.step(Ev::Pump { current: 0, backlog: 0 }));
        assert_eq!(running.len(), 4.min(MAX_ACTIVE));
        // Drop only ring tiles 3 and 4 at the same generation.
        let effects = engine.step(Ev::CancelThumbnails {
            ids: vec![3, 4],
            generation: 0,
            current: 0,
        });
        let aborted: Vec<Ticket> = effects
            .iter()
            .filter_map(|e| match e {
                Fx::Abort(t) => Some(*t),
                _ => None,
            })
            .collect();
        let running_ids: std::collections::HashMap<Ticket, i64> =
            running.into_iter().map(|(t, id, _)| (t, id)).collect();
        for t in &aborted {
            assert!(
                matches!(running_ids.get(t), Some(3 | 4)),
                "cancel must abort only dropped ids, got ticket {t:?}"
            );
        }
        assert_eq!(aborted.len(), 2, "both dropped thumbnails must abort: {effects:?}");
        // Visible tiles were not aborted: no further abort, and their answers still deliver.
        assert!(
            engine
                .step(Ev::CancelThumbnails {
                    ids: vec![],
                    generation: 0,
                    current: 0
                })
                .is_empty()
        );
        for (ticket, id) in &running_ids {
            if *id == 1 || *id == 2 {
                assert_eq!(
                    engine.step(Ev::MediaFinished {
                        ticket: *ticket,
                        current: 0
                    }),
                    vec![Fx::Deliver(Job {
                        id: *id,
                        generation: 0,
                        priority: 1,
                        media: Media::Thumbnail
                    })]
                );
            }
        }
        // A late answer for an aborted drop is never delivered.
        for (ticket, id) in &running_ids {
            if *id == 3 || *id == 4 {
                assert!(
                    engine
                        .step(Ev::MediaFinished {
                            ticket: *ticket,
                            current: 0
                        })
                        .is_empty()
                );
            }
        }
    }

    #[test]
    fn one_full_file_at_a_time_and_only_the_latest_waits() {
        let mut engine = signed_in();
        engine.step(Ev::FullFile { id: 1 });
        let first = started(&engine.step(Ev::Pump { current: 0, backlog: 0 }));
        assert_eq!(first, vec![(first[0].0, 1, Media::Full)]);
        // A repeat of the running id is not queued again.
        engine.step(Ev::FullFile { id: 1 });
        engine.step(Ev::FullFile { id: 2 });
        engine.step(Ev::FullFile { id: 3 });
        engine.step(thumbs(&[7], 0));
        // The thumbnail may start beside the running download; full 3 waits.
        let effects = engine.step(Ev::Pump { current: 0, backlog: 0 });
        assert_eq!(started(&effects).iter().map(|s| s.1).collect::<Vec<_>>(), vec![7]);
        assert!(matches!(
            engine.step(Ev::MediaFinished {
                ticket: first[0].0,
                current: 5
            })[..],
            [Fx::Deliver(Job {
                id: 1,
                media: Media::Full,
                ..
            })]
        ));
        let next = started(&engine.step(Ev::Pump { current: 0, backlog: 0 }));
        assert_eq!(
            next.iter().map(|s| (s.1, s.2)).collect::<Vec<_>>(),
            vec![(3, Media::Full)]
        );
    }

    #[test]
    fn concurrency_and_backlog_bound_started_jobs() {
        let mut engine = signed_in();
        engine.step(thumbs(&(0..20).collect::<Vec<_>>(), 0));
        assert!(
            started(&engine.step(Ev::Pump {
                current: 0,
                backlog: MAX_BACKLOG
            }))
            .is_empty()
        );
        assert_eq!(
            started(&engine.step(Ev::Pump { current: 0, backlog: 0 })).len(),
            MAX_ACTIVE
        );
        assert!(started(&engine.step(Ev::Pump { current: 0, backlog: 0 })).is_empty());
    }

    #[test]
    fn sign_out_stops_everything_before_cleanup_and_late_answers_change_nothing() {
        let mut engine = signed_in();
        engine.step(Ev::SyncRequested);
        engine.step(Ev::FullFile { id: 1 });
        engine.step(thumbs(&[2], 0));
        let running = started(&engine.step(Ev::Pump { current: 0, backlog: 0 }));
        let effects = engine.step(Ev::SignOut);
        assert_eq!(effects[0], Fx::StopSync);
        assert_eq!(effects[1..3], [Fx::Abort(running[0].0), Fx::Abort(running[1].0)]);
        assert_eq!(
            effects[3..],
            [
                Fx::DrainMedia,
                Fx::SignedOut {
                    session: Some("session")
                }
            ]
        );
        assert!(engine.session().is_none());
        assert!(
            engine
                .step(Ev::MediaFinished {
                    ticket: running[0].0,
                    current: 0
                })
                .is_empty()
        );
        assert!(engine.step(Ev::SyncFinished { attempt: 1 }).is_empty());
        // Retrying logout while signed out still runs cleanup.
        assert_eq!(engine.step(Ev::SignOut), vec![Fx::SignedOut { session: None }]);
        // The next session's attempts never collide with the previous session's.
        engine.step(Ev::SignedIn("next"));
        assert!(matches!(
            engine.step(Ev::SyncRequested)[..],
            [Fx::StartSync {
                attempt: 2,
                session: "next"
            }]
        ));
    }

    #[test]
    fn thumbnails_beyond_the_pending_bound_are_reported_not_dropped() {
        let mut engine = signed_in();
        let ids: Vec<i64> = (0..300).collect();
        let effects = engine.step(thumbs(&ids, 1));
        assert_eq!(
            effects,
            vec![Fx::Overloaded {
                generation: 1,
                ids: (256..300).collect()
            }]
        );
        // Repeats of queued ids are not rejected; the queue is still full for new ones.
        assert_eq!(
            engine.step(thumbs(&[5, 400], 1)),
            vec![Fx::Overloaded {
                generation: 1,
                ids: vec![400]
            }]
        );
        let started = started(&engine.step(Ev::Pump { current: 1, backlog: 0 }));
        assert_eq!(started.len(), MAX_ACTIVE);
        assert!(
            engine.step(thumbs(&[400], 1)).is_empty(),
            "room again once jobs started"
        );
    }

    #[test]
    fn aborted_sign_out_keeps_the_session_for_the_retry_and_blocks_work() {
        let mut engine = signed_in();
        engine.step(Ev::SignOut);
        engine.step(Ev::SignOutAborted("session"));
        assert!(engine.session().is_none());
        assert_eq!(engine.step(Ev::SyncRequested), vec![Fx::LoginRequired(Operation::Sync)]);
        assert_eq!(
            engine.step(thumbs(&[1], 0)),
            vec![Fx::LoginRequired(Operation::Thumbnail)]
        );
        // The retry revokes the kept session; a further retry has nothing left to revoke.
        assert_eq!(
            engine.step(Ev::SignOut),
            vec![Fx::SignedOut {
                session: Some("session")
            }]
        );
        assert_eq!(engine.step(Ev::SignOut), vec![Fx::SignedOut { session: None }]);
    }

    #[test]
    fn cache_trims_every_eight_mib_and_when_the_batch_ends() {
        let mut engine = signed_in();
        engine.step(thumbs(&[1, 2], 0));
        let running = started(&engine.step(Ev::Pump { current: 0, backlog: 0 }));
        engine.step(Ev::MediaFinished {
            ticket: running[0].0,
            current: 0,
        });
        assert!(engine.step(Ev::Published { bytes: 1 }).is_empty());
        assert_eq!(
            engine.step(Ev::Published {
                bytes: TRIM_EVERY_BYTES
            }),
            vec![Fx::TrimCache]
        );
        engine.step(Ev::MediaFinished {
            ticket: running[1].0,
            current: 0,
        });
        assert_eq!(engine.step(Ev::Published { bytes: 0 }), vec![Fx::TrimCache]);
    }
}
