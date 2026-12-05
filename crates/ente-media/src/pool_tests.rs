use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

fn job(id: i64, generation: u64) -> Job {
    job_tokened(id, generation, 0)
}

fn job_tokened(id: i64, generation: u64, token: u64) -> Job {
    Job {
        id,
        generation,
        token,
        target_px: 32,
        source: JobSource::Synthetic { seed: id as u64 },
    }
}

/// Waits for `n` wakes, then drains.
fn collect(pool: &DecodePool, wakes: &mpsc::Receiver<()>, n: usize) -> Vec<Decoded> {
    for _ in 0..n {
        wakes.recv_timeout(Duration::from_secs(20)).expect("decode finished");
    }
    pool.drain()
}

fn pool(workers: usize, capacity: usize) -> (DecodePool, mpsc::Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move || {
        let _ = tx.lock().unwrap().send(());
    });
    (DecodePool::new(workers, capacity, wake).unwrap(), rx)
}

#[test]
fn decodes_submitted_jobs_and_wakes_once_per_result() {
    let (pool, wakes) = pool(2, 16);
    for id in 0..4 {
        pool.submit(job(id, 0)).unwrap();
    }
    let mut done = collect(&pool, &wakes, 4);
    done.sort_by_key(|d| d.id);
    assert_eq!(done.iter().map(|d| d.id).collect::<Vec<_>>(), vec![0, 1, 2, 3]);
    for d in &done {
        let rgba = d.result.as_ref().unwrap();
        assert_eq!((rgba.width, rgba.height), (32, 32));
    }
    assert_eq!(pool.busy(), 0);
}

#[test]
fn a_newer_generation_drops_queued_and_undelivered_work() {
    // One worker blocked behind a gate would need test hooks; instead fill the queue faster
    // than one worker drains it and check nothing stale is delivered after the switch.
    let (pool, wakes) = pool(1, 512);
    for id in 0..200 {
        pool.submit(job(id, 1)).unwrap();
    }
    pool.set_generation(2);
    pool.submit(job(1000, 2)).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut seen = Vec::new();
    while !seen.iter().any(|d: &Decoded| d.id == 1000) {
        assert!(std::time::Instant::now() < deadline, "current job never delivered");
        let _ = wakes.recv_timeout(Duration::from_millis(200));
        seen.extend(pool.drain());
    }
    assert!(seen.iter().all(|d| d.generation == 2), "stale results leaked: {seen:?}");
    // At most the one job that was mid-decode at the switch ran for generation 1, and its
    // result was discarded: far fewer than 200 decodes happened.
    assert_eq!(pool.busy(), 0);
}

#[test]
fn stale_submissions_are_refused_and_generations_never_go_back() {
    let (pool, _wakes) = pool(1, 4);
    pool.set_generation(5);
    pool.set_generation(3);
    assert_eq!(pool.submit(job(1, 4)), Err(SubmitError::Stale));
    assert_eq!(pool.submit(job(1, 5)), Ok(()));
}

#[test]
fn the_queue_is_bounded() {
    let (tx, wakes) = mpsc::channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move || {
        let _ = tx.lock().unwrap().send(());
    });
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_gate = gate.clone();
    let pool = DecodePool::new_with(
        1,
        3,
        MAX_QUEUED_ENCODED_BYTES,
        MAX_RESULT_BYTES,
        wake,
        move |i, task| {
            let gate = worker_gate.clone();
            std::thread::Builder::new()
                .name(format!("test-queue-cap-{i}"))
                .spawn(move || {
                    let (lock, cv) = &*gate;
                    let mut open = lock.lock().unwrap();
                    while !*open {
                        open = cv.wait(open).unwrap();
                    }
                    drop(open);
                    task();
                })
        },
    )
    .unwrap();
    let _open = OpenOnDrop(&gate);

    let accepted = (0..10).filter(|&id| pool.submit(job(id, 0)).is_ok()).count();
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    assert_eq!(accepted, 3, "accepted {accepted}");
    let _ = collect(&pool, &wakes, 3);
}

#[test]
fn running_reservations_count_toward_the_result_budget() {
    // A job taken into running keeps its result reservation: a third submit while one
    // runs and one queues must be Full. If taking a job dropped its reservation, the
    // third submit would fit and silently overshoot the budget on completion.
    let shared = Shared::new(32, MAX_QUEUED_ENCODED_BYTES, 8192, Arc::new(|| {}));
    shared.submit(job(1, 0)).unwrap();
    shared.submit(job(2, 0)).unwrap();
    {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("job 1 taken into running");
    }
    assert_eq!(
        shared.submit(job(3, 0)),
        Err(SubmitError::Full),
        "the running job's reservation still fills the result budget"
    );
}

#[test]
fn undelivered_dropped_outcomes_hold_admission_capacity_until_taken() {
    // A submit that is immediately cancelled keeps its terminal-outcome slot until the
    // consumer takes the `Dropped`; otherwise capacity-1 submit/cancel cycles could grow
    // `dropped` without bound.
    let shared = Shared::new(2, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, Arc::new(|| {}));
    let mut accepted = 0;
    for id in 0..64i64 {
        let token = id as u64;
        if shared.submit(job_tokened(id, 0, token)).is_ok() {
            accepted += 1;
            shared.cancel(&[(id, token)]);
        }
    }
    assert_eq!(
        accepted, 2,
        "only `capacity` terminal outcomes may be pending; the rest must be refused"
    );
    let dropped = shared.take_dropped();
    assert_eq!(
        dropped.len(),
        2,
        "the pending outcomes are never discarded: {dropped:?}"
    );
    assert_eq!(
        shared.submit(job_tokened(100, 0, 100)),
        Ok(()),
        "taking the outcomes releases their admission slots"
    );
}

#[test]
fn undrained_results_hold_admission_capacity_until_drained() {
    let shared = Shared::new(1, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, Arc::new(|| {}));
    shared.submit(job(1, 0)).unwrap();
    let (running, bytes, est) = {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("job taken into running")
    };
    shared.execute(&running, bytes, est);
    assert_eq!(
        shared.submit(job(2, 0)),
        Err(SubmitError::Full),
        "an undrained result still occupies the only terminal-outcome slot"
    );
    assert_eq!(shared.drain().len(), 1);
    assert_eq!(
        shared.submit(job(2, 0)),
        Ok(()),
        "draining the result releases its admission slot"
    );
}

#[test]
fn a_generation_bump_releases_the_slots_of_superseded_jobs() {
    let shared = Shared::new(1, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, Arc::new(|| {}));
    shared.submit(job(1, 0)).unwrap();
    assert_eq!(
        shared.submit(job(2, 0)),
        Err(SubmitError::Full),
        "the first job fills the only admission slot"
    );
    shared.set_generation(1);
    assert_eq!(
        shared.submit(job(3, 1)),
        Ok(()),
        "a generation bump releases the superseded job's slot without an outcome"
    );
}

#[test]
fn cancel_by_ids_drops_only_listed_queued_work_without_a_generation_bump() {
    // One worker behind a gate so queued jobs stay queued while we cancel.
    let (tx, wakes) = mpsc::channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move || {
        let _ = tx.lock().unwrap().send(());
    });
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_gate = gate.clone();
    let pool = DecodePool::new_with(1, 16, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, wake, {
        move |i, task| {
            let gate = worker_gate.clone();
            std::thread::Builder::new()
                .name(format!("test-cancel-{i}"))
                .spawn(move || {
                    let (lock, cv) = &*gate;
                    let mut open = lock.lock().unwrap();
                    while !*open {
                        open = cv.wait(open).unwrap();
                    }
                    drop(open);
                    task();
                })
        }
    })
    .unwrap();
    let _open = OpenOnDrop(&gate);
    // Tile 1 is queued twice with two attempt tokens: cancelling one must keep the other.
    for id in 0..4 {
        pool.submit(job(id, 0)).unwrap();
    }
    pool.submit(job_tokened(1, 0, 1)).unwrap();
    pool.cancel(&[(1, 0), (3, 0)]);
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    let mut done = collect(&pool, &wakes, 3);
    done.sort_by_key(|d| (d.id, d.token));
    assert_eq!(
        done.iter().map(|d| (d.id, d.token)).collect::<Vec<_>>(),
        vec![(0, 0), (1, 1), (2, 0)],
        "cancel must drop only the listed (id, token) pair"
    );
    assert_eq!(pool.busy(), 0);
}

#[test]
fn cancel_by_ids_discards_a_running_decode_and_never_leaks_the_entry() {
    // Deterministic interleaving through `Shared` (the same calls `worker` makes):
    // take job 0 as running, cancel it mid-decode, then complete it. Its result
    // must be discarded even though a re-admitted tile would share its
    // (id, generation); job 1 delivers, and resubmitting job 0 afterwards works,
    // proving the cancelled entry was consumed, not left lingering.
    let shared = Shared::new(16, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, Arc::new(|| {}));
    shared.submit(job(0, 0)).unwrap();
    shared.submit(job(1, 0)).unwrap();
    let (running, running_bytes, running_est) = {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("job 0 taken as running")
    };
    assert_eq!((running.id, running.generation, running.token), (0, 0, 0));
    shared.cancel(&[(0, 0)]);
    // Complete the cancelled job: discarded, no wake, no result.
    shared.execute(&running, running_bytes, running_est);
    assert!(shared.drain().is_empty());
    assert_eq!(shared.lock().cancelled.len(), 0);
    // The retained job is untouched.
    let (next, next_bytes, next_est) = {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("job 1 still queued")
    };
    shared.execute(&next, next_bytes, next_est);
    let done = shared.drain();
    assert_eq!(done.iter().map(|d| d.id).collect::<Vec<_>>(), vec![1]);
    // Re-admitting tile 0 under the same generation decodes normally.
    shared.submit(job(0, 0)).unwrap();
    let (again, again_bytes, again_est) = {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("job 0 resubmitted")
    };
    shared.execute(&again, again_bytes, again_est);
    let done = shared.drain();
    assert_eq!(done.iter().map(|d| d.id).collect::<Vec<_>>(), vec![0]);
}

#[test]
fn generation_bump_keeps_cancellation_marks_for_running_jobs() {
    // A future-generation job accepted before the bump, cancelled while running, must still
    // be discarded after the bump: the bump only clears marks for jobs that can no longer
    // run (dropped queued work), never for still-running ones.
    let shared = Shared::new(16, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, Arc::new(|| {}));
    shared.submit(job_tokened(0, 1, 7)).unwrap();
    let (running, running_bytes, running_est) = {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("future-generation job taken as running")
    };
    shared.cancel(&[(0, 7)]);
    shared.set_generation(1);
    shared.execute(&running, running_bytes, running_est);
    assert!(
        shared.drain().is_empty(),
        "a cancelled job must not deliver even when a generation bump intervenes"
    );
    assert_eq!(shared.lock().cancelled.len(), 0);
}

#[test]
fn overlapping_same_key_decodes_never_swap_or_lose_results() {
    // A tile dropped mid-decode and re-admitted under the same generation decodes twice
    // concurrently with distinct tokens. Whichever finishes first, the cancelled old
    // attempt is discarded and the newer attempt delivers: neither consumes the other's
    // cancellation, and neither is lost.
    let shared = Shared::new(16, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, Arc::new(|| {}));
    shared.submit(job_tokened(0, 0, 7)).unwrap();
    let (old, old_bytes, old_est) = {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("old attempt taken as running")
    };
    // Drop while running: records (0, 0, 7) as cancelled.
    shared.cancel(&[(0, 7)]);
    // Re-admission mints a new token and decodes alongside the old attempt.
    shared.submit(job_tokened(0, 0, 8)).unwrap();
    let (new, new_bytes, new_est) = {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("new attempt taken as running")
    };
    // Newer attempt finishes first: delivers even though the older cancel is pending.
    shared.execute(&new, new_bytes, new_est);
    let done = shared.drain();
    assert_eq!(
        done.iter().map(|d| (d.id, d.token)).collect::<Vec<_>>(),
        vec![(0, 8)],
        "the newer decode must not be discarded by the older cancel"
    );
    // Older attempt finishes last: discarded, never delivered.
    shared.execute(&old, old_bytes, old_est);
    assert!(shared.drain().is_empty(), "the cancelled decode must never deliver");
    assert_eq!(shared.lock().cancelled.len(), 0);
}

#[test]
fn corrupt_input_is_an_error_result_not_a_dead_worker() {
    let (pool, wakes) = pool(1, 4);
    pool.submit(Job {
        id: 1,
        generation: 0,
        token: 0,
        target_px: 16,
        source: JobSource::from(b"garbage".to_vec()),
    })
    .unwrap();
    pool.submit(job(2, 0)).unwrap();
    let mut done = collect(&pool, &wakes, 2);
    done.sort_by_key(|d| d.id);
    assert!(done[0].result.is_err());
    assert!(done[1].result.is_ok(), "the worker survived the bad job");
}

#[test]
fn dropping_the_pool_joins_its_workers() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let pool = DecodePool::new(
        3,
        8,
        Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }),
    )
    .unwrap();
    pool.submit(job(1, 0)).unwrap();
    drop(pool); // must return, not hang
}

#[test]
fn partial_spawn_failure_closes_and_joins_started_workers() {
    use std::sync::atomic::AtomicBool;
    let exited = Arc::new(AtomicBool::new(false));
    let exited_worker = exited.clone();
    let res = DecodePool::new_with(
        2,
        8,
        MAX_QUEUED_ENCODED_BYTES,
        MAX_RESULT_BYTES,
        Arc::new(|| {}),
        move |i, task| {
            if i == 1 {
                return Err(std::io::Error::other("injected spawn failure"));
            }
            let exited_worker = exited_worker.clone();
            std::thread::Builder::new()
                .name(format!("test-decode-{i}"))
                .spawn(move || {
                    task();
                    exited_worker.store(true, Ordering::Release);
                })
        },
    );
    assert!(res.is_err());
    assert!(
        exited.load(Ordering::Acquire),
        "already-spawned worker must be closed and joined before returning Err"
    );
}

struct OpenOnDrop<'a>(&'a (Mutex<bool>, Condvar));
impl Drop for OpenOnDrop<'_> {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.0.1.notify_all();
    }
}

#[test]
fn enforces_per_job_queued_and_undrained_result_byte_budgets() {
    let (tx, wakes) = mpsc::channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move || {
        let _ = tx.lock().unwrap().send(());
    });
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_gate = gate.clone();
    let pool = DecodePool::new_with(1, 32, 100, 4096, wake, move |i, task| {
        let gate = worker_gate.clone();
        std::thread::Builder::new()
            .name(format!("test-budget-{i}"))
            .spawn(move || {
                let (lock, cv) = &*gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
                drop(open);
                task();
            })
    })
    .unwrap();
    let _open = OpenOnDrop(&gate);

    let r_too_large = pool.submit(Job {
        id: 1,
        generation: 0,
        token: 0,
        target_px: 32,
        source: JobSource::from(vec![0; MAX_ENCODED_BYTES + 1]),
    });
    let r_first = pool.submit(Job {
        id: 2,
        generation: 0,
        token: 0,
        target_px: 1,
        source: JobSource::from(vec![0; 60]),
    });
    let r_second = pool.submit(Job {
        id: 3,
        generation: 0,
        token: 0,
        target_px: 1,
        source: JobSource::from(vec![0; 60]),
    });

    // Open gate before asserting so a failing assertion never hangs worker join on drop.
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    assert_eq!(r_too_large, Err(SubmitError::TooLarge));
    assert_eq!(r_first, Ok(()));
    assert_eq!(r_second, Err(SubmitError::Full), "queued encoded bytes exceed cap");

    assert_eq!(collect(&pool, &wakes, 1).len(), 1);
    assert_eq!(pool.submit(job(4, 0)), Ok(()));
    wakes.recv_timeout(Duration::from_secs(20)).unwrap();
    assert_eq!(
        pool.submit(job(5, 0)),
        Err(SubmitError::Full),
        "undrained decoded pixel bytes block further submission until drained"
    );
    assert_eq!(pool.drain().len(), 1);
    assert_eq!(pool.submit(job(5, 0)), Ok(()));
}

#[test]
fn in_flight_jobs_cannot_overshoot_undrained_result_budget() {
    let (tx, wakes) = mpsc::channel();
    let tx = Mutex::new(tx);
    let wake: Wake = Arc::new(move || {
        let _ = tx.lock().unwrap().send(());
    });
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_gate = gate.clone();
    // Two 32x32 decodes fit in 8192 bytes; submitting a third while those two are still
    // queued/running must be rejected so workers cannot finish >8192 bytes without draining.
    let pool = DecodePool::new_with(1, 32, MAX_QUEUED_ENCODED_BYTES, 8192, wake, move |i, task| {
        let gate = worker_gate.clone();
        std::thread::Builder::new()
            .name(format!("test-result-cap-{i}"))
            .spawn(move || {
                let (lock, cv) = &*gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
                drop(open);
                task();
            })
    })
    .unwrap();
    let _open = OpenOnDrop(&gate);

    let r1 = pool.submit(job(1, 0));
    let r2 = pool.submit(job(2, 0));
    let r3 = pool.submit(job(3, 0));
    let r4 = pool.submit(Job {
        id: 4,
        generation: 0,
        token: 0,
        target_px: 64,
        source: JobSource::Synthetic { seed: 4 },
    });

    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    assert_eq!(r1, Ok(()));
    assert_eq!(r2, Ok(()));
    assert_eq!(
        r3,
        Err(SubmitError::Full),
        "reserved decoded output of in-flight jobs fills result budget"
    );
    assert_eq!(
        r4,
        Err(SubmitError::TooLarge),
        "single job whose target_px exceeds max_result_bytes returns TooLarge"
    );

    let done = collect(&pool, &wakes, 2);
    let total: usize = done
        .iter()
        .filter_map(|d| d.result.as_ref().ok())
        .map(Rgba::bytes)
        .sum();
    assert!(total <= 8192, "completed results totaled {total} bytes > 8192");
}

#[test]
fn result_budget_covers_active_bytes_with_headroom() {
    const { assert!(MAX_RESULT_BYTES > ACTIVE_BYTES) };
    let (pool, wakes) = pool(2, 512);
    // 300 x 192px RGBA = ~42.2 MiB: exceeds the old 24 MiB pool limit, fits under ACTIVE_BYTES + headroom.
    for id in 0..300 {
        pool.submit(Job {
            id,
            generation: 0,
            token: 0,
            target_px: 192,
            source: JobSource::Synthetic { seed: id as u64 },
        })
        .expect("300 x 192px burst should fit without Full backpressure");
    }
    let mut received = 0;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while received < 300 {
        assert!(std::time::Instant::now() < deadline, "timed out after {received}/300");
        let _ = wakes.recv_timeout(Duration::from_millis(200));
        received += pool.drain().len();
    }
}

#[test]
fn a_silent_completion_reports_one_dropped_token_and_never_a_result() {
    let shared = Shared::new(16, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, Arc::new(|| {}));
    shared.submit(job_tokened(0, 0, 7)).unwrap();
    let (running, bytes, est) = {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("job taken as running")
    };
    shared.cancel(&[(0, 7)]);
    assert!(
        shared.take_dropped().is_empty(),
        "a cancelled running job still holds its slot until it finishes"
    );
    shared.execute(&running, bytes, est);
    assert!(shared.drain().is_empty(), "the cancelled decode must not deliver");
    assert_eq!(
        shared.take_dropped(),
        vec![Dropped {
            id: 0,
            generation: 0,
            token: 7,
            reason: DropReason::Cancelled,
        }],
        "the silent completion reports its exact token"
    );
    assert!(shared.take_dropped().is_empty(), "the outcome is taken once");
}

#[test]
fn cancelling_queued_work_reports_each_dropped_token_without_a_completion() {
    let shared = Shared::new(16, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, Arc::new(|| {}));
    for id in 1..=3 {
        shared.submit(job_tokened(id, 0, 0)).unwrap();
    }
    shared.cancel(&[(1, 0), (3, 0)]);
    let mut dropped = shared.take_dropped();
    dropped.sort_by_key(|d| d.id);
    assert_eq!(
        dropped,
        vec![
            Dropped {
                id: 1,
                generation: 0,
                token: 0,
                reason: DropReason::Cancelled,
            },
            Dropped {
                id: 3,
                generation: 0,
                token: 0,
                reason: DropReason::Cancelled,
            },
        ],
        "each dropped queued job reports its exact token"
    );
    // The retained job delivers a result; that is its one outcome, never a dropped token.
    let (next, next_bytes, next_est) = {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("job 2 still queued")
    };
    shared.execute(&next, next_bytes, next_est);
    assert_eq!(shared.drain().len(), 1);
    assert!(shared.take_dropped().is_empty());
}

#[test]
fn a_silent_completion_wakes_the_ui_for_a_held_retry() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&wakes);
    let shared = Shared::new(
        16,
        MAX_QUEUED_ENCODED_BYTES,
        MAX_RESULT_BYTES,
        Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }),
    );
    shared.submit(job_tokened(0, 0, 9)).unwrap();
    let (running, bytes, est) = {
        let mut inner = shared.lock();
        Shared::take_next_job(&mut inner).expect("job taken as running")
    };
    shared.cancel(&[(0, 9)]);
    shared.execute(&running, bytes, est);
    assert!(shared.drain().is_empty());
    assert_eq!(wakes.load(Ordering::SeqCst), 1, "a silent completion must wake the UI");
    assert_eq!(
        shared.take_dropped(),
        vec![Dropped {
            id: 0,
            generation: 0,
            token: 9,
            reason: DropReason::Cancelled,
        }]
    );
}

#[test]
fn a_job_larger_than_the_empty_pool_budget_is_permanently_unfit() {
    let shared = Shared::new(4, 64, MAX_RESULT_BYTES, Arc::new(|| {}));
    let big = Job {
        id: 1,
        generation: 0,
        token: 0,
        target_px: 1,
        source: JobSource::from(vec![0; 65]),
    };
    assert_eq!(
        shared.submit(big),
        Err(SubmitError::TooLarge),
        "an empty pool whose budget is below the job size can never take it"
    );
    let fits = Job {
        id: 2,
        generation: 0,
        token: 0,
        target_px: 1,
        source: JobSource::from(vec![0; 64]),
    };
    assert_eq!(shared.submit(fits), Ok(()), "a job exactly at the budget fits");
}
