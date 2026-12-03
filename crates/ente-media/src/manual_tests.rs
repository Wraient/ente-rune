use super::*;
use crate::pool::{DecodePool, JobSource};
use std::sync::atomic::{AtomicUsize, Ordering};

fn job(id: i64, generation: u64) -> Job {
    Job {
        id,
        generation,
        token: 0,
        target_px: 32,
        source: JobSource::Synthetic { seed: id as u64 },
    }
}

#[test]
fn manual_executor_queues_until_step_and_drive_drain_in_order() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let pool = ManualDecodePool::new(
        8,
        Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }),
    );

    for id in 0..3 {
        pool.submit(job(id, 0)).unwrap();
    }
    assert_eq!(pool.busy(), 3);
    assert!(
        pool.drain().is_empty(),
        "submitted jobs wait for explicit step_one/drive"
    );
    assert_eq!(wakes.load(Ordering::Relaxed), 0);

    assert!(pool.step_one());
    assert_eq!(pool.busy(), 2);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    let first = pool.drain();
    assert_eq!(first.iter().map(|d| d.id).collect::<Vec<_>>(), vec![0]);

    assert_eq!(pool.drive(), 2);
    assert!(!pool.step_one());
    assert_eq!(pool.busy(), 0);
    assert_eq!(wakes.load(Ordering::Relaxed), 3);
    let rest = pool.drain();
    assert_eq!(rest.iter().map(|d| d.id).collect::<Vec<_>>(), vec![1, 2]);
    assert!(rest.iter().all(|d| d.result.is_ok()));
}

#[test]
fn manual_executor_enforces_generation_cancellation_and_result_budget() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let pool = ManualDecodePool::with_limits(
        16,
        MAX_QUEUED_ENCODED_BYTES,
        8192,
        Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }),
    );

    pool.submit(job(1, 1)).unwrap();
    pool.submit(job(2, 1)).unwrap();
    pool.set_generation(2);
    assert_eq!(pool.busy(), 0);
    assert_eq!(pool.drive(), 0);
    assert_eq!(wakes.load(Ordering::Relaxed), 0);
    assert_eq!(pool.submit(job(3, 1)), Err(SubmitError::Stale));

    // Two 32x32 decodes fit in 8192 bytes; a third exceeds the undrained result budget until drained.
    pool.submit(job(10, 2)).unwrap();
    pool.submit(job(11, 2)).unwrap();
    assert_eq!(pool.submit(job(12, 2)), Err(SubmitError::Full));
    assert_eq!(pool.drive(), 2);
    assert_eq!(pool.submit(job(12, 2)), Err(SubmitError::Full));
    assert_eq!(pool.drain().len(), 2);
    assert_eq!(pool.submit(job(12, 2)), Ok(()));
    assert_eq!(pool.drive(), 1);
    assert_eq!(pool.drain().len(), 1);
}

#[test]
fn manual_executor_reports_malformed_input_without_stopping_queue() {
    let pool = ManualDecodePool::new(4, Arc::new(|| {}));
    pool.submit(Job {
        id: 1,
        generation: 0,
        token: 0,
        target_px: 16,
        source: JobSource::Encoded(b"not-an-image".to_vec()),
    })
    .unwrap();
    pool.submit(job(2, 0)).unwrap();
    assert_eq!(pool.drive(), 2);
    let done = pool.drain();
    assert_eq!(done.len(), 2);
    assert!(done[0].result.is_err());
    assert!(done[1].result.is_ok());
}

#[test]
fn background_pool_drive_is_a_nonblocking_noop() {
    let pool = DecodePool::new(1, 4, Arc::new(|| {})).unwrap();
    let exec: &dyn DecodeExecutor = &pool;
    assert_eq!(exec.drive(), 0);
    exec.submit(job(1, 0)).unwrap();
    assert_eq!(exec.drive(), 0);
}
