//! S3 auth machine types (`docs/design/auth.md` §3).
//!
//! Every async completion carries the [`Attempt`] it answers; a stale completion
//! (`attempt` not equal to the expected one) changes nothing. A crate-global static
//! counter mints attempts in `step`; attempts start at 1 and 0 is never issued.

use std::sync::atomic::{AtomicU64, Ordering};

use ente_sync::CredentialStorage;
use ente_sync::auth::PasskeyUrl;

use crate::error::{AuthError, AuthErrorKind};

/// Correlation id for one server round-trip. Attempts start at 1; 0 is never issued.
pub type Attempt = u64;

/// Worker-enforced absolute bound for a manual passkey poll.
pub const PASSKEY_POLL_DEADLINE_SECS: u64 = 45;

static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

/// Allocates a fresh [`Attempt`]. Increasing until u64 wrap (then nonzero IDs may repeat), including across
/// `Retry`, `ResendCode`, `CheckPasskeyStatus`, and dequeued deep-link completions
/// (`docs/design/auth.md` §3.2).
pub fn next_attempt() -> Attempt {
    // reason: 0 is never issued; skipping it on the (impossible in practice) wrap keeps
    // the nonzero invariant; wrapping cannot preserve monotonicity.
    loop {
        let attempt = NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed);
        if attempt != 0 {
            return attempt;
        }
    }
}

/// Which field the shell should focus after a transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Email,
    Code,
    Password,
    NewPassword,
    ConfirmPassword,
    RecoveryKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailValidity {
    Unchecked,
    Empty,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmailField {
    pub text: String,
    pub validity: EmailValidity,
}

impl EmailField {
    pub const fn empty() -> Self {
        Self {
            text: String::new(),
            validity: EmailValidity::Unchecked,
        }
    }

    pub fn unchecked(text: String) -> Self {
        Self {
            text,
            validity: EmailValidity::Unchecked,
        }
    }
}

/// Empty (`Required`) vs malformed (`Enter a valid email`), matching the official
/// `z.email()` gate (`web/packages/accounts/components/LoginContents.tsx:77-81`,
/// `/^(?!\.)(?!.*\.\.)([A-Z0-9_+\-\.]*)[A-Z0-9_+-]@([A-Z0-9][A-Z0-9\-]*\.)+[A-Z]{2,}$/`).
/// Single-character TLDs stay accepted here — a deliberate, documented superset of zod:
/// the server answers `NotRegistered` for them down the existing `Failed` path instead
/// of a local-only rejection.
pub fn email_validity(text: &str) -> EmailValidity {
    if text.is_empty() {
        EmailValidity::Empty
    } else if looks_like_email(text) {
        EmailValidity::Unchecked
    } else {
        EmailValidity::Invalid
    }
}

fn looks_like_email(text: &str) -> bool {
    if text.contains(' ') {
        return false;
    }
    let Some((local, domain)) = text.split_once('@') else {
        return false;
    };
    let local_ok = !local.is_empty()
        && local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-' | '.'))
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..");
    let mut labels = domain.split('.');
    let mut ok = local_ok;
    let mut tail = "";
    let mut count = 0;
    for label in labels.by_ref() {
        let mut chars = label.chars();
        match chars.next() {
            // reason: every domain label starts with a letter or digit; the rest may
            // add hyphens, but underscores and empty labels never occur.
            Some(first) if first.is_ascii_alphanumeric() => {
                ok &= chars.all(|c| c.is_ascii_alphanumeric() || c == '-');
            }
            _ => ok = false,
        }
        tail = label;
        count += 1;
    }
    // reason: the TLD carries no digits (`user@example.123` is rejected upstream);
    // one letter stays accepted as the documented zod superset.
    ok && count >= 2 && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_alphabetic())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowPurpose {
    Login,
    AccountRecovery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResendPhase {
    Ready,
    Sending { attempt: Attempt },
    Cooldown { timer: Attempt },
    Failed(AuthErrorKind),
}

/// Resend status storable in [`FormSnapshot`]: `Sending` cannot coexist with
/// `Busy`/`Failed` (`docs/design/auth.md` §3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleResend {
    Ready,
    Cooldown { timer: Attempt },
    Failed(AuthErrorKind),
}

impl IdleResend {
    pub const fn from_phase(phase: ResendPhase) -> Option<Self> {
        match phase {
            ResendPhase::Ready => Some(Self::Ready),
            // reason: `Sending` is mutually exclusive with `Busy`/`Failed`; storing it
            // would let a code submit race an in-flight resend.
            ResendPhase::Sending { .. } => None,
            ResendPhase::Cooldown { timer } => Some(Self::Cooldown { timer }),
            ResendPhase::Failed(kind) => Some(Self::Failed(kind)),
        }
    }

    pub const fn to_phase(self) -> ResendPhase {
        match self {
            Self::Ready => ResendPhase::Ready,
            Self::Cooldown { timer } => ResendPhase::Cooldown { timer },
            Self::Failed(kind) => ResendPhase::Failed(kind),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TwoFactorKind {
    Totp,
    Passkey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryKind {
    Account,
    TwoFactor(TwoFactorKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecondFactorMethods {
    TotpOnly,
    PasskeyOnly { url: PasskeyUrl },
    Both { passkey_url: PasskeyUrl },
} // invalid (totp=false, passkey=None) is unrepresentable

impl SecondFactorMethods {
    #[must_use]
    pub fn passkey_url(&self) -> Option<&str> {
        self.passkey_target().map(|url| &**url)
    }

    /// The typed target, for carrying into a browser-handoff effect without a plain
    /// `String` copy: `PasskeyUrl` zeroizes and redacts in Debug.
    #[must_use]
    pub fn passkey_target(&self) -> Option<&PasskeyUrl> {
        match self {
            Self::TotpOnly => None,
            Self::PasskeyOnly { url } => Some(url),
            Self::Both { passkey_url } => Some(passkey_url),
        }
    }

    #[must_use]
    pub const fn supports(&self, kind: TwoFactorKind) -> bool {
        matches!(
            (self, kind),
            (Self::TotpOnly, TwoFactorKind::Totp)
                | (Self::PasskeyOnly { .. }, TwoFactorKind::Passkey)
                | (Self::Both { .. }, _)
        )
    }

    #[must_use]
    pub const fn accepts_code(&self) -> bool {
        match self {
            Self::TotpOnly | Self::Both { .. } => true,
            // reason: a passkey-only choice has no TOTP field, so a code submit there is
            // a stale/misrouted event, not user input.
            Self::PasskeyOnly { .. } => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecondFactorOptions {
    pub email: String,
    pub purpose: FlowPurpose,
    pub factors: SecondFactorMethods,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasskeyPhase {
    Waiting,
    /// Single active poll (`attempt`); `deep_link_queued` defers deep-link completion
    /// until it resolves.
    Checking {
        attempt: Attempt,
        deep_link_queued: bool,
    },
    Stalled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasskeyIdlePhase {
    Waiting,
    Stalled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryOrigin {
    Email(EmailField),
    Password {
        email: String,
    },
    SecondFactor(SecondFactorOptions),
    PasskeyWaiting {
        prior: SecondFactorOptions,
        phase: PasskeyIdlePhase,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormSnapshot {
    Email(EmailField),
    EmailCode {
        email: String,
        purpose: FlowPurpose,
        resend: IdleResend,
        wrong: u32,
    },
    Password {
        email: String,
    },
    SecondFactor(SecondFactorOptions),
    PasskeyWaiting {
        prior: SecondFactorOptions,
        phase: PasskeyPhase,
    },
    Recovery {
        email: String,
        kind: RecoveryKind,
        origin: RecoveryOrigin,
    },
    /// Post-recovery reset (`web/packages/accounts/pages/change-password.tsx:31,77-88`
    /// at ente `82415ed`): both passwords stay in the view's secure buffers.
    ChangePassword {
        email: String,
        session: SignedInSession,
    },
}

impl FormSnapshot {
    #[must_use]
    pub fn email(&self) -> &str {
        match self {
            Self::Email(field) => &field.text,
            Self::EmailCode { email, .. }
            | Self::Password { email }
            | Self::Recovery { email, .. }
            | Self::ChangePassword { email, .. } => email,
            Self::SecondFactor(opts) | Self::PasskeyWaiting { prior: opts, .. } => &opts.email,
        }
    }

    /// The flow this snapshot belongs to, for engine answers that must rebuild their
    /// `SecondFactorOptions` (`Email`/`Password` predate a purpose, so they are login).
    #[must_use]
    pub fn purpose(&self) -> FlowPurpose {
        match self {
            Self::Email(_) | Self::Password { .. } => FlowPurpose::Login,
            Self::EmailCode { purpose, .. } => *purpose,
            Self::SecondFactor(opts) | Self::PasskeyWaiting { prior: opts, .. } => opts.purpose,
            // reason: a reset snapshot only ever answers its own change-password command;
            // no engine challenge is rebuilt from it.
            Self::ChangePassword { .. } => FlowPurpose::AccountRecovery,
            Self::Recovery { kind, origin, .. } => match kind {
                RecoveryKind::Account => FlowPurpose::AccountRecovery,
                // reason: two-factor recovery restores a login session; a password challenge
                // continues only from the login-purpose origins, and the machine's own
                // `snapshot_is_login` fails the rest closed.
                RecoveryKind::TwoFactor(_) => match origin {
                    RecoveryOrigin::Email(_) | RecoveryOrigin::Password { .. } => FlowPurpose::Login,
                    RecoveryOrigin::SecondFactor(opts) | RecoveryOrigin::PasskeyWaiting { prior: opts, .. } => {
                        opts.purpose
                    }
                },
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignedInSession {
    pub user_id: i64,
    pub resumed: bool,
    pub storage: Option<CredentialStorage>, // None = awaiting SessionStorage
}

/// What an in-flight logout may return to if the engine refuses to admit its command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignOutStart {
    /// First confirm from `SignedIn`; nothing has been asked of the engine yet, so a
    /// refused send can restore this still-valid session.
    First(SignedInSession),
    /// Retried after `SignOutFailed`; an earlier admitted logout may already have revoked
    /// or cleared data, so there is no safe return to `SignedIn`.
    Retry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthState {
    /// Startup before the engine resume answers; renders splash only (anti-flash).
    Booting,
    Email(EmailField),
    EmailCode {
        email: String,
        purpose: FlowPurpose,
        resend: ResendPhase,
        wrong: u32,
    },
    Password {
        email: String,
    },
    SecondFactor(SecondFactorOptions),
    PasskeyWaiting {
        prior: SecondFactorOptions,
        phase: PasskeyPhase,
    },
    Recovery {
        email: String,
        kind: RecoveryKind,
        origin: RecoveryOrigin,
    },
    /// Post-recovery password reset: the session from the recovery key is already saved,
    /// and the user must choose the new password before the app continues
    /// (`web/packages/accounts/pages/recover.tsx:71` → `change-password.tsx:77-88`).
    ChangePassword {
        email: String,
        session: SignedInSession,
    },
    RecoveryHelp {
        kind: RecoveryKind,
        return_to: Box<FormSnapshot>,
    },
    /// Submit in flight; holds a `FormSnapshot` so chains stay <= 2 hops and never nest Busy.
    Busy {
        attempt: Attempt,
        return_to: Box<FormSnapshot>,
    },
    /// Failure screen/banner. `Back` / `Retry` honour `error.is_retryable()`.
    Failed {
        error: AuthError,
        return_to: Box<FormSnapshot>,
    },
    SignedIn(SignedInSession),
    /// Sign-out confirmation modal; keeps the full `SignedInSession` for lossless Cancel.
    SigningOutConfirm(SignedInSession),
    /// Non-cancelable logout progress after the user confirmed. `start` records whether a
    /// refused enqueue may still return to the signed-in screen.
    SigningOutInProgress(SignOutStart),
    /// The engine refused the first logout command, so no cleanup began and the session is
    /// still valid: the user may keep it or try again. A refused retry after
    /// `SignOutFailed` stays there instead, because cleanup may already have begun.
    SignOutNotAdmitted(SignedInSession),
    /// Logout hit an error after starting; retry re-sends `Command::Logout`. No Cancel:
    /// server revocation or local cleanup may already have completed.
    SignOutFailed,
    /// Fatal engine failure: the worker exited (at boot or later), so no engine
    /// command can run. Terminal: the only action restarts the engine, never Retry.
    /// PR-1 addition over the merged design, see `docs/design/auth.md` §3.
    BootFailed {
        error: AuthError,
    },
}

/// Engine-side auth state mirrored into [`AuthEvent::EngineAuthChanged`]. The UI shell maps
/// `ente-sync` events onto this; the machine never sees engine types directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineAuthState {
    SignedOut,
    EmailCode { email: String, purpose: FlowPurpose },
    Password { email: String },
    SecondFactor(SecondFactorOptions),
    AccountRecoveryReady { email: String },
    SignedIn { user_id: i64, resumed: bool },
    SignOutFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthEvent {
    EngineAuthChanged {
        attempt: Option<Attempt>,
        state: EngineAuthState,
    },
    EngineResendSent {
        attempt: Attempt,
    },
    EnginePasskeyPending {
        attempt: Attempt,
    },
    EngineTwoFactorRecoveryReady {
        attempt: Attempt,
        kind: TwoFactorKind,
    },
    /// The post-recovery reset updated the SRP verifier and key attributes; the session
    /// is signed in and the app continues into the gallery.
    EnginePasswordChanged {
        attempt: Attempt,
    },
    EngineError {
        attempt: Option<Attempt>,
        error: AuthError,
    },
    SessionStorage(CredentialStorage),
    EditEmail(String),
    SubmitEmail,
    SubmitCode {
        is_six_digits: bool,
    }, // code stays in shell Secret buffer
    SubmitPassword {
        non_empty: bool,
    }, // password stays in shell Secret buffer
    /// Post-recovery reset submit; both passwords stay in the view's secure buffers.
    /// Validation (`Required` / `Passwords don't match`) is view-owned.
    SubmitNewPassword {
        non_empty: bool,
    },
    ResendCode,
    ResendTick {
        timer: Attempt,
    }, // 3s cooldown timer fired for arming attempt
    OpenPasskey,
    CheckPasskeyStatus, // manual "Check status" button
    /// The worker selected deadline expiry as this poll's sole terminal outcome.
    PasskeyPollExpired {
        attempt: Attempt,
    },
    // OS browser handoff, not an engine answer: deliberately carries no attempt. The
    // engine verifies the passkey challenge binding server-side, so a stale link from
    // an earlier challenge fails closed as `EngineError` instead of signing in.
    PasskeyDeepLinkArrived,          // payload stays in shell Secret buffer
    RecoverAccount,                  // "Forgot password" on Password
    RecoverTwoFactor(TwoFactorKind), // "Lost two-factor device" / "Recover account"
    SubmitRecovery {
        non_empty: bool,
    }, // mnemonic/hex stays in shell Secret buffer
    ShowNoRecoveryKeyHelp,
    DismissHelp,
    Back,
    Retry,
    Restart,
    RequestSignOut,
    ConfirmSignOut,
    CancelSignOut,
    /// The shell's `EngineHandle::send(Command::Logout)` was refused; no logout ran.
    LogoutNotAdmitted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthEffect {
    SendLoginStart {
        attempt: Attempt,
        email: String,
    },
    SendPassword {
        attempt: Attempt,
    }, // shell reads Secret password buffer
    SendNewPassword {
        attempt: Attempt,
    }, // shell reads the view's secure new-password buffer
    SendCode {
        attempt: Attempt,
    }, // shell reads Secret code buffer
    SendResend {
        attempt: Attempt,
    },
    /// Start a worker-owned poll; atomically select its completion or PasskeyPollExpired.
    SendPollPasskey {
        attempt: Attempt,
        deadline_secs: u64,
    },
    /// Fence this attempt against session commits, cancel its deadline, and abort
    /// remaining work. Idempotent for an already-completed or retired poll.
    RetirePasskeyPoll {
        attempt: Attempt,
    },
    SendPasskeyDeepLink {
        attempt: Attempt,
    }, // shell reads Secret deep-link buffer
    SendStartAccountRecovery {
        attempt: Attempt,
    },
    SendStartTwoFactorRecovery {
        attempt: Attempt,
        kind: TwoFactorKind,
    },
    SendRecovery {
        attempt: Attempt,
        kind: RecoveryKind,
    }, // shell reads Secret mnemonic
    SendLogout,
    OpenBrowser {
        url: PasskeyUrl,
    },
    ArmResendCooldown {
        timer: Attempt,
        secs: u64,
    },
    DisarmResendCooldown,
    /// Fatal boot failure: the shell drops the dead engine worker and starts a new one,
    /// which replays resume into `Booting`. PR-1 addition over the merged design.
    RestartEngine,
    Redraw,
    Focus(Field),
    /// Discard only the OS handoff payload; preserve unrelated typed credentials.
    DropDeepLink,
    ClearSecrets, // zeroize + clear password/code/mnemonic/deeplink buffers
}
