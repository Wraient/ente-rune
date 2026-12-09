//! `AuthError`: fixed display copy plus retryability (`docs/design/auth.md` §3.4).
//!
//! The copy strings below are the exact S3 strings from §3.4; they never echo user input,
//! secrets, or engine internals. Only the kind crosses into the machine; the shell maps
//! engine failures onto [`AuthErrorKind`] once the engine passes a typed auth failure
//! code (wiring PR, `docs/design/auth.md` §3.4) — until then tests supply kinds directly.

/// Exhaustive over `vendor/ente/accounts/src/error.rs` plus save/boot failures. Variants
/// cite the vendored source they classify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthErrorKind {
    /// `IncorrectPassword` (`error.rs:24`).
    IncorrectPassword,
    /// `IncorrectEmailVerificationCode` (`error.rs:69`).
    IncorrectEmailCode,
    /// `EmailVerificationCodeExpired` (`error.rs:72`).
    EmailCodeExpired,
    /// `EmailVerificationRateLimited` (`error.rs:75`).
    EmailRateLimited,
    /// `IncorrectTotp` (`error.rs:78`).
    IncorrectTotp,
    /// `TotpRateLimited` (`error.rs:81`): the attempt is rate-limited but the 2FA session
    /// survives (`LoginFlow::submit_code` keeps `State::SecondFactor`); Electron shows
    /// `generic_error` and leaves the form submittable (`TwoFactorForm.tsx:37-45`,
    /// `verify.tsx:55-61`).
    TotpRateLimited,
    /// `SrpSessionExpired` (`:27`), `SecondFactorSessionExpired` (`:84`),
    /// `SessionInvalid` (`:90`): the flow ended server-side, restart-only.
    SessionExpired,
    /// `TwoFactorRecoveryNotConfigured` (`error.rs:87`).
    TwoFactorRecoveryNotConfigured,
    /// `IncorrectRecoveryKey` (`:30`) / `MalformedRecoveryKey` (`:33`).
    IncorrectRecoveryKey,
    /// `NotRegistered` (`error.rs:54`).
    NotRegistered,
    /// `SignupIncomplete` (`error.rs:60`).
    SignupIncomplete,
    /// `InsufficientMemory` (`error.rs:39`): Argon2 KEK derivation ran out of memory.
    KeyDerivationFailed,
    /// A post-recovery reset could not generate the new key: the official
    /// `password_generation_failed` copy on the reset form
    /// (`web/packages/accounts/pages/change-password.tsx:52-59`).
    PasswordGenerationFailed,
    /// Any other post-recovery reset failure: the official `generic_error` copy over the
    /// same form (`change-password.tsx:52-59`).
    PasswordChangeFailed,
    /// `Http` transport (`error.rs:9`).
    NetworkUnavailable,
    /// Everything else retryable (`MissingKeyAttributes`, `InvalidKeyAttributes`,
    /// `Protocol`, `Decode`, `Serialization`, `Crypto`, `Srp`, `MissingField`,
    /// `InvalidInput`, `SessionIdsUnsupported`, unexpected API status).
    Transient,
    /// The engine refused this auth request as not implemented in the current slice
    /// (2FA recovery, `AuthOutcome::Unsupported`), or a second-factor challenge
    /// carried no usable factor. Terminal for the attempt: the machine leaves
    /// `Busy`/resend `Sending` visibly.
    Unsupported,
    /// Another engine owns this profile (`ente_sync::AlreadyRunning`). Main showed
    /// "another Ente Photos instance is already running"; the official desktop focuses the
    /// first instance (`desktop/src/main.ts:42-46,62-66` @82415edd).
    AlreadyRunning,
    /// Saving the signed-in session failed (`runner.rs:341-344`): nothing was resumed,
    /// restart-only.
    SaveFailed,
    /// The engine worker exited — vault/replica open at boot, or any later
    /// `runner.command(command).await?` (`crates/ente-sync/src/runner.rs:124`):
    /// the `?` propagates out of `run`, and `crates/ente-sync/src/lib.rs:337-356`
    /// reports it as `Event::Error { operation: Engine }` and ends the thread. No
    /// engine command can run afterwards, so the UI goes terminal from any state
    /// and only restarts. PR-1 addition over the merged design, see
    /// `docs/design/auth.md` §3.
    EngineFatal,
}

impl AuthErrorKind {
    /// Fixed S3 display copy (`docs/design/auth.md` §3.4). Never contains user input.
    #[must_use]
    pub const fn copy(self) -> &'static str {
        match self {
            Self::IncorrectPassword => "Incorrect password or email not registered",
            Self::IncorrectEmailCode => "Invalid verification code",
            Self::EmailCodeExpired => "Your verification code has expired",
            Self::EmailRateLimited => {
                "Too many incorrect email verification attempts. Please wait and request a new code."
            }
            Self::IncorrectTotp => "Incorrect code",
            Self::TotpRateLimited => "Something went wrong",
            Self::SessionExpired => "Your session has expired, please login again to continue",
            Self::TwoFactorRecoveryNotConfigured => {
                "No recovery key is set for this factor. Drop an email to support@ente.com from your registered address."
            }
            Self::IncorrectRecoveryKey => "Incorrect recovery key",
            Self::NotRegistered => "Email not registered",
            Self::SignupIncomplete => "Account setup incomplete. Create account to finish setup.",
            Self::KeyDerivationFailed => "Failed to derive key (insufficient memory)",
            Self::PasswordGenerationFailed => {
                "Your browser was unable to generate a strong key that meets Ente's encryption standards, please try using the mobile app or another browser"
            }
            Self::PasswordChangeFailed => "Something went wrong",
            Self::NetworkUnavailable => "Couldn't connect. Check your connection and try again.",
            // Official web/packages/base/locales/en-US/translation.json:33 (generic_error_retry).
            Self::Transient => "Something went wrong, please try again",
            Self::Unsupported => "This sign-in option isn't available yet. Try signing in another way.",
            Self::AlreadyRunning => "Another Ente Photos instance is already running.",
            Self::SaveFailed => "Could not save the session. Nothing was kept; please try again.",
            Self::EngineFatal => "The background engine isn't running. Try again to restart it.",
        }
    }

    /// Whether this failure is terminal at boot: no in-flow action can recover, so the
    /// machine moves to `BootFailed` from any state. `AlreadyRunning` means another
    /// instance owns the profile; the official desktop focuses that first instance
    /// (`desktop/src/main.ts:42-46,62-66` @82415edd).
    #[must_use]
    pub const fn is_boot_fatal(self) -> bool {
        matches!(self, Self::EngineFatal | Self::AlreadyRunning)
    }

    /// Whether a failure returns to the form it came from: no server retry is owed, but the
    /// local form (email/password/code progress) is still usable.
    #[must_use]
    pub const fn restores_form(self) -> bool {
        self.is_retryable() || matches!(self, Self::Unsupported)
    }

    /// Session/save/boot failures end the flow server-side (or engine-side), so the UI
    /// shows `Start over` (`Restart`) only; everything else offers `Retry`.
    #[must_use]
    pub const fn is_retryable(self) -> bool {
        !matches!(
            self,
            Self::SessionExpired | Self::Unsupported | Self::AlreadyRunning | Self::SaveFailed | Self::EngineFatal
        )
    }
}

/// A classified, display-safe failure. The display text is derived from [`AuthErrorKind`]
/// alone — fixed strings only, never user input, secrets, or engine internals — and the
/// field is private so no caller can smuggle other text in beside the kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthError {
    kind: AuthErrorKind,
    message: String,
}

impl AuthError {
    #[must_use]
    pub fn new(kind: AuthErrorKind) -> Self {
        Self {
            kind,
            message: kind.copy().into(),
        }
    }

    /// The classification; display text and retry policy always derive from it, so a
    /// kind can never disagree with its copy.
    #[must_use]
    pub fn kind(&self) -> AuthErrorKind {
        self.kind
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    #[must_use]
    pub fn retryable(&self) -> bool {
        self.kind.is_retryable()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_is_fixed_and_retryability_matches_spec() {
        for kind in [
            AuthErrorKind::IncorrectPassword,
            AuthErrorKind::IncorrectEmailCode,
            AuthErrorKind::EmailCodeExpired,
            AuthErrorKind::EmailRateLimited,
            AuthErrorKind::IncorrectTotp,
            AuthErrorKind::TotpRateLimited,
            AuthErrorKind::TwoFactorRecoveryNotConfigured,
            AuthErrorKind::IncorrectRecoveryKey,
            AuthErrorKind::NotRegistered,
            AuthErrorKind::SignupIncomplete,
            AuthErrorKind::KeyDerivationFailed,
            AuthErrorKind::PasswordGenerationFailed,
            AuthErrorKind::PasswordChangeFailed,
            AuthErrorKind::NetworkUnavailable,
            AuthErrorKind::Transient,
        ] {
            assert!(kind.is_retryable(), "{kind:?} must offer Retry");
        }
        for kind in [
            AuthErrorKind::SessionExpired,
            AuthErrorKind::Unsupported,
            AuthErrorKind::AlreadyRunning,
            AuthErrorKind::SaveFailed,
            AuthErrorKind::EngineFatal,
        ] {
            assert!(!kind.is_retryable(), "{kind:?} must be restart-only");
        }
        assert!(AuthErrorKind::EngineFatal.is_boot_fatal());
        assert!(AuthErrorKind::AlreadyRunning.is_boot_fatal());
        assert!(!AuthErrorKind::Transient.is_boot_fatal());
        let error = AuthError::new(AuthErrorKind::IncorrectTotp);
        assert_eq!(error.message(), "Incorrect code");
        // reason: the fatal copy must read correctly whether the worker died at boot
        // or mid-session.
        let fatal = AuthError::new(AuthErrorKind::EngineFatal);
        assert_eq!(
            fatal.message(),
            "The background engine isn't running. Try again to restart it."
        );
    }
}
