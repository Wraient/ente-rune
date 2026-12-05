//! Zero-thread manual decode executor for deterministic tests.

use std::sync::Arc;

use crate::pool::{
    DecodeExecutor, Decoded, Job, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, Shared, SubmitError, Wake,
};

/// Deterministic, zero-thread decode executor for tests: `submit` enforces the same queue and byte
/// bounds as [`crate::DecodePool`], and callers drive completion explicitly on their own thread via
/// [`Self::step_one`] or [`Self::drive`].
pub struct ManualDecodePool {
    shared: Arc<Shared>,
}

impl ManualDecodePool {
    pub fn new(capacity: usize, wake: Wake) -> Self {
        Self::with_limits(capacity, MAX_QUEUED_ENCODED_BYTES, MAX_RESULT_BYTES, wake)
    }

    pub fn with_limits(capacity: usize, max_queued_bytes: usize, max_result_bytes: usize, wake: Wake) -> Self {
        Self {
            shared: Shared::new(capacity, max_queued_bytes, max_result_bytes, wake),
        }
    }

    pub fn set_wake(&self, wake: Wake) {
        self.shared.set_wake(wake);
    }

    pub fn set_generation(&self, generation: u64) {
        self.shared.set_generation(generation);
    }

    /// Cancelled work becomes token-scoped [`crate::pool::Dropped`] outcomes. Direct callers
    /// must also call [`Self::take_dropped`] after `cancel`/`drain`, or those outcomes keep
    /// their admission slots reserved and `submit` can return `Full` with no live job.
    pub fn cancel(&self, targets: &[(i64, u64)]) {
        self.shared.cancel(targets);
    }

    pub fn submit(&self, job: Job) -> Result<(), SubmitError> {
        self.shared.submit(job)
    }

    /// Results for the current generation. Direct callers must also call
    /// [`Self::take_dropped`] after every `drain`/`cancel`; the gallery's `Services` is the
    /// only in-tree caller and collects both streams together.
    pub fn drain(&self) -> Vec<Decoded> {
        self.shared.drain()
    }

    pub fn busy(&self) -> usize {
        self.shared.busy()
    }

    pub fn take_dropped(&self) -> Vec<crate::pool::Dropped> {
        self.shared.take_dropped()
    }

    /// Pops and decodes at most one current-generation job synchronously.
    pub fn step_one(&self) -> bool {
        let next = {
            let mut inner = self.shared.lock();
            if inner.closed {
                None
            } else {
                Shared::take_next_job(&mut inner)
            }
        };
        let Some((job, job_bytes, est_result)) = next else {
            return false;
        };
        self.shared.execute(&job, job_bytes, est_result);
        true
    }

    /// Decodes every currently queued current-generation job synchronously and returns the count.
    pub fn drive(&self) -> usize {
        let mut ran = 0;
        while self.step_one() {
            ran += 1;
        }
        ran
    }
}

impl DecodeExecutor for ManualDecodePool {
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

    fn take_dropped(&self) -> Vec<crate::pool::Dropped> {
        self.take_dropped()
    }

    fn drive(&self) -> usize {
        self.drive()
    }
}

#[cfg(test)]
#[path = "manual_tests.rs"]
mod tests;
