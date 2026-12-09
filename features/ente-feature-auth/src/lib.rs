//! S3 login / sign-out UI state machine (`docs/design/auth.md` §3).
//!
//! Shape: one [`AuthState`] enum, one [`AuthEvent`] enum, one [`AuthEffect`] enum, and a
//! pure [`step()`] that returns effects for the app shell to run. `step` never performs I/O,
//! timers, redraws, or focus moves.
//!
//! Secrets never enter these types: OTP codes and recovery keys live in
//! shell-owned [`Secret`] buffers and the password lives in a secure Rune
//! [`TextEdit`](rune::TextEdit); submit events carry only shape booleans, and
//! every `Send*` effect that consumes a secret is immediately followed by
//! `ClearSecrets` so the shell feeds the engine `Command` from its buffer and
//! wipes it before waiting on the network.

#![forbid(unsafe_code)]

pub mod effects;
pub mod error;
pub mod link;
pub mod machine;
pub mod password;
pub mod password_screen;
pub mod request;
pub mod screen;
pub mod secret;
mod sign_out_screen;
pub mod step;
pub mod view;
mod widgets;

pub use error::{AuthError, AuthErrorKind};
pub use machine::{
    Attempt, AuthEffect, AuthEvent, AuthState, EmailField, EmailValidity, EngineAuthState, Field, FlowPurpose,
    FormSnapshot, IdleResend, PASSKEY_POLL_DEADLINE_SECS, PasskeyIdlePhase, PasskeyPhase, RecoveryKind, RecoveryOrigin,
    ResendPhase, SecondFactorMethods, SecondFactorOptions, SignOutStart, SignedInSession, TwoFactorKind,
    email_validity, next_attempt,
};
pub use password::{
    NewPasswordValidity, NewPasswordValidityEvent, PasswordShown, PasswordShownEffect, PasswordShownEvent,
    PasswordSlot, PasswordStrength, PasswordValidity, PasswordValidityEvent, step_new_password_validity,
    step_password_validity, step_shown,
};
pub use request::{AUTH_REQUEST_DEADLINE_SECS, AuthRequest};
pub use secret::Secret;
pub use step::step;
pub use view::{
    CODE_LEN, CodeValidity, CodeValidityEvent, LoginView, RecoveryValidity, RecoveryValidityEvent, ServerError,
    ServerErrorEvent, step_recovery_validity, step_server_error, step_validity,
};

// Keep `docs/design/auth.md` §3.1 in sync with this file: `BootFailed`,
// `AuthEffect::RestartEngine`, and `AuthErrorKind::EngineFatal` are PR-1 additions over the
// merged design, recorded there with their reasons.
