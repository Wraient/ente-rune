//! Attempt-scoped auth arbitration. See `docs/design/auth-execution.md`.
use crate::{CredentialStorage, auth::AuthState, session::Client};
use ente_accounts::login::LoginFlow;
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
    StartTwoFactorRecovery,
    Recovery(Zeroizing<String>),
    /// Tagged logout and its tombstone report land in the next independent slice.
    Logout,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AuthOutcome {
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
    Committed,
    Finished,
    Retired,
}
pub(crate) enum ExecutionEvent {
    Complete(Answer),
    Commit(Answer),
    Deadline,
    Retire,
    Published,
}
pub(crate) enum ExecutionEffect {
    Publish(Answer),
    Cancel,
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn step(state: &mut ExecutionState, event: ExecutionEvent, poll: bool) -> Vec<ExecutionEffect> {
    use ExecutionEffect::{Cancel, Publish};
    use ExecutionEvent::{Commit, Complete, Deadline, Published, Retire};
    use ExecutionState::{Committed, Finished, Retired, Running};
    match (&*state, event) {
        (Running, Complete(answer)) => {
            *state = Finished;
            vec![Publish(answer)]
        }
        (Running, Commit(answer)) => {
            *state = Committed;
            vec![Publish(answer)]
        }
        (Running, Deadline) => {
            *state = Finished;
            let outcome = if poll {
                AuthOutcome::PasskeyPollExpired
            } else {
                AuthOutcome::Retryable {
                    message: "auth request timed out".into(),
                }
            };
            vec![Cancel, Publish(Answer::Outcome(outcome))]
        }
        (Running, Retire) => {
            *state = Retired;
            vec![Cancel]
        }
        (Finished, Retire) => {
            *state = Retired;
            vec![Cancel]
        }
        (Committed, Published) => {
            *state = Finished;
            vec![]
        }
        (Running | Finished | Retired, Published)
        | (Committed | Finished | Retired, Complete(_) | Commit(_) | Deadline)
        | (Committed | Retired, Retire) => vec![],
    }
}
fn publish(effects: Vec<ExecutionEffect>) -> Option<Answer> {
    effects.into_iter().find_map(|e| match e {
        ExecutionEffect::Publish(a) => Some(a),
        ExecutionEffect::Cancel => None,
    })
}

pub(crate) struct Fence {
    pub ticket: AuthTicket,
    pub deadline: Instant,
    pub clock: Arc<dyn Clock>,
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
        }
    }
    /// Called on the blocking pool: durable I/O shares this lock with retirement/expiry.
    pub fn commit(&self, action: impl FnOnce() -> anyhow::Result<Answer>) -> Option<Answer> {
        let mut state = self.state.blocking_lock();
        if !matches!(*state, ExecutionState::Running) {
            return None;
        }
        if self.clock.now() >= self.deadline {
            return publish(step(&mut state, ExecutionEvent::Deadline, self.poll));
        }
        let event = match action() {
            Ok(answer) => ExecutionEvent::Commit(answer),
            Err(_) => ExecutionEvent::Complete(Answer::Outcome(AuthOutcome::Retryable {
                message: "could not save session".into(),
            })),
        };
        publish(step(&mut state, event, self.poll))
    }
    pub fn complete(&self, answer: Answer) -> Option<Answer> {
        let mut state = self.state.blocking_lock();
        let event = if self.clock.now() >= self.deadline {
            ExecutionEvent::Deadline
        } else {
            ExecutionEvent::Complete(answer)
        };
        publish(step(&mut state, event, self.poll))
    }
    pub async fn fail(&self) -> Option<Answer> {
        let mut state = self.state.lock().await;
        publish(step(
            &mut state,
            ExecutionEvent::Complete(Answer::Outcome(AuthOutcome::Retryable {
                message: "auth worker failed".into(),
            })),
            self.poll,
        ))
    }
    pub async fn expire(&self) -> Option<Answer> {
        publish(step(&mut *self.state.lock().await, ExecutionEvent::Deadline, self.poll))
    }
    pub async fn is_retired(&self) -> bool {
        matches!(*self.state.lock().await, ExecutionState::Retired)
    }
    pub async fn published(&self) {
        step(&mut *self.state.lock().await, ExecutionEvent::Published, self.poll);
    }
    /// Returns false after a durable commit: its success still has to be published.
    pub async fn retire(&self) -> bool {
        let mut state = self.state.lock().await;
        match *state {
            ExecutionState::Committed => false,
            ExecutionState::Running | ExecutionState::Finished | ExecutionState::Retired => {
                step(&mut state, ExecutionEvent::Retire, self.poll);
                true
            }
        }
    }
}
