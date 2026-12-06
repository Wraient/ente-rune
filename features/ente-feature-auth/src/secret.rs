//! `Secret`: redacting, zeroizing buffer for one credential.
//!
//! Passwords, codes, recovery keys, and deep-link payloads live in shell-owned `Secret`
//! buffers and never enter [`AuthState`](crate::AuthState), [`AuthEvent`](crate::AuthEvent),
//! or [`AuthEffect`](crate::AuthEffect). `Debug` prints `[REDACTED]`; the bytes are
//! zeroized when the buffer is cleared or dropped.

use std::fmt;

use zeroize::Zeroizing;

pub struct Secret(Zeroizing<String>);

impl Secret {
    #[must_use]
    pub fn new(secret: String) -> Self {
        Self(Zeroizing::new(secret))
    }

    /// Borrow the plaintext to feed one engine `Command`. The caller must [`clear`](Self::clear)
    /// (or drop) the buffer immediately after. Secret-consuming `SendPassword`,
    /// `SendCode`, `SendRecovery` and `SendPasskeyDeepLink` precede `ClearSecrets`:
    /// the shell must read the buffer while executing the send, before clearing it.
    /// A handoff queued during a poll remains buffered until that poll resolves.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Replace the contents; the previous allocation is zeroized when dropped.
    /// Callers build the replacement with exact capacity so no reallocation leaves a
    /// copy of the secret behind.
    pub fn set(&mut self, secret: String) {
        *self = Self::new(secret);
    }

    /// Move the buffer into an engine command, leaving it empty. The old allocation keeps
    /// zeroizing on drop with its new owner, so no copy stays behind in the view.
    #[must_use]
    pub fn take(&mut self) -> Zeroizing<String> {
        std::mem::replace(&mut self.0, Zeroizing::new(String::new()))
    }

    /// A zeroizing copy for a command whose screen keeps the buffer for correction (the
    /// TOTP screen, #65). The view's buffer stays; both allocations zeroize.
    #[must_use]
    pub fn copy(&self) -> Zeroizing<String> {
        Zeroizing::new(self.0.to_string())
    }

    /// Zeroize and empty the buffer. Dropping does the same.
    pub fn clear(&mut self) {
        self.set(String::new());
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_prints_the_plaintext() {
        let secret = Secret::new("s3cr3t-sentinel-hunter2".into());
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
        assert!(!format!("{secret:?}").contains("s3cr3t-sentinel"));
    }

    #[test]
    fn clear_empties_without_leaking_through_debug() {
        let mut secret = Secret::new("s3cr3t-sentinel".into());
        assert_eq!(secret.expose(), "s3cr3t-sentinel");
        secret.clear();
        assert!(secret.is_empty());
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
    }
}
