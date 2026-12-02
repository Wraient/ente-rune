//! A fixed set of named decode threads behind a bounded queue, with generation-based
//! cancellation: work queued for an older generation is dropped unstarted, and results for an
//! older generation are never delivered.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use crate::decode::{DecodeError, Rgba, decode_cover};

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Decode execution seam: production uses [`DecodePool`] (bounded background worker threads);
/// tests can inject [`crate::ManualDecodePool`] (or another executor) to drive decode completion
/// deterministically without OS thread scheduling.
pub trait DecodeExecutor: Send + Sync {
    fn set_wake(&self, wake: Wake);
    fn set_generation(&self, generation: u64);
    fn submit(&self, job: Job) -> Result<(), SubmitError>;
    fn drain(&self) -> Vec<Decoded>;
    fn busy(&self) -> usize;
    /// Executes queued decode work synchronously on the caller's thread when backed by a manual
    /// executor; background pools return `0` without blocking.
    fn drive(&self) -> usize {
        0
    }
}

/// Active decoded thumbnail budget shared with the gallery working-set machine (PLAN D6).
pub const ACTIVE_BYTES: usize = 48 * 1024 * 1024;
/// Matches `ente-sync`'s 4 MiB encrypted thumbnail cap so cache hits are bounded too.
const MAX_ENCODED_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_QUEUED_ENCODED_BYTES: usize = 32 * 1024 * 1024;
/// Undrained decoded result limit: exceeds [`ACTIVE_BYTES`] with headroom so a full active burst
/// plus cancelled in-flight jobs does not trigger `SubmitError::Full`.
pub const MAX_RESULT_BYTES: usize = ACTIVE_BYTES + 16 * 1024 * 1024;

fn encoded_bytes(source: &JobSource) -> usize {
    match source {
        JobSource::Encoded(bytes) => bytes.len(),
        JobSource::Synthetic { .. } => 0,
    }
}

fn result_bytes(decoded: &Decoded) -> usize {
    decoded.result.as_ref().map_or(0, Rgba::bytes)
}

fn result_estimate(target_px: u32) -> usize {
    let side = (target_px.max(1) as usize).min(crate::decode::MAX_SIDE as usize);
    side.saturating_mul(side).saturating_mul(4)
}

/// What to decode.
#[derive(Clone, PartialEq, Eq)]
pub enum JobSource {
    /// Encoded JPEG, PNG or WebP bytes (a decrypted Ente thumbnail).
    Encoded(Vec<u8>),
    /// A deterministic synthetic thumbnail (`--fixture` libraries); see [`crate::synthetic`].
    Synthetic { seed: u64 },
}

impl std::fmt::Debug for JobSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JobSource::Encoded(bytes) => write!(f, "Encoded({} bytes)", bytes.len()),
            JobSource::Synthetic { seed } => write!(f, "Synthetic({seed})"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub id: i64,
    pub generation: u64,
    /// Longest side of the decoded square, in device pixels.
    pub target_px: u32,
    pub source: JobSource,
}

#[derive(Debug)]
pub struct Decoded {
    pub id: i64,
    pub generation: u64,
    pub result: Result<Rgba, DecodeError>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SubmitError {
    /// The queue holds `capacity` jobs or hits its byte budget; the caller may ask again later.
    Full,
    /// The job's generation is older than the pool's; it would be dropped anyway.
    Stale,
    /// Encoded input exceeds the per-thumbnail limit.
    TooLarge,
}

pub(super) struct Inner {
    queue: VecDeque<Job>,
    queued_bytes: usize,
    queued_result_bytes: usize,
    results: Vec<Decoded>,
    result_bytes: usize,
    generation: u64,
    running: usize,
    running_bytes: usize,
    running_result_bytes: usize,
    pub(super) closed: bool,
}

pub(super) struct Shared {
    inner: Mutex<Inner>,
    work: Condvar,
    wake: Mutex<Wake>,
    capacity: usize,
    max_queued_bytes: usize,
    max_result_bytes: usize,
}

impl Shared {
    pub(super) fn new(capacity: usize, max_queued_bytes: usize, max_result_bytes: usize, wake: Wake) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                queue: VecDeque::new(),
                queued_bytes: 0,
                queued_result_bytes: 0,
                results: Vec::new(),
                result_bytes: 0,
                generation: 0,
                running: 0,
                running_bytes: 0,
                running_result_bytes: 0,
                closed: false,
            }),
            work: Condvar::new(),
            wake: Mutex::new(wake),
            capacity: capacity.max(1),
            max_queued_bytes,
            max_result_bytes,
        })
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Inner> {
        // Every critical section is a few field edits; a panicked holder leaves them consistent.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        let wake = self.wake.lock().unwrap_or_else(PoisonError::into_inner).clone();
        wake();
    }

    pub(super) fn set_wake(&self, wake: Wake) {
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = wake;
    }

    pub(super) fn set_generation(&self, generation: u64) {
        let mut inner = self.lock();
        if generation <= inner.generation {
            return;
        }
        inner.generation = generation;
        inner.queue.retain(|j| j.generation >= generation);
        inner.queued_bytes = inner.queue.iter().map(|j| encoded_bytes(&j.source)).sum();
        inner.queued_result_bytes = inner.queue.iter().map(|j| result_estimate(j.target_px)).sum();
        inner.results.retain(|r| r.generation >= generation);
        inner.result_bytes = inner.results.iter().map(result_bytes).sum();
    }

    pub(super) fn submit(&self, job: Job) -> Result<(), SubmitError> {
        let mut inner = self.lock();
        if job.generation < inner.generation {
            return Err(SubmitError::Stale);
        }
        let job_bytes = encoded_bytes(&job.source);
        let est_result = result_estimate(job.target_px);
        if job_bytes > MAX_ENCODED_BYTES || est_result > self.max_result_bytes {
            return Err(SubmitError::TooLarge);
        }
        if inner.queue.len() >= self.capacity
            || inner.queued_bytes + inner.running_bytes + job_bytes > self.max_queued_bytes
            || inner.queued_result_bytes + inner.running_result_bytes + inner.result_bytes + est_result
                > self.max_result_bytes
        {
            return Err(SubmitError::Full);
        }
        inner.queued_bytes += job_bytes;
        inner.queued_result_bytes += est_result;
        inner.queue.push_back(job);
        drop(inner);
        self.work.notify_one();
        Ok(())
    }

    pub(super) fn drain(&self) -> Vec<Decoded> {
        let mut inner = self.lock();
        let generation = inner.generation;
        inner.result_bytes = 0;
        let mut out = std::mem::take(&mut inner.results);
        out.retain(|r| r.generation >= generation);
        out
    }

    pub(super) fn busy(&self) -> usize {
        let inner = self.lock();
        inner.queue.len() + inner.running
    }

    pub(super) fn take_next_job(inner: &mut Inner) -> Option<(Job, usize, usize)> {
        while let Some(job) = inner.queue.pop_front() {
            let bytes = encoded_bytes(&job.source);
            let est = result_estimate(job.target_px);
            inner.queued_bytes -= bytes;
            inner.queued_result_bytes -= est;
            if job.generation >= inner.generation {
                inner.running += 1;
                inner.running_bytes += bytes;
                inner.running_result_bytes += est;
                return Some((job, bytes, est));
            }
        }
        None
    }

    pub(super) fn execute(&self, job: &Job, job_bytes: usize, est_result: usize) {
        let result = catch_unwind(AssertUnwindSafe(|| run(job)))
            .unwrap_or_else(|_| Err(DecodeError::Malformed("decoder panicked".into())));
        let delivered = {
            let mut inner = self.lock();
            inner.running -= 1;
            inner.running_bytes -= job_bytes;
            inner.running_result_bytes -= est_result;
            let current = job.generation >= inner.generation && !inner.closed;
            if current {
                let decoded = Decoded {
                    id: job.id,
                    generation: job.generation,
                    result,
                };
                let bytes = result_bytes(&decoded);
                if inner.result_bytes + bytes <= self.max_result_bytes {
                    inner.result_bytes += bytes;
                    inner.results.push(decoded);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if delivered {
            self.wake();
        }
    }
}

pub struct DecodePool {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

impl DecodePool {
    /// Starts `workers` decode threads (at least one) for a queue of at most `capacity` jobs.
    /// `wake` runs on a worker thread after each delivered result; it must not block.
    pub fn new(workers: usize, capacity: usize, wake: Wake) -> std::io::Result<Self> {
        Self::new_with(
            workers,
            capacity,
            MAX_QUEUED_ENCODED_BYTES,
            MAX_RESULT_BYTES,
            wake,
            |i, task| std::thread::Builder::new().name(format!("ente-decode-{i}")).spawn(task),
        )
    }

    fn new_with<S>(
        workers: usize,
        capacity: usize,
        max_queued_bytes: usize,
        max_result_bytes: usize,
        wake: Wake,
        mut spawn: S,
    ) -> std::io::Result<Self>
    where
        S: FnMut(usize, Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>>,
    {
        let count = workers.max(1);
        let shared = Shared::new(capacity, max_queued_bytes, max_result_bytes, wake);
        // Build `DecodePool` incrementally so a partial spawn failure triggers `Drop`, which
        // closes the channel, wakes started workers and joins them before returning `Err`.
        let mut pool = Self {
            shared,
            workers: Vec::with_capacity(count),
        };
        for i in 0..count {
            let shared = pool.shared.clone();
            let handle = spawn(i, Box::new(move || worker(&shared)))?;
            pool.workers.push(handle);
        }
        Ok(pool)
    }

    /// Replaces the wake callback (a UI hands over its waker once its window exists).
    pub fn set_wake(&self, wake: Wake) {
        self.shared.set_wake(wake);
    }

    /// Makes `generation` current: queued jobs and undelivered results from older generations
    /// are dropped, and a job already decoding for one is discarded when it finishes.
    /// Generations only move forward; an older value is ignored.
    pub fn set_generation(&self, generation: u64) {
        self.shared.set_generation(generation);
    }

    pub fn submit(&self, job: Job) -> Result<(), SubmitError> {
        self.shared.submit(job)
    }

    /// Results for the current generation, in completion order.
    pub fn drain(&self) -> Vec<Decoded> {
        self.shared.drain()
    }

    /// Jobs queued or decoding, for tools that wait until thumbnails settle.
    pub fn busy(&self) -> usize {
        self.shared.busy()
    }
}

impl DecodeExecutor for DecodePool {
    fn set_wake(&self, wake: Wake) {
        self.set_wake(wake);
    }

    fn set_generation(&self, generation: u64) {
        self.set_generation(generation);
    }

    fn submit(&self, job: Job) -> Result<(), SubmitError> {
        self.submit(job)
    }

    fn drain(&self) -> Vec<Decoded> {
        self.drain()
    }

    fn busy(&self) -> usize {
        self.busy()
    }
}

impl Drop for DecodePool {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.work.notify_all();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn worker(shared: &Shared) {
    loop {
        let (job, job_bytes, est_result) = {
            let mut inner = shared.lock();
            loop {
                if inner.closed {
                    return;
                }
                if let Some(item) = Shared::take_next_job(&mut inner) {
                    break item;
                }
                inner = shared.work.wait(inner).unwrap_or_else(PoisonError::into_inner);
            }
        };
        shared.execute(&job, job_bytes, est_result);
    }
}

fn run(job: &Job) -> Result<Rgba, DecodeError> {
    match &job.source {
        JobSource::Encoded(bytes) => decode_cover(bytes, job.target_px),
        JobSource::Synthetic { seed } => decode_cover(&crate::synthetic::jpeg(*seed), job.target_px),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    fn job(id: i64, generation: u64) -> Job {
        Job {
            id,
            generation,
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
    fn corrupt_input_is_an_error_result_not_a_dead_worker() {
        let (pool, wakes) = pool(1, 4);
        pool.submit(Job {
            id: 1,
            generation: 0,
            target_px: 16,
            source: JobSource::Encoded(b"garbage".to_vec()),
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
            target_px: 32,
            source: JobSource::Encoded(vec![0; MAX_ENCODED_BYTES + 1]),
        });
        let r_first = pool.submit(Job {
            id: 2,
            generation: 0,
            target_px: 1,
            source: JobSource::Encoded(vec![0; 60]),
        });
        let r_second = pool.submit(Job {
            id: 3,
            generation: 0,
            target_px: 1,
            source: JobSource::Encoded(vec![0; 60]),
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
}
