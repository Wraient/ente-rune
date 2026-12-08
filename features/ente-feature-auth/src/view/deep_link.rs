//! The OS passkey deep-link buffer: held until its `SendPasskeyDeepLink`, a
//! `DropDeepLink`, or a superseding poll exit. Never machine state; the engine
//! re-polls server-side instead of trusting it (`auth_backend.rs:76-83`).

use super::LoginView;

impl LoginView {
    /// Record an OS passkey deep link before dispatching `PasskeyDeepLinkArrived`.
    /// A link arriving during a poll stays buffered until the poll resolves and
    /// the machine consumes it as the follow-up `SendPasskeyDeepLink`.
    pub fn set_deep_link(&mut self, link: String) {
        self.deep_link.set(link);
    }

    /// Move the deep-link payload out for its `AuthCommand`, leaving the buffer empty.
    #[must_use]
    pub fn take_deep_link(&mut self) -> zeroize::Zeroizing<String> {
        self.deep_link.take()
    }

    /// Drop only the deep-link payload (an ignored OS handoff), leaving every
    /// typed credential untouched (`docs/garden/review-checklist.md` #31).
    pub fn clear_deep_link(&mut self) {
        self.deep_link.clear();
    }

    /// Whether a deep-link payload is currently buffered (test/diagnostic shape only).
    #[must_use]
    pub fn has_deep_link(&self) -> bool {
        !self.deep_link.is_empty()
    }
}
