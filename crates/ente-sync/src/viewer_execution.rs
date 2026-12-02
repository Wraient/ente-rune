//! One terminal arbitration point, including time spent awaiting consumer handoff.
use crate::{Clock, lock};
use ente_media::full::{FullBusy, FullError, FullImage, FullTicket};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::{sync::Notify, time::Instant};

pub use ente_media::full::FullTicket as ViewerTicket;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchProgress {
    Preparing,
    Downloading { loaded: u64, total: Option<u64> },
    Decrypting,
}
#[derive(Debug)]
pub enum ViewerFailure {
    Transient,
    Permanent,
    Decode(FullError),
    Decoder(FullBusy),
    Deadline,
}
#[derive(Debug)]
pub enum ViewerAnswer {
    Fetched(FetchedFile),
    Decoded(FullImage),
    Failed(ViewerFailure),
}

/// Last owner removes the private plaintext. A decode command retains this lease
/// through worker exit even if its supervisor is retired.
#[derive(Clone, Debug)]
pub struct FetchedFile(Arc<FileLease>);
#[derive(Debug)]
struct FileLease(PathBuf, tokio::runtime::Handle);
impl Drop for FileLease {
    fn drop(&mut self) {
        let path = self.0.clone();
        self.1.spawn_blocking(move || {
            let _ = std::fs::remove_file(path);
        });
    }
}
impl FetchedFile {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self(Arc::new(FileLease(path, tokio::runtime::Handle::current())))
    }
    pub fn path(&self) -> &Path {
        &self.0.0
    }
}

enum ExecutionState {
    Working,
    Waiting(ViewerAnswer),
    Retired,
    Delivered,
}
enum ExecutionEvent {
    Complete(ViewerAnswer),
    Deadline,
    Retire,
    Deliver,
    Begin,
}
enum ExecutionEffect {
    Notify,
    Cancel,
    Publish(ViewerAnswer),
    Start,
}
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn step(state: &mut ExecutionState, event: ExecutionEvent) -> Vec<ExecutionEffect> {
    use ExecutionEffect as Fx;
    use ExecutionEvent as Ev;
    use ExecutionState as St;
    match (&*state, event) {
        (St::Working, Ev::Begin) => vec![Fx::Start],
        (St::Waiting(_) | St::Retired | St::Delivered, Ev::Begin) => vec![],
        (St::Working, Ev::Complete(answer)) => {
            *state = St::Waiting(answer);
            vec![Fx::Notify]
        }
        (St::Working, Ev::Deadline) => {
            *state = St::Waiting(ViewerAnswer::Failed(ViewerFailure::Deadline));
            vec![Fx::Cancel, Fx::Notify]
        }
        (St::Waiting(_), Ev::Deadline) => {
            *state = St::Waiting(ViewerAnswer::Failed(ViewerFailure::Deadline));
            vec![Fx::Cancel]
        }
        (St::Working | St::Waiting(_), Ev::Retire) => {
            *state = St::Retired;
            vec![Fx::Cancel]
        }
        (St::Waiting(_), Ev::Deliver) => {
            let St::Waiting(answer) = std::mem::replace(state, St::Delivered) else {
                unreachable!()
            };
            vec![Fx::Publish(answer)]
        }
        (St::Waiting(_) | St::Retired | St::Delivered, Ev::Complete(_))
        | (St::Retired | St::Delivered, Ev::Deadline | Ev::Retire)
        | (St::Working | St::Retired | St::Delivered, Ev::Deliver) => vec![],
    }
}

pub(crate) struct Fence {
    pub ticket: FullTicket,
    pub deadline: Instant,
    clock: Arc<dyn Clock>,
    state: Mutex<ExecutionState>,
    pub cancelled: Notify,
    notify: Arc<dyn Fn(ViewerReply) + Send + Sync>,
}
impl Fence {
    pub fn new(
        ticket: FullTicket,
        deadline: Instant,
        clock: Arc<dyn Clock>,
        notify: Arc<dyn Fn(ViewerReply) + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            ticket,
            deadline,
            clock,
            state: Mutex::new(ExecutionState::Working),
            cancelled: Notify::new(),
            notify,
        })
    }
    fn event(self: &Arc<Self>, event: ExecutionEvent) -> Option<ViewerAnswer> {
        let effects = {
            let mut state = lock(&self.state);
            // All completion and delivery decisions use this same clock UNDER the
            // arbitration lock: completion at the deadline loses, including handoff.
            let mut effects = if self.clock.now() >= self.deadline {
                step(&mut state, ExecutionEvent::Deadline)
            } else {
                vec![]
            };
            effects.extend(step(&mut state, event));
            effects
        };
        let mut answer = None;
        for effect in effects {
            match effect {
                ExecutionEffect::Start => {}
                ExecutionEffect::Notify => (self.notify)(ViewerReply(self.clone())),
                ExecutionEffect::Cancel => self.cancelled.notify_one(),
                ExecutionEffect::Publish(result) => {
                    self.cancelled.notify_one();
                    answer = Some(result);
                }
            }
        }
        answer
    }
    pub fn begin(self: &Arc<Self>) -> bool {
        let mut state = lock(&self.state);
        if self.clock.now() >= self.deadline {
            drop(state);
            self.expire();
            return false;
        }
        let effects = step(&mut state, ExecutionEvent::Begin);
        effects.iter().any(|e| matches!(e, ExecutionEffect::Start))
    }
    pub fn complete(self: &Arc<Self>, answer: ViewerAnswer) {
        self.event(ExecutionEvent::Complete(answer));
    }
    pub fn expire(self: &Arc<Self>) {
        self.event(ExecutionEvent::Deadline);
    }
    pub fn retire(self: &Arc<Self>) {
        self.event(ExecutionEvent::Retire);
    }
}
/// A single queued notification. `take` arbitrates at delivery time and consumes
/// it; retirement makes it silent. Do not hold a reply after closing the viewer.
pub struct ViewerReply(Arc<Fence>);
impl std::fmt::Debug for ViewerReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ViewerReply").field(&self.0.ticket).finish()
    }
}
impl ViewerReply {
    pub fn ticket(&self) -> ViewerTicket {
        self.0.ticket
    }
    pub fn take(self) -> Option<ViewerAnswer> {
        self.0.event(ExecutionEvent::Deliver)
    }
}
