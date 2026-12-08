//! OS passkey deep-link buffer: held until sent/dropped/superseded. Never
//! machine state; the engine re-polls server-side (`auth_backend.rs:76-83`).

use super::LoginView;

impl LoginView {
    /// Record a deep link before dispatching `PasskeyDeepLinkArrived`; during a
    /// poll it stays buffered until the follow-up `SendPasskeyDeepLink`.
    pub fn set_deep_link(&mut self, link: String) {
        self.deep_link.set(link);
    }

    /// Move the deep-link payload out for its `AuthCommand`, leaving the buffer empty.
    #[must_use]
    pub fn take_deep_link(&mut self) -> zeroize::Zeroizing<String> {
        self.deep_link.take()
    }

    /// Drop only the payload (ignored handoff); typed credentials survive (#31).
    pub fn clear_deep_link(&mut self) {
        self.deep_link.clear();
    }

    /// Whether a deep-link payload is currently buffered (test/diagnostic shape only).
    #[must_use]
    pub fn has_deep_link(&self) -> bool {
        !self.deep_link.is_empty()
    }
}
