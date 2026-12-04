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
    Unavailable,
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

/// Last owner schedules deletion of the private plaintext. A decode command retains this lease
/// through worker exit even if its supervisor is retired.
#[derive(Clone, Debug)]
pub struct FetchedFile(Arc<FileLease>);
#[derive(Debug)]
struct FileLease(PathBuf);
#[derive(Default)]
struct Leases {
    /// Paths with a live `FetchedFile`. Only these protect a file from a sweep.
    live: std::collections::HashSet<PathBuf>,
    /// Paths whose deletion is queued with, or being run by, the cleanup
    /// worker. A queued deletion is not a confirmed deletion, so it never
    /// protects a file; a sweep may reclaim it first.
    pending: std::collections::HashSet<PathBuf>,
}
static LEASES: std::sync::LazyLock<Mutex<Leases>> = std::sync::LazyLock::new(|| Mutex::new(Leases::default()));
enum CleanupJob {
    Remove(PathBuf),
    /// Test-only: block the worker until the test drops its sender.
    #[cfg(test)]
    Hold(std::sync::mpsc::Receiver<()>, std::sync::mpsc::SyncSender<()>),
    /// Test-only: acknowledge every job queued before this one.
    #[cfg(test)]
    Flush(std::sync::mpsc::SyncSender<()>),
}
static CLEANUP: std::sync::OnceLock<std::sync::mpsc::SyncSender<CleanupJob>> = std::sync::OnceLock::new();
pub(crate) fn start_cleanup() -> std::io::Result<()> {
    if CLEANUP.get().is_none() {
        let (tx, rx) = std::sync::mpsc::sync_channel::<CleanupJob>(64);
        std::thread::Builder::new()
            .name("ente-viewer-cleanup".into())
            .spawn(move || {
                for job in rx {
                    match job {
                        CleanupJob::Remove(path) => {
                            let _ = std::fs::remove_file(&path);
                            lock(&LEASES).pending.remove(&path);
                        }
                        #[cfg(test)]
                        CleanupJob::Hold(release, entered) => {
                            let _ = entered.send(());
                            let _ = release.recv();
                        }
                        #[cfg(test)]
                        CleanupJob::Flush(ack) => {
                            let _ = ack.send(());
                        }
                    }
                }
            })?;
        // Concurrent initializers may create an extra idle thread, which exits
        // as soon as its losing sender is dropped.
        let _ = CLEANUP.set(tx);
    }
    Ok(())
}
/// Total `.viewer` plaintext: live leases plus queued deletions.
pub(crate) fn plaintext_files() -> usize {
    let leases = lock(&LEASES);
    leases.live.len() + leases.pending.len()
}
/// Test-only barrier: every removal queued before this call has been processed.
/// Both the enqueue and the wait are bounded so a stuck worker fails the test
/// instead of hanging it.
#[cfg(test)]
pub(crate) fn cleanup_checkpoint() -> std::io::Result<()> {
    if let Some(cleanup) = CLEANUP.get() {
        let (ack, wait) = std::sync::mpsc::sync_channel(0);
        cleanup
            .try_send(CleanupJob::Flush(ack))
            .map_err(|_| std::io::Error::other("viewer cleanup did not accept the checkpoint"))?;
        wait.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|_| std::io::Error::other("viewer cleanup checkpoint did not complete"))?;
    }
    Ok(())
}
/// Test-only: park the cleanup worker so a deletion stays queued.
#[cfg(test)]
pub(crate) fn cleanup_hold(release: std::sync::mpsc::Receiver<()>, entered: std::sync::mpsc::SyncSender<()>) {
    if let Some(cleanup) = CLEANUP.get() {
        let _ = cleanup.send(CleanupJob::Hold(release, entered));
    }
}
pub(crate) fn leased(path: &Path) -> bool {
    // Only a live lease protects a file. A deletion queued with the worker is
    // unconfirmed: a sweep may reclaim it, and a failed unlink must not leave
    // plaintext behind.
    match path.canonicalize() {
        Ok(path) => lock(&LEASES).live.contains(&path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        // Unknown identity cannot authorize deletion of a potentially live file.
        Err(_) => true,
    }
}
impl Drop for FileLease {
    fn drop(&mut self) {
        lock(&LEASES).live.remove(&self.0);
        if let Some(cleanup) = CLEANUP.get() {
            lock(&LEASES).pending.insert(self.0.clone());
            if cleanup.try_send(CleanupJob::Remove(self.0.clone())).is_err() {
                // Saturation/failure leaves a startup-sweepable orphan, never
                // blocks the decoder or the submitting UI/runtime thread.
                lock(&LEASES).pending.remove(&self.0);
            }
        }
    }
}
impl FetchedFile {
    pub(crate) fn new(path: &Path) -> std::io::Result<Self> {
        let path = path.canonicalize()?;
        let lease = Arc::new(FileLease(path.clone()));
        lock(&LEASES).live.insert(path);
        Ok(Self(lease))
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
    Progress,
    Inspect,
}
enum ExecutionEffect {
    Notify,
    Cancel,
    Publish(ViewerAnswer),
    Start,
    Progress,
    Live,
}
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn step(state: &mut ExecutionState, event: ExecutionEvent) -> Vec<ExecutionEffect> {
    use ExecutionEffect as Fx;
    use ExecutionEvent as Ev;
    use ExecutionState as St;
    match (&*state, event) {
        (St::Working | St::Waiting(_), Ev::Inspect) => vec![Fx::Live],
        (St::Retired | St::Delivered, Ev::Inspect) => vec![],
        (St::Working, Ev::Begin) => vec![Fx::Start],
        (St::Working, Ev::Progress) => vec![Fx::Progress],
        (St::Waiting(_) | St::Retired | St::Delivered, Ev::Progress) => vec![],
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
    #[cfg(test)]
    pub busy: Notify,
    #[cfg(test)]
    pub fetch_waiting: Notify,
    #[cfg(test)]
    pub fetch_queued: Arc<Notify>,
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
            #[cfg(test)]
            busy: Notify::new(),
            #[cfg(test)]
            fetch_waiting: Notify::new(),
            #[cfg(test)]
            fetch_queued: Arc::new(Notify::new()),
            notify,
        })
    }
    fn event(self: &Arc<Self>, event: ExecutionEvent) -> Option<ViewerAnswer> {
        let effects = {
            let mut state = lock(&self.state);
            // All completion and delivery decisions use this same clock UNDER the
            // arbitration lock: completion at the deadline loses, including handoff.
            let mut effects = if !matches!(&event, ExecutionEvent::Retire) && self.clock.now() >= self.deadline {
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
                ExecutionEffect::Start | ExecutionEffect::Progress | ExecutionEffect::Live => {}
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
    pub fn live(&self) -> bool {
        step(&mut lock(&self.state), ExecutionEvent::Inspect)
            .iter()
            .any(|e| matches!(e, ExecutionEffect::Live))
    }
    pub fn progress(self: &Arc<Self>) -> bool {
        let mut state = lock(&self.state);
        if self.clock.now() >= self.deadline {
            drop(state);
            self.expire();
            return false;
        }
        step(&mut state, ExecutionEvent::Progress)
            .iter()
            .any(|e| matches!(e, ExecutionEffect::Progress))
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
