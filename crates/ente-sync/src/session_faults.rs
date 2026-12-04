//! Test-only, deterministic save-path faults. Permission bits cannot do this on every
//! runner: root and `CAP_DAC_OVERRIDE` bypass them.

/// A save-path failure a test injects deterministically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    /// Fail the next sign-out fence write (before any credential write).
    FenceWrite,
    /// Fail the next commit-point fence removal.
    FenceClear,
    /// Fail the parent-directory sync after the fence unlink succeeded.
    FenceSync,
    /// Fail the final parent-directory sync of a staging sweep.
    SweepSync,
    /// Fail the next removal of the plaintext fallback.
    FallbackRemove,
    /// Fail the next sign-out cleanup as a whole.
    Clear,
}

#[derive(Default)]
pub(crate) struct FaultQueue(std::sync::Mutex<std::collections::VecDeque<Fault>>);

impl FaultQueue {
    pub(crate) fn push(&self, fault: Fault) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(fault);
    }

    /// Consumes one queued fault of this kind, if any.
    pub(crate) fn fail(&self, fault: Fault) -> bool {
        let mut queue = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(index) = queue.iter().position(|f| *f == fault) else {
            return false;
        };
        queue.remove(index);
        true
    }
}
