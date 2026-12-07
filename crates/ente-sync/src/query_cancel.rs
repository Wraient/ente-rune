//! Cancellation epoch for query reads. Sign-out and teardown bump the shared epoch; a blocking
//! read stops at its next checkpoint instead of scanning the replica for a dead session.
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone)]
pub(crate) struct QueryCancel {
    epoch: Arc<AtomicU64>,
    expected: u64,
}

impl QueryCancel {
    pub(crate) fn new(epoch: Arc<AtomicU64>) -> Self {
        Self {
            expected: epoch.load(Ordering::Acquire),
            epoch,
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.epoch.load(Ordering::Acquire) != self.expected
    }

    #[cfg(test)]
    pub(crate) fn never() -> Self {
        Self {
            epoch: Arc::new(AtomicU64::new(0)),
            expected: 0,
        }
    }
}
