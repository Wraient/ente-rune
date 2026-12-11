use super::*;
use EngineEffect as Fx;
use EngineEvent as Ev;

fn signed_in() -> Scheduler<&'static str> {
    Scheduler::new(Some("session"))
}

fn req(id: i64, token: u64) -> ThumbRequest {
    ThumbRequest { id, token }
}

fn owner() -> ThumbOwner {
    ThumbOwner::test(1)
}

fn thumbs(reqs: &[(i64, u64)], generation: u64) -> Ev<&'static str> {
    thumbs_for(owner(), reqs, generation)
}

fn thumbs_for(owner: ThumbOwner, reqs: &[(i64, u64)], generation: u64) -> Ev<&'static str> {
    Ev::Thumbnails {
        requests: reqs.iter().map(|&(id, token)| req(id, token)).collect(),
        priority: 1,
        generation,
        owner,
    }
}

fn cancel(reqs: &[(i64, u64)], generation: u64) -> Ev<&'static str> {
    cancel_for(owner(), reqs, generation)
}

fn cancel_for(owner: ThumbOwner, reqs: &[(i64, u64)], generation: u64) -> Ev<&'static str> {
    Ev::CancelThumbnails {
        requests: reqs.iter().map(|&(id, token)| req(id, token)).collect(),
        generation,
        owner,
    }
}

fn started(effects: &[Fx<&'static str>]) -> Vec<(Ticket, i64)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Fx::StartMedia { ticket, job, .. } => Some((*ticket, job.id)),
            _ => None,
        })
        .collect()
}

#[test]
fn signed_out_requests_report_login_required_and_start_nothing() {
    let mut engine = Scheduler::<&str>::new(None);
    assert_eq!(engine.step(Ev::SyncRequested), vec![Fx::LoginRequired(Operation::Sync)]);
    assert_eq!(
        engine.step(thumbs(&[(1, 11)], 0)),
        vec![Fx::LoginRequired(Operation::Thumbnail)]
    );
    assert!(engine.step(Ev::Pump { backlog: 0 }).is_empty());
}

#[test]
fn sync_requested_while_running_queues_one_reconcile_that_starts_on_finish() {
    let mut engine = signed_in();
    assert_eq!(
        engine.step(Ev::SyncRequested),
        vec![Fx::StartSync {
            attempt: 1,
            session: "session"
        }]
    );
    // A request while running queues one reconcile: no reentrancy, no effects yet,
    // and a second queued request changes nothing.
    assert!(engine.step(Ev::SyncRequested).is_empty(), "queued, not reentrant");
    assert!(engine.step(Ev::SyncRequested).is_empty(), "second queued request");
    // A finish answering another attempt is stale: the queue survives it.
    engine.step(Ev::SyncFinished { attempt: 7 });
    assert!(engine.step(Ev::SyncRequested).is_empty());
    // Finishing the running attempt starts the queued reconcile at once.
    assert_eq!(
        engine.step(Ev::SyncFinished { attempt: 1 }),
        vec![Fx::StartSync {
            attempt: 2,
            session: "session"
        }]
    );
    // Nothing else was queued: finishing goes idle, and the next request starts fresh.
    engine.step(Ev::SyncFinished { attempt: 2 });
    assert!(matches!(
        engine.step(Ev::SyncRequested)[..],
        [Fx::StartSync { attempt: 3, .. }]
    ));
}

/// Issue #189: the runner's 5-minute tick is a sync request while signed in,
/// coalesced by `SyncPhase` exactly like a manual one — a flurry of ticks
/// (or ticks racing a running sync) queues at most one reconcile. While
/// signed out the idle tick is silent: no sync and no login-required error.
#[test]
fn sync_timer_elapsed_starts_and_coalesces_like_a_request() {
    let mut engine = signed_in();
    assert_eq!(
        engine.step(Ev::SyncTimerElapsed),
        vec![Fx::StartSync {
            attempt: 1,
            session: "session"
        }]
    );
    assert!(
        engine.step(Ev::SyncTimerElapsed).is_empty(),
        "tick while running queues one reconcile"
    );
    assert!(
        engine.step(Ev::SyncTimerElapsed).is_empty(),
        "a second tick queues nothing more"
    );
    assert_eq!(
        engine.step(Ev::SyncFinished { attempt: 1 }),
        vec![Fx::StartSync {
            attempt: 2,
            session: "session"
        }]
    );
    engine.step(Ev::SyncFinished { attempt: 2 });
    assert!(matches!(
        engine.step(Ev::SyncTimerElapsed)[..],
        [Fx::StartSync { attempt: 3, .. }]
    ));

    let mut signed_out = Scheduler::<&str>::new(None);
    assert!(
        signed_out.step(Ev::SyncTimerElapsed).is_empty(),
        "signed-out tick starts nothing"
    );
    for _ in 0..1_000 {
        assert!(
            signed_out.step(Ev::SyncTimerElapsed).is_empty(),
            "idle ticks stay silent forever"
        );
    }
}

#[test]
fn newer_generation_supersedes_queued_and_aborts_running_thumbnails() {
    let mut engine = signed_in();
    engine.step(thumbs(&[(1, 11), (2, 12)], 1));
    let first = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(first.len(), 2);
    engine.step(thumbs(&[(3, 13)], 1));
    // The UI moved on: generation 2 aborts both running jobs and drops queued id 3.
    let effects = engine.step(thumbs(&[(4, 14)], 2));
    assert_eq!(effects, vec![Fx::Abort(first[0].0), Fx::Abort(first[1].0)]);
    let next = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(next.iter().map(|s| s.1).collect::<Vec<_>>(), vec![4]);
    // The aborted job's answer is never delivered.
    assert!(engine.step(Ev::MediaFinished { ticket: first[0].0 }).is_empty());
    assert_eq!(
        engine.step(Ev::MediaFinished { ticket: next[0].0 }),
        vec![Fx::Deliver(Job {
            id: 4,
            generation: 2,
            token: 14,
            priority: 1,
            owner: owner(),
        })]
    );
}

#[test]
fn cancellation_by_generation_only_honours_the_current_generation() {
    let mut engine = signed_in();
    engine.step(thumbs(&[(1, 11)], 1));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    // A request or cancel naming an old generation changes nothing.
    assert!(engine.step(cancel(&[(1, 11)], 0)).is_empty());
    let stale = Ev::Thumbnails {
        requests: vec![req(9, 99)],
        priority: 1,
        generation: 0,
        owner: owner(),
    };
    assert!(engine.step(stale).is_empty());
    engine.step(thumbs(&[(2, 12)], 1));
    // The UI already bumped to 2 (the atomic moved first): the queued id is dropped too.
    assert_eq!(
        engine.step(cancel(&[(1, 11), (2, 12)], 2)),
        vec![Fx::Abort(running[0].0)]
    );
    assert!(started(&engine.step(Ev::Pump { backlog: 0 })).is_empty());
    // A result finishing after the generation moved is discarded.
    assert!(engine.step(Ev::MediaFinished { ticket: running[0].0 }).is_empty());
}

#[test]
fn cancel_by_ids_aborts_only_dropped_thumbnails_without_a_generation_bump() {
    // Issue #18: a Rest that drops the prefetch ring must not restart visible tiles.
    let mut engine = signed_in();
    // All four start running (4 < MAX_ACTIVE): visible 1, 2 and ring 3, 4.
    engine.step(thumbs(&[(1, 1), (2, 2), (3, 3), (4, 4)], 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), 4.min(MAX_ACTIVE));
    // Drop only ring tiles 3 and 4 at the same generation.
    let effects = engine.step(cancel(&[(3, 3), (4, 4)], 0));
    let aborted: Vec<Ticket> = effects
        .iter()
        .filter_map(|e| match e {
            Fx::Abort(t) => Some(*t),
            _ => None,
        })
        .collect();
    let running_ids: std::collections::HashMap<Ticket, i64> = running.into_iter().collect();
    for t in &aborted {
        assert!(
            matches!(running_ids.get(t), Some(3 | 4)),
            "cancel must abort only dropped ids, got ticket {t:?}"
        );
    }
    assert_eq!(aborted.len(), 2, "both dropped thumbnails must abort: {effects:?}");
    // Visible tiles were not aborted: no further abort, and their answers still deliver.
    assert!(engine.step(cancel(&[], 0)).is_empty());
    for (ticket, id) in &running_ids {
        if *id == 1 || *id == 2 {
            assert_eq!(
                engine.step(Ev::MediaFinished { ticket: *ticket }),
                vec![Fx::Deliver(Job {
                    id: *id,
                    generation: 0,
                    token: *id as u64,
                    priority: 1,
                    owner: owner(),
                })]
            );
        }
    }
    // A late answer for an aborted drop is never delivered.
    for (ticket, id) in &running_ids {
        if *id == 3 || *id == 4 {
            assert!(engine.step(Ev::MediaFinished { ticket: *ticket }).is_empty());
        }
    }
}

#[test]
fn readmit_with_new_token_supersedes_running_old_token_job() {
    // Drop → re-admit while the old fetch is still running: the new admission mints a new
    // token, so the engine aborts the orphan and the orphan's late answer can never be
    // mistaken for the new request's.
    let mut engine = signed_in();
    engine.step(thumbs(&[(1, 11)], 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), 1);
    let effects = engine.step(thumbs(&[(1, 12)], 0));
    assert_eq!(effects, vec![Fx::Abort(running[0].0)]);
    let next = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(next.len(), 1);
    assert!(
        engine.step(Ev::MediaFinished { ticket: running[0].0 }).is_empty(),
        "the orphaned old-token answer must never deliver"
    );
    assert_eq!(
        engine.step(Ev::MediaFinished { ticket: next[0].0 }),
        vec![Fx::Deliver(Job {
            id: 1,
            generation: 0,
            token: 12,
            priority: 1,
            owner: owner(),
        })]
    );
}

#[test]
fn stale_token_cancel_aborts_only_the_matching_attempt() {
    let mut engine = signed_in();
    engine.step(thumbs(&[(1, 11), (2, 22)], 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), 2);
    // A cancel naming a token that is no longer current changes nothing.
    assert!(engine.step(cancel(&[(1, 99)], 0)).is_empty());
    let first = running.iter().find(|(_, id)| *id == 1).expect("tile 1 running").0;
    assert_eq!(engine.step(cancel(&[(1, 11)], 0)), vec![Fx::Abort(first)]);
    assert!(engine.step(Ev::MediaFinished { ticket: first }).is_empty());
    let second = running.iter().find(|(_, id)| *id == 2).expect("tile 2 running").0;
    assert_eq!(
        engine.step(Ev::MediaFinished { ticket: second }),
        vec![Fx::Deliver(Job {
            id: 2,
            generation: 0,
            token: 22,
            priority: 1,
            owner: owner(),
        })]
    );
}

#[test]
fn same_token_rerequest_after_cancel_is_not_deduped_against_the_aborted_ticket() {
    // A re-request naming the same attempt as a just-cancelled job must not dedupe against
    // the winding-down ticket: the aborted completion is dropped without delivering, so
    // deduping would leave the attempt queued nowhere and answered never — stuck until
    // the next window change. Cancelled tickets stay counted toward MAX_ACTIVE, but they
    // no longer claim the attempt's identity.
    let mut engine = signed_in();
    engine.step(thumbs(&[(1, 11)], 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), 1);
    assert_eq!(engine.step(cancel(&[(1, 11)], 0)), vec![Fx::Abort(running[0].0)]);
    // Before the aborted job's completion arrives, the same attempt is requested again.
    // The only effect is the harmless second abort of the already-cancelled ticket; the
    // attempt itself is queued like a fresh request.
    assert_eq!(engine.step(thumbs(&[(1, 11)], 0)), vec![Fx::Abort(running[0].0)]);
    let next = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(next.len(), 1);
    assert!(
        engine.step(Ev::MediaFinished { ticket: running[0].0 }).is_empty(),
        "the aborted orphan's answer must never deliver"
    );
    assert_eq!(
        engine.step(Ev::MediaFinished { ticket: next[0].0 }),
        vec![Fx::Deliver(Job {
            id: 1,
            generation: 0,
            token: 11,
            priority: 1,
            owner: owner(),
        })]
    );
}

#[test]
fn cancelled_tickets_stay_counted_until_their_answer_arrives() {
    // Aborted jobs must not overlap fresh jobs beyond MAX_ACTIVE: cancelled tickets stay
    // counted in `active` until their completion arrives, so Pump holds replacements back.
    let mut engine = signed_in();
    let all: Vec<(i64, u64)> = (0..MAX_ACTIVE as i64).map(|id| (id, id as u64)).collect();
    engine.step(thumbs(&all, 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), MAX_ACTIVE);
    let effects = engine.step(cancel(&all, 0));
    assert_eq!(effects.len(), MAX_ACTIVE);
    engine.step(thumbs(&[(100, 1)], 0));
    assert!(
        started(&engine.step(Ev::Pump { backlog: 0 })).is_empty(),
        "aborted tickets must still count toward MAX_ACTIVE until their answers arrive"
    );
    // Each completion frees exactly one slot and never delivers.
    for (i, (ticket, _)) in running.iter().enumerate() {
        assert!(engine.step(Ev::MediaFinished { ticket: *ticket }).is_empty());
        let fresh = started(&engine.step(Ev::Pump { backlog: 0 }));
        assert_eq!(
            fresh.len(),
            usize::from(i == 0),
            "only the first completion frees a slot for id 100"
        );
    }
    assert!(started(&engine.step(Ev::Pump { backlog: 0 })).is_empty());
}

#[test]
fn same_token_duplicate_request_dedups_without_queuing_twice() {
    let mut engine = signed_in();
    engine.step(thumbs(&[(1, 11)], 0));
    assert!(
        engine.step(thumbs(&[(1, 11)], 0)).is_empty(),
        "an exact duplicate must not queue twice"
    );
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), 1);
    assert!(engine.step(thumbs(&[(1, 11)], 0)).is_empty());
}

#[test]
fn pump_starts_thumbnails_in_queue_order() {
    // The legacy full-file lane is removed: the scheduler owns thumbnails only, so
    // admission is a plain FIFO and no cancel predicate can name viewer work.
    let mut engine = signed_in();
    engine.step(thumbs(&[(1, 11), (2, 12), (3, 13)], 0));
    let first = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(first.len(), 3, "plain FIFO without a serial full-file gate");
    assert_eq!(first.iter().map(|s| s.1).collect::<Vec<_>>(), vec![1, 2, 3]);
    // Cancelling one id aborts only its job; the others keep running.
    let effects = engine.step(cancel(&[(2, 12)], 0));
    assert_eq!(effects, vec![Fx::Abort(first[1].0)]);
    assert!(
        engine.step(Ev::MediaFinished { ticket: first[1].0 }).is_empty(),
        "the aborted job's answer is never delivered"
    );
    assert!(matches!(
        engine.step(Ev::MediaFinished { ticket: first[0].0 })[..],
        [Fx::Deliver(Job { id: 1, .. })]
    ));
}

#[test]
fn concurrency_and_backlog_bound_started_jobs() {
    let mut engine = signed_in();
    let reqs: Vec<(i64, u64)> = (0..20).map(|id| (id, id as u64)).collect();
    engine.step(thumbs(&reqs, 0));
    assert!(started(&engine.step(Ev::Pump { backlog: MAX_BACKLOG })).is_empty());
    assert_eq!(started(&engine.step(Ev::Pump { backlog: 0 })).len(), MAX_ACTIVE);
    assert!(started(&engine.step(Ev::Pump { backlog: 0 })).is_empty());
}

#[test]
fn sign_out_stops_everything_before_cleanup_and_late_answers_change_nothing() {
    let mut engine = signed_in();
    engine.step(Ev::SyncRequested);
    engine.step(thumbs(&[(2, 22)], 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    let effects = engine.step(Ev::SignOut);
    assert_eq!(effects[0], Fx::StopSync);
    assert_eq!(effects[1], Fx::Abort(running[0].0));
    assert_eq!(
        effects[2..],
        [
            Fx::DrainMedia,
            Fx::SignedOut {
                session: Some("session")
            }
        ]
    );
    assert!(engine.session().is_none());
    assert!(engine.step(Ev::MediaFinished { ticket: running[0].0 }).is_empty());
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
    let reqs: Vec<(i64, u64)> = (0..300).map(|id| (id, id as u64)).collect();
    let effects = engine.step(thumbs(&reqs, 1));
    assert_eq!(
        effects,
        vec![Fx::Overloaded {
            generation: 1,
            requests: (256..300).map(|id| req(id, id as u64)).collect(),
            watermark: 299,
            owner: owner(),
        }]
    );
    // Repeats of queued ids are not rejected; the queue is still full for new ones.
    assert_eq!(
        engine.step(thumbs(&[(5, 5), (400, 400)], 1)),
        vec![Fx::Overloaded {
            generation: 1,
            requests: vec![req(400, 400)],
            watermark: 400,
            owner: owner(),
        }]
    );
    let started = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(started.len(), MAX_ACTIVE);
    assert!(
        engine.step(thumbs(&[(400, 400)], 1)).is_empty(),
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
        engine.step(thumbs(&[(1, 11)], 0)),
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
    engine.step(thumbs(&[(1, 1), (2, 2)], 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    engine.step(Ev::MediaFinished { ticket: running[0].0 });
    assert!(engine.step(Ev::Published { bytes: 1 }).is_empty());
    assert_eq!(
        engine.step(Ev::Published {
            bytes: TRIM_EVERY_BYTES
        }),
        vec![Fx::TrimCache]
    );
    engine.step(Ev::MediaFinished { ticket: running[1].0 });
    assert_eq!(engine.step(Ev::Published { bytes: 0 }), vec![Fx::TrimCache]);
}

#[test]
fn empty_cancel_at_a_newer_generation_aborts_stale_orphans() {
    // A dropped same-generation cancel can leave queued/running work the gallery no longer
    // names. The next Clear carries no live entries, so its fence is an empty cancel at the
    // new generation — which must still abort the stale orphans and drop their answers.
    let mut engine = signed_in();
    let reqs: Vec<(i64, u64)> = (0..10).map(|id| (id, id as u64)).collect();
    engine.step(thumbs(&reqs, 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), MAX_ACTIVE, "8 running, 2 queued");
    let effects = engine.step(cancel(&[], 1));
    let mut aborted: Vec<Ticket> = effects
        .iter()
        .filter_map(|e| match e {
            Fx::Abort(t) => Some(*t),
            _ => None,
        })
        .collect();
    aborted.sort_unstable();
    let mut expected: Vec<Ticket> = running.iter().map(|(t, _)| *t).collect();
    expected.sort_unstable();
    assert_eq!(aborted, expected, "every running orphan must abort: {effects:?}");
    // The two queued orphans are dropped too: nothing may start at the new generation.
    assert!(started(&engine.step(Ev::Pump { backlog: 0 })).is_empty());
    for (ticket, _) in &running {
        assert!(
            engine.step(Ev::MediaFinished { ticket: *ticket }).is_empty(),
            "an orphaned answer must never deliver after the fence"
        );
    }
}

#[test]
fn two_owners_sharing_one_file_keep_their_own_jobs_and_answers() {
    // The gallery timeline and the albums overview fetch through one scheduler. When both
    // admit the same file (an album cover that is also a timeline tile) with different
    // attempt tokens, neither supersedes the other: each keeps its job and its answer.
    let albums = ThumbOwner::test(2);
    let mut engine = signed_in();
    engine.step(thumbs(&[(1, 11)], 0));
    engine.step(thumbs_for(albums, &[(1, 22)], 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), 2, "both owners' jobs run: {running:?}");
    let mut delivered: Vec<(i64, u64, ThumbOwner)> = Vec::new();
    for (ticket, _) in &running {
        for effect in engine.step(Ev::MediaFinished { ticket: *ticket }) {
            if let Fx::Deliver(job) = effect {
                delivered.push((job.id, job.token, job.owner));
            }
        }
    }
    delivered.sort_unstable();
    assert_eq!(
        delivered,
        vec![(1, 11, owner()), (1, 22, albums)],
        "each owner gets its own answer for the shared file"
    );
}

#[test]
fn one_owners_fence_leaves_the_other_owners_jobs_alone() {
    // A Clear by one consumer bumps only its own fence: the other consumer's queued and
    // running jobs keep running and still deliver, and its next Pump starts nothing new
    // for the fenced owner only.
    let albums = ThumbOwner::test(2);
    let mut engine = signed_in();
    engine.step(thumbs(&[(1, 11)], 0));
    engine.step(thumbs_for(albums, &[(2, 22)], 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), 2);
    let gallery_ticket = running.iter().find(|(_, id)| *id == 1).expect("gallery running").0;
    let albums_ticket = running.iter().find(|(_, id)| *id == 2).expect("albums running").0;
    // The gallery fences to generation 1 with a fresh batch; its old job aborts.
    let effects = engine.step(thumbs(&[(3, 33)], 1));
    assert_eq!(effects, vec![Fx::Abort(gallery_ticket)]);
    // The albums job is untouched: it still delivers at the old fence.
    assert_eq!(
        engine.step(Ev::MediaFinished { ticket: albums_ticket }),
        vec![Fx::Deliver(Job {
            id: 2,
            generation: 0,
            token: 22,
            priority: 1,
            owner: albums,
        })]
    );
    // The gallery orphan never delivers; the fresh batch starts and delivers.
    assert!(engine.step(Ev::MediaFinished { ticket: gallery_ticket }).is_empty());
    let next = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(next.iter().map(|s| s.1).collect::<Vec<_>>(), vec![3]);
    assert_eq!(
        engine.step(Ev::MediaFinished { ticket: next[0].0 }),
        vec![Fx::Deliver(Job {
            id: 3,
            generation: 1,
            token: 33,
            priority: 1,
            owner: owner(),
        })]
    );
}

#[test]
fn one_owners_cancel_leaves_the_other_owners_jobs_alone() {
    // A scroll-away cancel names one owner's attempt: the other owner's job for a
    // different file keeps running, and even same-file jobs coexist.
    let albums = ThumbOwner::test(2);
    let mut engine = signed_in();
    engine.step(thumbs(&[(1, 11)], 0));
    engine.step(thumbs_for(albums, &[(2, 22)], 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), 2);
    let gallery_ticket = running.iter().find(|(_, id)| *id == 1).expect("gallery running").0;
    assert_eq!(engine.step(cancel(&[(1, 11)], 0)), vec![Fx::Abort(gallery_ticket)]);
    let albums_ticket = running.iter().find(|(_, id)| *id == 2).expect("albums running").0;
    assert_eq!(
        engine.step(Ev::MediaFinished { ticket: albums_ticket }),
        vec![Fx::Deliver(Job {
            id: 2,
            generation: 0,
            token: 22,
            priority: 1,
            owner: albums,
        })]
    );
    assert!(engine.step(Ev::MediaFinished { ticket: gallery_ticket }).is_empty());
}

#[test]
fn same_attempt_across_owners_survives_one_owners_cancel() {
    // Attempt tokens restart per consumer, so both owners can queue the same file with the
    // same token. One owner's scroll-away cancel must drop only its own queued entry: the
    // other owner's identical attempt keeps its job and its answer.
    let albums = ThumbOwner::test(2);
    let mut engine = signed_in();
    let fillers: Vec<(i64, u64)> = (100..100 + MAX_ACTIVE as i64).map(|id| (id, id as u64)).collect();
    engine.step(thumbs(&fillers, 0));
    let running = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(running.len(), MAX_ACTIVE);
    engine.step(thumbs(&[(1, 11)], 0));
    engine.step(thumbs_for(albums, &[(1, 11)], 0));
    assert!(
        engine.step(cancel(&[(1, 11)], 0)).is_empty(),
        "no running job names the cancelled attempt"
    );
    // Free one lane: the albums owner's identical attempt starts and delivers.
    let freed = running[0].0;
    assert_eq!(
        engine.step(Ev::MediaFinished { ticket: freed }),
        vec![Fx::Deliver(Job {
            id: 100,
            generation: 0,
            token: 100,
            priority: 1,
            owner: owner(),
        })]
    );
    let next = started(&engine.step(Ev::Pump { backlog: 0 }));
    assert_eq!(next.iter().map(|s| s.1).collect::<Vec<_>>(), vec![1]);
    assert_eq!(
        engine.step(Ev::MediaFinished { ticket: next[0].0 }),
        vec![Fx::Deliver(Job {
            id: 1,
            generation: 0,
            token: 11,
            priority: 1,
            owner: albums,
        })]
    );
}
