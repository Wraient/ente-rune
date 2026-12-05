//! A fixed set of named decode threads behind a bounded queue, with generation-based
//! cancellation: work queued for an older generation is dropped unstarted, and results for an
//! older generation are never delivered. Within a generation every decode job carries a
//! per-attempt token minted when its tile is (re)admitted, so a drop-while-running cancel can
//! never discard or deliver a newer admission's decode: queued, undelivered and running work
//! is keyed by `(id, generation, token)`.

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
    /// Drops queued jobs and undelivered work for `(id, token)` pairs (tiles that left the
    /// window). Jobs already decoding are discarded at completion, so a late decode can
    /// never paint a re-admitted tile. A newer admission of the same tile mints a new
    /// token, so its decode is never caught by an older admission's cancel.
    fn cancel(&self, targets: &[(i64, u64)]);
    /// Accepts a job for decoding. Admission reserves one terminal-outcome slot, released only
    /// when the consumer takes the job's outcome from [`Self::drain`] or [`Self::take_dropped`]
    /// (or a generation bump supersedes it). Queued, running and undelivered outcomes therefore
    /// share the executor's capacity, so repeated submit/cancel cannot grow undelivered drops
    /// without bound.
    fn submit(&self, job: Job) -> Result<(), SubmitError>;
    /// Returns decoded results only. `drain` is one of two outcome streams: callers must also
    /// call [`Self::take_dropped`], or cancelled/dropped jobs keep their admission slots
    /// reserved and `submit` can eventually return `Full` with no job left to run.
    fn drain(&self) -> Vec<Decoded>;
    fn busy(&self) -> usize;
    /// Every accepted job that ended without a `Decoded` answer, keyed by `(id, generation,
    /// token)`. An executor must report each accepted job the gallery has not itself
    /// cancelled or superseded exactly once here or in `drain`; a silent drop would leave the
    /// tile `Decoding` with its encoded bytes and reservation. There is no default.
    fn take_dropped(&self) -> Vec<Dropped>;
    /// Executes queued decode work synchronously on the caller's thread when backed by a manual
    /// executor; background pools return `0` without blocking.
    fn drive(&self) -> usize {
        0
    }
}

/// Active decoded thumbnail budget shared with the gallery working-set machine (PLAN D6).
pub const ACTIVE_BYTES: usize = 48 * 1024 * 1024;
/// Matches `ente-sync`'s 4 MiB encrypted thumbnail cap so cache hits are bounded too.
pub const MAX_ENCODED_BYTES: usize = 4 * 1024 * 1024;
/// Encoded bytes queued or decoding in the pool. The gallery's retained tile payloads are
/// bounded by the same total (issue #17); the two budgets overlap on shared allocations, so
/// combined encoded memory is at most 64 MiB.
pub const MAX_QUEUED_ENCODED_BYTES: usize = 32 * 1024 * 1024;
/// Undrained decoded result limit: exceeds [`ACTIVE_BYTES`] with headroom so a full active burst
/// plus cancelled in-flight jobs does not trigger `SubmitError::Full`. This bounds in-flight
/// work, not the painted set: a viewport whose visible tiles exceed this total (a very large or
/// high-DPI window, issue #10) stages its remaining decodes through the gallery's `DecodeHeld`
/// retry as results drain, so admission never drops a visible tile.
pub const MAX_RESULT_BYTES: usize = ACTIVE_BYTES + 16 * 1024 * 1024;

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
    /// Encoded JPEG, PNG or WebP bytes (a decrypted Ente thumbnail). Shared with the gallery
    /// tile that fetched it, so a decode rejected with `SubmitError::Full` can be retried
    /// later without another fetch (issue #17).
    Encoded(Arc<Vec<u8>>),
    /// A deterministic synthetic thumbnail (`--fixture` libraries); see [`crate::synthetic`].
    Synthetic { seed: u64 },
}

impl JobSource {
    /// Encoded input bytes, counted against the pool's queue budget.
    pub fn encoded_bytes(&self) -> usize {
        match self {
            JobSource::Encoded(bytes) => bytes.len(),
            JobSource::Synthetic { .. } => 0,
        }
    }
}

impl From<Vec<u8>> for JobSource {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Encoded(Arc::new(bytes))
    }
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
    /// Per-attempt token minted when the tile is (re)admitted; distinguishes two decodes
    /// of the same tile within one generation.
    pub token: u64,
    /// Longest side of the decoded square, in device pixels.
    pub target_px: u32,
    pub source: JobSource,
}

#[derive(Debug)]
pub struct Decoded {
    pub id: i64,
    pub generation: u64,
    pub token: u64,
    pub result: Result<Rgba, DecodeError>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropReason {
    /// The executor could not retain or deliver the decoded result (its own result budget).
    /// The gallery retires the attempt and retries it uncharged.
    Budget,
    /// The gallery cancelled the job before it ran or finished. A live tile should not match
    /// it; the report exists so capacity follows an outcome, never a separate counter.
    Cancelled,
    /// The job's generation was superseded before it finished (a `Clear`).
    Stale,
    /// The pool was shut down before the job finished.
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dropped {
    pub id: i64,
    pub generation: u64,
    pub token: u64,
    pub reason: DropReason,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SubmitError {
    /// The executor already holds `capacity` accepted jobs whose terminal outcomes the
    /// consumer has not taken (queued, running, or undelivered results/drops), or the job hits
    /// a byte budget; the caller may ask again later.
    Full,
    /// The job's generation is older than the pool's; it would be dropped anyway.
    Stale,
    /// The job can never fit this pool: encoded input exceeds the per-thumbnail limit, or the
    /// pool's encoded budget is smaller than this job even when empty. Permanent for the job,
    /// unlike transient `Full`.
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
    /// Jobs currently decoding, by `(id, generation, token)`.
    running_ids: std::collections::HashSet<(i64, u64, u64)>,
    /// Dropped-while-running jobs, by `(id, generation, token)`: their results are discarded
    /// at completion so a late decode can never paint a re-admitted tile (issue #18 review).
    /// A re-admitted tile mints a new token, so its key never matches and its decode always
    /// delivers. Entries are removed when their job finishes; a generation bump clears the rest.
    cancelled: std::collections::HashSet<(i64, u64, u64)>,
    /// Accepted jobs that ended without an answer, keyed by their full identity. The gallery
    /// retires the exact attempt on `Dropped`; a silent drop can no longer strand a tile.
    dropped: Vec<Dropped>,
    /// Accepted jobs whose terminal outcome the consumer has not taken yet: queued, running,
    /// or sitting in `results`/`dropped`. Admission refuses past `capacity`, so terminal
    /// outcomes can never pile up unboundedly; taking one (or a generation superseding it)
    /// releases its slot. Outcomes are never discarded to enforce the bound.
    accepted: usize,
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
                dropped: Vec::new(),
                accepted: 0,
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
        let queued_before = inner.queue.len();
        let results_before = inner.results.len();
        inner.queue.retain(|j| j.generation >= generation);
        inner.queued_bytes = inner.queue.iter().map(|j| j.source.encoded_bytes()).sum();
        inner.queued_result_bytes = inner.queue.iter().map(|j| result_estimate(j.target_px)).sum();
        inner.results.retain(|r| r.generation >= generation);
        inner.result_bytes = inner.results.iter().map(result_bytes).sum();
        // A generation bump supersedes the old work: release the terminal-outcome slots of the
        // abandoned jobs. Nothing is delivered for them, mirroring the pre-existing rule that
        // the gallery itself superseded them; no outcome is discarded just to make room.
        let superseded = (queued_before - inner.queue.len()) + (results_before - inner.results.len());
        debug_assert!(inner.accepted >= superseded, "accepted slot accounting underflow");
        inner.accepted = inner.accepted.saturating_sub(superseded);
        // A bump never resurrects a cancelled attempt: marks for still-running jobs are kept
        // until their completion discards them; dropped queued jobs never run, so their marks
        // go with them and the set stays bounded by in-flight work.
        let running = inner.running_ids.clone();
        inner.cancelled.retain(|key| running.contains(key));
    }

    /// Drops queued jobs and undelivered results for `(id, token)` pairs without touching the
    /// generation: retained tiles' decodes keep running (issue #18). Jobs already
    /// decoding are recorded by their full `(id, generation, token)` key and their results
    /// discarded at completion, so a late decode can never paint a re-admitted tile while a
    /// newer admission's decode (a different token) always delivers.
    pub(super) fn cancel(&self, targets: &[(i64, u64)]) {
        if targets.is_empty() {
            return;
        }
        let mut inner = self.lock();
        let mut dropped = Vec::new();
        inner.queue.retain(|j| {
            if targets.contains(&(j.id, j.token)) {
                dropped.push(Dropped {
                    id: j.id,
                    generation: j.generation,
                    token: j.token,
                    reason: DropReason::Cancelled,
                });
                false
            } else {
                true
            }
        });
        inner.queued_bytes = inner.queue.iter().map(|j| j.source.encoded_bytes()).sum();
        inner.queued_result_bytes = inner.queue.iter().map(|j| result_estimate(j.target_px)).sum();
        inner.results.retain(|r| {
            if targets.contains(&(r.id, r.token)) {
                dropped.push(Dropped {
                    id: r.id,
                    generation: r.generation,
                    token: r.token,
                    reason: DropReason::Cancelled,
                });
                false
            } else {
                true
            }
        });
        inner.result_bytes = inner.results.iter().map(result_bytes).sum();
        for key in inner
            .running_ids
            .iter()
            .filter(|(id, _, token)| targets.contains(&(*id, *token)))
            .copied()
            .collect::<Vec<_>>()
        {
            inner.cancelled.insert(key);
        }
        inner.dropped.extend(dropped);
    }

    pub(super) fn submit(&self, job: Job) -> Result<(), SubmitError> {
        let mut inner = self.lock();
        if job.generation < inner.generation {
            return Err(SubmitError::Stale);
        }
        let job_bytes = job.source.encoded_bytes();
        let est_result = result_estimate(job.target_px);
        if job_bytes > MAX_ENCODED_BYTES || est_result > self.max_result_bytes || job_bytes > self.max_queued_bytes {
            // The last clause is a permanent per-job misfit: no amount of draining can make
            // this job fit. Returning `Full` would strand a caller that holds the payload.
            return Err(SubmitError::TooLarge);
        }
        if inner.accepted >= self.capacity
            || inner.queued_bytes + inner.running_bytes + job_bytes > self.max_queued_bytes
            || inner.queued_result_bytes + inner.running_result_bytes + inner.result_bytes + est_result
                > self.max_result_bytes
        {
            return Err(SubmitError::Full);
        }
        inner.accepted += 1;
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
        let taken = inner.results.len();
        inner.result_bytes = 0;
        let mut out = std::mem::take(&mut inner.results);
        out.retain(|r| r.generation >= generation);
        debug_assert!(inner.accepted >= taken, "accepted slot accounting underflow");
        inner.accepted = inner.accepted.saturating_sub(taken);
        out
    }

    pub(super) fn busy(&self) -> usize {
        let inner = self.lock();
        inner.queue.len() + inner.running
    }

    /// Takes the accepted jobs that ended without a `Decoded` answer.
    pub(super) fn take_dropped(&self) -> Vec<Dropped> {
        let mut inner = self.lock();
        let taken = inner.dropped.len();
        debug_assert!(inner.accepted >= taken, "accepted slot accounting underflow");
        inner.accepted = inner.accepted.saturating_sub(taken);
        std::mem::take(&mut inner.dropped)
    }

    pub(super) fn take_next_job(inner: &mut Inner) -> Option<(Job, usize, usize)> {
        while let Some(job) = inner.queue.pop_front() {
            let bytes = job.source.encoded_bytes();
            let est = result_estimate(job.target_px);
            inner.queued_bytes -= bytes;
            inner.queued_result_bytes -= est;
            if job.generation >= inner.generation {
                inner.running += 1;
                inner.running_bytes += bytes;
                inner.running_result_bytes += est;
                inner.running_ids.insert((job.id, job.generation, job.token));
                return Some((job, bytes, est));
            }
            // A stale queue entry was superseded before it ran; release its outcome slot.
            inner.accepted = inner.accepted.saturating_sub(1);
        }
        None
    }

    pub(super) fn execute(&self, job: &Job, job_bytes: usize, est_result: usize) {
        let result = catch_unwind(AssertUnwindSafe(|| run(job)))
            .unwrap_or_else(|_| Err(DecodeError::Malformed("decoder panicked".into())));
        {
            let mut inner = self.lock();
            inner.running -= 1;
            inner.running_bytes -= job_bytes;
            inner.running_result_bytes -= est_result;
            let key = (job.id, job.generation, job.token);
            inner.running_ids.remove(&key);
            // A drop-while-running cancel discards the result even when the tile was
            // re-admitted under the same generation meanwhile: the re-admission minted a
            // new token, so only the cancelled key matches here.
            let was_cancelled = inner.cancelled.remove(&key);
            let current = !was_cancelled && job.generation >= inner.generation && !inner.closed;
            if current {
                let decoded = Decoded {
                    id: job.id,
                    generation: job.generation,
                    token: job.token,
                    result,
                };
                let bytes = result_bytes(&decoded);
                if inner.result_bytes + bytes <= self.max_result_bytes {
                    inner.result_bytes += bytes;
                    inner.results.push(decoded);
                } else {
                    inner.dropped.push(Dropped {
                        id: job.id,
                        generation: job.generation,
                        token: job.token,
                        reason: DropReason::Budget,
                    });
                }
            } else {
                let reason = if was_cancelled {
                    DropReason::Cancelled
                } else if inner.closed {
                    DropReason::Closed
                } else {
                    DropReason::Stale
                };
                inner.dropped.push(Dropped {
                    id: job.id,
                    generation: job.generation,
                    token: job.token,
                    reason,
                });
            }
        }
        // Every completion frees a slot and yields either a result or a dropped outcome.
        self.wake();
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

    /// Drops queued jobs and undelivered results for `(id, token)` pairs (tiles that left
    /// the window) without touching the generation, so retained tiles' decodes keep running.
    /// Jobs already decoding are discarded at completion, so a late decode can
    /// never paint a re-admitted tile.
    ///
    /// Cancelled work becomes token-scoped [`Dropped`] outcomes. A direct caller must also
    /// call [`Self::take_dropped`] after `cancel`/`drain`; otherwise those outcomes keep their
    /// admission slots reserved and `submit` can return `Full` with no live job.
    pub fn cancel(&self, targets: &[(i64, u64)]) {
        self.shared.cancel(targets);
    }

    pub fn submit(&self, job: Job) -> Result<(), SubmitError> {
        self.shared.submit(job)
    }

    /// Results for the current generation, in completion order.
    ///
    /// This is one of two outcome streams. Direct callers must also call
    /// [`Self::take_dropped`] after every `drain`/`cancel`; dropping after a cancel or a
    /// result-budget drop would otherwise strand an admission slot. The gallery's `Services`
    /// is the only in-tree caller and collects both streams together.
    pub fn drain(&self) -> Vec<Decoded> {
        self.shared.drain()
    }

    /// Jobs queued or decoding, for tools that wait until thumbnails settle.
    pub fn busy(&self) -> usize {
        self.shared.busy()
    }

    /// Accepted jobs that ended without a `Decoded` answer since the last call.
    pub fn take_dropped(&self) -> Vec<Dropped> {
        self.shared.take_dropped()
    }
}

impl DecodeExecutor for DecodePool {
    fn set_wake(&self, wake: Wake) {
        self.set_wake(wake);
    }

    fn set_generation(&self, generation: u64) {
        self.set_generation(generation);
    }

    fn cancel(&self, targets: &[(i64, u64)]) {
        self.cancel(targets);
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

    fn take_dropped(&self) -> Vec<Dropped> {
        self.take_dropped()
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
        JobSource::Encoded(bytes) => decode_cover(bytes.as_slice(), job.target_px),
        JobSource::Synthetic { seed } => decode_cover(&crate::synthetic::jpeg(*seed), job.target_px),
    }
}

#[cfg(test)]
#[path = "pool_tests.rs"]
mod tests;
