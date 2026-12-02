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
    /// Drops queued and undelivered work for `ids` (tiles that left the window).
    /// Jobs already decoding are discarded at completion, so a late decode can
    /// never paint a re-admitted tile.
    fn cancel(&self, ids: &[i64]);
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
    /// Jobs currently decoding, by `(id, generation)`.
    running_ids: std::collections::HashSet<(i64, u64)>,
    /// Dropped-while-running jobs: their results are discarded at completion so a late
    /// decode can never paint a re-admitted tile (issue #18 review). Entries are removed
    /// when their job finishes; a generation bump clears the rest.
    cancelled: std::collections::HashSet<(i64, u64)>,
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
                running_ids: std::collections::HashSet::new(),
                cancelled: std::collections::HashSet::new(),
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
        inner.cancelled.clear();
    }

    /// Drops queued jobs and undelivered results for `ids` without touching the
    /// generation: retained tiles' decodes keep running (issue #18). Jobs already
    /// decoding are recorded and their results discarded at completion, so a late
    /// decode can never paint a re-admitted tile.
    pub(super) fn cancel(&self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        let mut inner = self.lock();
        inner.queue.retain(|j| !ids.contains(&j.id));
        inner.queued_bytes = inner.queue.iter().map(|j| encoded_bytes(&j.source)).sum();
        inner.queued_result_bytes = inner.queue.iter().map(|j| result_estimate(j.target_px)).sum();
        inner.results.retain(|r| !ids.contains(&r.id));
        inner.result_bytes = inner.results.iter().map(result_bytes).sum();
        for key in inner
            .running_ids
            .iter()
            .filter(|(id, _)| ids.contains(id))
            .copied()
            .collect::<Vec<_>>()
        {
            inner.cancelled.insert(key);
        }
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
                inner.running_ids.insert((job.id, job.generation));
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
            let key = (job.id, job.generation);
            inner.running_ids.remove(&key);
            // A drop-while-running cancel discards the result even when the tile was
            // re-admitted under the same generation meanwhile.
            let dropped = inner.cancelled.remove(&key);
            let current = !dropped && job.generation >= inner.generation && !inner.closed;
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

    /// Drops queued jobs and undelivered results for `ids` (tiles that left the window)
    /// without touching the generation, so retained tiles' decodes keep running.
    /// Jobs already decoding are discarded at completion, so a late decode can
    /// never paint a re-admitted tile.
    pub fn cancel(&self, ids: &[i64]) {
        self.shared.cancel(ids);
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

    fn cancel(&self, ids: &[i64]) {
        self.cancel(ids);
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
#[path = "pool_tests.rs"]
mod tests;
