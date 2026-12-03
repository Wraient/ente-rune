//! S3 login / sign-out UI state machine (`docs/design/auth.md` §3).
//!
//! Shape: one [`AuthState`] enum, one [`AuthEvent`] enum, one [`AuthEffect`] enum, and a
//! pure [`step()`] that returns effects for the app shell to run. `step` never performs I/O,
//! timers, redraws, or focus moves.
//!
//! Secrets never enter these types: passwords, codes, recovery keys, and deep-link
//! payloads live in shell-owned [`Secret`] buffers; submit events carry only shape
//! booleans, and every `Send*` effect that consumes a secret is immediately followed by
//! `ClearSecrets` so the shell feeds the engine `Command` from its buffer and zeroizes it
//! before waiting on the network.

#![forbid(unsafe_code)]

pub mod error;
pub mod machine;
pub mod password;
pub mod password_screen;
pub mod screen;
pub mod secret;
pub mod step;
pub mod view;
mod widgets;

pub use error::{AuthError, AuthErrorKind};
pub use machine::{
    Attempt, AuthEffect, AuthEvent, AuthState, EmailField, EmailValidity, EngineAuthState, Field, FlowPurpose,
    FormSnapshot, IdleResend, PASSKEY_POLL_DEADLINE_SECS, PasskeyIdlePhase, PasskeyPhase, RecoveryKind, RecoveryOrigin,
    ResendPhase, SecondFactorMethods, SecondFactorOptions, SignedInSession, TwoFactorKind, email_validity,
    next_attempt,
};
pub use password::{
    PasswordEntry, PasswordEntryEffect, PasswordEntryEvent, PasswordShown, PasswordShownEffect, PasswordShownEvent,
    PasswordValidity, PasswordValidityEvent, step_entry, step_password_validity, step_shown,
};
pub use secret::Secret;
pub use step::step;
pub use view::{CODE_LEN, CodeValidity, CodeValidityEvent, LoginView, step_validity};

// Keep `docs/design/auth.md` §3.1 in sync with this file: `BootFailed`,
// `AuthEffect::RestartEngine`, and `AuthErrorKind::EngineFatal` are PR-1 additions over the
// merged design, recorded there with their reasons.
