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
    /// (or drop) the buffer immediately after; `step` emits `ClearSecrets` on every `Send*`
    /// so the shell never has to remember.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Zeroize and empty the buffer. Dropping does the same.
    pub fn clear(&mut self) {
        *self = Self::new(String::new());
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Clone for Secret {
    fn clone(&self) -> Self {
        // reason: shell buffers are occasionally moved across redraws; the duplicate is
        // still zeroized on drop, and `Debug` never prints either copy.
        Self::new(self.expose().into())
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
