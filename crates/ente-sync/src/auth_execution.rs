//! Attempt-scoped auth arbitration. See `docs/design/auth-execution.md`.
use crate::{
    CredentialStorage,
    auth::{AuthState, TwoFactorType},
    session::Client,
};
use ente_accounts::{KeyAttributes, login::LoginFlow};
use ente_core::{b64, crypto::SecretVec};
use std::{future::Future, pin::Pin, sync::Arc};
use tokio::{sync::Mutex, time::Instant};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthTicket {
    pub generation: u64,
    pub attempt: u64,
}

/// Move-only credentials; deliberately no Debug implementation.
pub enum AuthCommand {
    LoginStart {
        email: String,
    },
    Password(Zeroizing<String>),
    Code(Zeroizing<String>),
    Resend,
    PollPasskey,
    PasskeyDeepLink(Zeroizing<String>),
    StartAccountRecovery,
    StartTwoFactorRecovery(TwoFactorType),
    Recovery(Zeroizing<String>),
    /// Post-recovery reset (`web/packages/accounts/pages/change-password.tsx:31,77-88` at
    /// ente `82415ed`): derives the new password KEK and updates the SRP verifier and key
    /// attributes for the session `Recovery` just signed in. The password is a secret.
    ChangePassword(Zeroizing<String>),
    /// Tagged logout and its tombstone report land in the next independent slice.
    Logout,
}

/// Retained allocation budget per queued auth input (32 slots => at most 256 KiB).
pub const MAX_AUTH_PAYLOAD_BYTES: usize = 8 * 1024;
impl AuthCommand {
    pub(crate) fn payload_bytes(&self) -> usize {
        match self {
            Self::LoginStart { email } => email.capacity(),
            Self::Password(value)
            | Self::Code(value)
            | Self::PasskeyDeepLink(value)
            | Self::Recovery(value)
            | Self::ChangePassword(value) => value.capacity(),
            Self::Resend
            | Self::PollPasskey
            | Self::StartAccountRecovery
            | Self::StartTwoFactorRecovery(_)
            | Self::Logout => 0,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AuthRefusal {
    Stale,
    UnexpectedInput,
    Busy,
    Superseded,
}

/// Typed, display-safe backend failure classes; the feature maps these to its own kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthFailureKind {
    IncorrectPassword,
    IncorrectEmailCode,
    EmailCodeExpired,
    EmailRateLimited,
    IncorrectTotp,
    TotpRateLimited,
    SessionExpired,
    NotRegistered,
    SignupIncomplete,
    /// `IncorrectRecoveryKey` (`error.rs:30`) / `MalformedRecoveryKey` (`:33`):
    /// the typed recovery key cannot decrypt the held response. Any failure
    /// surfaces as the field error (`recover.tsx:60-78`); the form stays for a
    /// retry (`docs/design/auth.md` §3.4).
    IncorrectRecoveryKey,
    /// `InsufficientMemory` (`error.rs:38`): the new password's Argon2 KEK could not be
    /// derived; the reset form shows `password_generation_failed`
    /// (`web/packages/accounts/pages/change-password.tsx:50-63`).
    InsufficientMemory,
    /// Any other post-recovery reset failure: the official `generic_error` over the same
    /// form (`change-password.tsx:52-59`), not a session-ending failure.
    PasswordChangeFailed,
    /// `TwoFactorRecoveryNotConfigured` (`client.rs:471`): the factor has no
    /// recovery secret, so the contact-support dialog opens instead of a form.
    TwoFactorRecoveryNotConfigured,
    Network,
    /// Valid credentials, but `Fence::commit` could not store the session (restart-only).
    SaveFailed,
    Other,
}

impl std::fmt::Display for AuthFailureKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AuthFailureKind {}

#[derive(Debug, PartialEq, Eq)]
pub enum AuthOutcome {
    Refused(AuthRefusal),
    Challenge(AuthState),
    SignedIn {
        user_id: i64,
        storage: CredentialStorage,
    },
    ResendSent,
    PasskeyPending,
    PasskeyPollExpired,
    /// The post-recovery password reset updated the account's SRP verifier and key
    /// attributes; the session is already signed in.
    PasswordChanged,
    Failed {
        kind: AuthFailureKind,
    },
    Unsupported,
}

/// Clock injection keeps deadline/commit race tests independent of wall-clock sleeps.
pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Instant;
    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}
pub struct TokioClock;
impl Clock for TokioClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(tokio::time::sleep_until(deadline))
    }
}

pub(crate) enum FlowState {
    Empty,
    Ready(Box<LoginFlow>),
    /// The account-recovery key signed the session in; the new password's server update
    /// still has to run (`web/packages/accounts/pages/recover.tsx:60-78` →
    /// `change-password.tsx` at ente `82415ed`). Holds only what the update needs.
    PasswordReset(Box<PendingPasswordReset>),
}

/// What a post-recovery password reset needs from the recovery sign-in. No `Debug`.
pub(crate) struct PendingPasswordReset {
    pub(crate) token: Zeroizing<String>,
    pub(crate) master_key: SecretVec,
    pub(crate) key_attributes: KeyAttributes,
}

impl PendingPasswordReset {
    pub(crate) fn from_account(account: &ente_accounts::AuthenticatedAccount) -> Self {
        Self {
            token: Zeroizing::new(b64::encode_url_safe(&account.secrets.token)),
            master_key: SecretVec::new(account.secrets.master_key.clone()),
            key_attributes: account.key_attributes.clone(),
        }
    }

    fn duplicate(&self) -> Self {
        Self {
            token: Zeroizing::new(self.token.to_string()),
            master_key: SecretVec::new(self.master_key.to_vec()),
            key_attributes: self.key_attributes.clone(),
        }
    }
}

impl FlowState {
    /// The worker gets a copy; the runner keeps the challenge for Retry after a failure.
    pub fn snapshot(&self) -> Self {
        match self {
            Self::Empty => Self::Empty,
            Self::Ready(flow) => Self::Ready(Box::new(flow.snapshot())),
            Self::PasswordReset(reset) => Self::PasswordReset(Box::new(reset.duplicate())),
        }
    }
}
pub(crate) enum Answer {
    Challenge(AuthState, Box<LoginFlow>),
    Pending(Box<LoginFlow>),
    Resent,
    /// A login's session, or the post-recovery session still owing its password reset.
    SignedIn(Arc<Client>, CredentialStorage, Option<Box<PendingPasswordReset>>),
    PasswordChanged(Box<KeyAttributes>),
    Outcome(AuthOutcome),
}
pub(crate) enum ExecutionState {
    Running,
    Committing,
    Committed(Answer),
    Finished(Answer),
    Published,
    Retired,
}
pub(crate) enum ExecutionEvent {
    BeginCommit,
    Complete(Answer),
    Commit(Answer),
    Fail(AuthFailureKind),
    Deadline,
    Retire,
    Deliver,
}
pub(crate) enum ExecutionEffect {
    Publish(Answer),
    Cancel,
    Owed,
    BeginCommit,
    Settled,
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn step(state: &mut ExecutionState, event: ExecutionEvent, poll: bool) -> Vec<ExecutionEffect> {
    use ExecutionEffect::{Cancel, Owed, Publish, Settled};
    use ExecutionEvent::{BeginCommit, Commit, Complete, Deadline, Deliver, Fail, Retire};
    use ExecutionState::{Committed, Committing, Finished, Published, Retired, Running};
    let current = std::mem::replace(state, Published);
    let (next, effects) = match (current, event) {
        (Running, BeginCommit) => (Committing, vec![ExecutionEffect::BeginCommit]),
        (Running, Complete(answer)) => (Finished(answer), vec![]),
        (Committing, Commit(answer)) => (Committed(answer), vec![Settled]),
        (Running | Committing, Fail(kind)) => (Finished(Answer::Outcome(AuthOutcome::Failed { kind })), vec![Settled]),
        (Running, Deadline) => {
            let outcome = if poll {
                AuthOutcome::PasskeyPollExpired
            } else {
                AuthOutcome::Failed {
                    kind: AuthFailureKind::Other,
                }
            };
            (Finished(Answer::Outcome(outcome)), vec![Cancel])
        }
        (Running | Finished(_), Retire) => (Retired, vec![Cancel]),
        (current @ (Committing | Committed(_)), Retire | Deadline) => (current, vec![Owed]),
        (Committed(answer) | Finished(answer), Deliver) => (Published, vec![Publish(answer)]),
        (current @ Running, Commit(_) | Deliver)
        | (current @ Committing, BeginCommit | Complete(_) | Deliver)
        | (current @ Committed(_), BeginCommit | Complete(_) | Commit(_) | Fail(_))
        | (current @ Finished(_), BeginCommit | Complete(_) | Commit(_) | Fail(_) | Deadline)
        | (
            current @ (Published | Retired),
            BeginCommit | Complete(_) | Commit(_) | Fail(_) | Deadline | Retire | Deliver,
        ) => (current, vec![]),
    };
    *state = next;
    effects
}

pub(crate) struct Fence {
    pub ticket: AuthTicket,
    pub deadline: Instant,
    pub clock: Arc<dyn Clock>,
    pub cancelled: tokio::sync::Notify,
    settled: tokio::sync::Notify,
    poll: bool,
    state: Mutex<ExecutionState>,
}
impl Fence {
    pub fn new(ticket: AuthTicket, deadline: Instant, clock: Arc<dyn Clock>, poll: bool) -> Self {
        Self {
            ticket,
            deadline,
            clock,
            poll,
            state: Mutex::new(ExecutionState::Running),
            cancelled: tokio::sync::Notify::new(),
            settled: tokio::sync::Notify::new(),
        }
    }
    fn perform(&self, effects: Vec<ExecutionEffect>) -> Vec<ExecutionEffect> {
        for effect in &effects {
            match effect {
                ExecutionEffect::Cancel => self.cancelled.notify_one(),
                ExecutionEffect::Settled => self.settled.notify_one(),
                ExecutionEffect::Publish(_) | ExecutionEffect::Owed | ExecutionEffect::BeginCommit => (),
            }
        }
        effects
    }
    /// Only Running -> Committing holds the lock; storage I/O runs outside it.
    ///
    /// Returns once `Commit(answer)` is recorded; the caller then publishes the
    /// answer and performs any bookkeeping the answer needs.
    pub fn commit(&self, save: impl FnOnce() -> anyhow::Result<Answer>) {
        let mut state = self.state.blocking_lock();
        let event = if self.clock.now() >= self.deadline {
            ExecutionEvent::Deadline
        } else {
            ExecutionEvent::BeginCommit
        };
        let admitted = self
            .perform(step(&mut state, event, self.poll))
            .iter()
            .any(|e| matches!(e, ExecutionEffect::BeginCommit));
        drop(state);
        if !admitted {
            return;
        }
        let Ok(answer) = save() else {
            let event = ExecutionEvent::Fail(AuthFailureKind::SaveFailed);
            self.perform(step(&mut self.state.blocking_lock(), event, self.poll));
            return;
        };
        self.perform(step(
            &mut self.state.blocking_lock(),
            ExecutionEvent::Commit(answer),
            self.poll,
        ));
    }
    pub fn complete(&self, answer: Answer) {
        let mut state = self.state.blocking_lock();
        let event = if self.clock.now() >= self.deadline {
            ExecutionEvent::Deadline
        } else {
            ExecutionEvent::Complete(answer)
        };
        self.perform(step(&mut state, event, self.poll));
    }
    pub async fn complete_async(&self, answer: Answer) {
        self.perform(step(
            &mut *self.state.lock().await,
            ExecutionEvent::Complete(answer),
            self.poll,
        ));
    }
    pub async fn fail(&self) {
        let event = ExecutionEvent::Fail(AuthFailureKind::Other);
        self.perform(step(&mut *self.state.lock().await, event, self.poll));
    }
    pub async fn expire(&self) -> bool {
        self.perform(step(&mut *self.state.lock().await, ExecutionEvent::Deadline, self.poll))
            .iter()
            .any(|e| matches!(e, ExecutionEffect::Owed))
    }
    #[cfg(test)]
    pub async fn is_retired(&self) -> bool {
        matches!(*self.state.lock().await, ExecutionState::Retired)
    }
    pub async fn take(&self) -> Option<Answer> {
        self.perform(step(&mut *self.state.lock().await, ExecutionEvent::Deliver, self.poll))
            .into_iter()
            .find_map(|e| match e {
                ExecutionEffect::Publish(answer) => Some(answer),
                ExecutionEffect::Cancel
                | ExecutionEffect::Owed
                | ExecutionEffect::BeginCommit
                | ExecutionEffect::Settled => None,
            })
    }
    /// False means a commit owes its result; retirement itself never awaits storage.
    pub async fn retire(&self) -> bool {
        !self
            .perform(step(&mut *self.state.lock().await, ExecutionEvent::Retire, self.poll))
            .iter()
            .any(|e| matches!(e, ExecutionEffect::Owed))
    }
    pub async fn wait_commit(&self) {
        loop {
            let settled = self.settled.notified();
            if !matches!(*self.state.lock().await, ExecutionState::Committing) {
                break;
            }
            settled.await;
        }
    }
}
