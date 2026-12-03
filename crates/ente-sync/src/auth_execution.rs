//! Attempt-scoped auth arbitration. See `docs/design/auth-execution.md`.
use crate::{CredentialStorage, auth::AuthState, session::Client};
use ente_accounts::login::LoginFlow;
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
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
    StartTwoFactorRecovery,
    Recovery(Zeroizing<String>),
    /// Tagged logout and its tombstone report land in the next independent slice.
    Logout,
}

/// Retained allocation budget per queued auth input (32 slots => at most 256 KiB).
pub const MAX_AUTH_PAYLOAD_BYTES: usize = 8 * 1024;
impl AuthCommand {
    pub(crate) fn payload_bytes(&self) -> usize {
        match self {
            Self::LoginStart { email } => email.capacity(),
            Self::Password(value) | Self::Code(value) | Self::PasskeyDeepLink(value) | Self::Recovery(value) => {
                value.capacity()
            }
            Self::Resend
            | Self::PollPasskey
            | Self::StartAccountRecovery
            | Self::StartTwoFactorRecovery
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

#[derive(Debug, PartialEq, Eq)]
pub enum AuthOutcome {
    Refused(AuthRefusal),
    Challenge(AuthState),
    SignedIn { user_id: i64, storage: CredentialStorage },
    ResendSent,
    PasskeyPending,
    PasskeyPollExpired,
    Retryable { message: String },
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
}
impl FlowState {
    pub fn snapshot(&self) -> Self {
        match self {
            Self::Empty => Self::Empty,
            Self::Ready(flow) => Self::Ready(Box::new(flow.snapshot())),
        }
    }
}
pub(crate) enum Answer {
    Challenge(AuthState, Box<LoginFlow>),
    Pending(Box<LoginFlow>),
    Resent,
    SignedIn(Arc<Client>, CredentialStorage),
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
    Fail,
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
        (Running | Committing, Fail) => (
            Finished(Answer::Outcome(AuthOutcome::Retryable {
                message: "auth worker failed".into(),
            })),
            vec![Settled],
        ),
        (Running, Deadline) => {
            let outcome = if poll {
                AuthOutcome::PasskeyPollExpired
            } else {
                AuthOutcome::Retryable {
                    message: "auth request timed out".into(),
                }
            };
            (Finished(Answer::Outcome(outcome)), vec![Cancel])
        }
        (Running | Finished(_), Retire) => (Retired, vec![Cancel]),
        (current @ (Committing | Committed(_)), Retire | Deadline) => (current, vec![Owed]),
        (Committed(answer) | Finished(answer), Deliver) => (Published, vec![Publish(answer)]),
        (current @ Running, Commit(_) | Deliver)
        | (current @ Committing, BeginCommit | Complete(_) | Deliver)
        | (current @ Committed(_), BeginCommit | Complete(_) | Commit(_) | Fail)
        | (current @ Finished(_), BeginCommit | Complete(_) | Commit(_) | Fail | Deadline)
        | (
            current @ (Published | Retired),
            BeginCommit | Complete(_) | Commit(_) | Fail | Deadline | Retire | Deliver,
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
    /// Set once post-save owner/cache bookkeeping finished, including the panic
    /// path (the guard below marks it while unwinding). Logout waits on this
    /// after taking a committed client; it is never set without a commit, so
    /// only a `SignedIn` take may wait on it.
    post_save_done: AtomicBool,
    post_save_wake: tokio::sync::Notify,
    poll: bool,
    state: Mutex<ExecutionState>,
}
/// Marks post-save bookkeeping done when it returns or panics, so a waiting
/// logout is never parked on a dead worker.
struct MarkPostSaveDone<'a>(&'a Fence);
impl Drop for MarkPostSaveDone<'_> {
    fn drop(&mut self) {
        self.0.post_save_done.store(true, Ordering::Release);
        self.0.post_save_wake.notify_one();
    }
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
            post_save_done: AtomicBool::new(false),
            post_save_wake: tokio::sync::Notify::new(),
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
    /// `save` returns as soon as the credential is durable. The fence records
    /// `Commit(answer)` before `after_save` runs, so a panic in post-save
    /// bookkeeping cannot demote a credential the vault already holds.
    pub fn commit(&self, save: impl FnOnce() -> anyhow::Result<Answer>, after_save: impl FnOnce()) {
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
            self.perform(step(&mut self.state.blocking_lock(), ExecutionEvent::Fail, self.poll));
            return;
        };
        self.perform(step(
            &mut self.state.blocking_lock(),
            ExecutionEvent::Commit(answer),
            self.poll,
        ));
        let _mark_done = MarkPostSaveDone(self);
        after_save();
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
        self.perform(step(&mut *self.state.lock().await, ExecutionEvent::Fail, self.poll));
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
    /// Waits for post-save owner/cache bookkeeping to finish (or panic) after a
    /// committed save. Only a `SignedIn` take may wait here: any other answer
    /// never runs bookkeeping, so the flag would never be set.
    pub async fn wait_post_save(&self) {
        loop {
            let wake = self.post_save_wake.notified();
            if self.post_save_done.load(Ordering::Acquire) {
                break;
            }
            wake.await;
        }
    }
}
