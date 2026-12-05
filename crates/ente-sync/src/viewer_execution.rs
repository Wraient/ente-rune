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
/// One admitted fetch's claim on a `.viewer` slot. The reservation lives in the
/// same registry as the leases, so check-and-reserve is one atomic step under
/// that lock. The fetch's blocking closure owns it until a [`FetchedFile`]
/// replaces it under the same lock, or until it drops (including panic/unwind)
/// without a file.
pub struct PlaintextReservation {
    armed: bool,
}
impl PlaintextReservation {
    fn disarm(&mut self, leases: &mut Leases) {
        if self.armed {
            self.armed = false;
            leases.reserved -= 1;
        }
    }
}
impl Drop for PlaintextReservation {
    fn drop(&mut self) {
        if self.armed {
            let mut leases = lock(&LEASES);
            self.disarm(&mut leases);
        }
    }
}
/// Keeps a staging file charged after creation rollback could not unlink it:
/// moves the reservation into `pending` so the startup sweep can reclaim the
/// path. A direct test with no reservation still records the file.
pub(crate) fn charge_orphan(path: &Path, reservation: Option<PlaintextReservation>) {
    let mut leases = lock(&LEASES);
    leases.pending.insert(path.to_path_buf());
    if let Some(mut reservation) = reservation {
        reservation.disarm(&mut leases);
    }
}
/// Rollback for a fetch whose install failed: with no lease there is no drop
/// path that owns the staging file, so the rollback removes it now. A removed
/// or never-created file releases the reservation; an unlink error other than
/// `NotFound` transfers it to the startup-sweep set so the orphan stays
/// charged until reclaimed.
pub(crate) fn rollback_failed_install(path: &Path, failed: InstallError) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            charge_orphan(path, failed.reservation);
            return;
        }
    }
    drop(failed);
}
/// The startup sweep removed (or found absent) this `.viewer` path: release its
/// pending-deletion charge. Live leases are never swept.
pub(crate) fn reclaimed(path: &Path) {
    lock(&LEASES).pending.remove(path);
}
/// Releases pending charges under `root` whose files a cache wipe or external
/// delete removed. A path that still exists (a failed delete) stays charged;
/// an unknown metadata error is treated as possibly present, never as absent.
pub(crate) fn reconcile_absent(root: &Path) {
    // Pending paths are canonical when installed and raw when a rollback
    // charged them. Compare against both spellings of the root.
    let canonical = root.canonicalize().ok();
    let candidates: Vec<PathBuf> = {
        let leases = lock(&LEASES);
        leases
            .pending
            .iter()
            .filter(|path| path.starts_with(root) || canonical.as_ref().is_some_and(|root| path.starts_with(root)))
            .cloned()
            .collect()
    };
    let absent: Vec<PathBuf> = candidates
        .into_iter()
        .filter(|path| matches!(std::fs::metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound))
        .collect();
    if absent.is_empty() {
        return;
    }
    let mut leases = lock(&LEASES);
    for path in absent {
        leases.pending.remove(&path);
    }
}
#[derive(Default)]
struct Leases {
    /// Paths with a live `FetchedFile`. Only these protect a file from a sweep.
    live: std::collections::HashSet<PathBuf>,
    /// Paths whose deletion is queued with, or being run by, the cleanup
    /// worker. A queued deletion is not a confirmed deletion, so it never
    /// protects a file; a sweep may reclaim it first.
    pending: std::collections::HashSet<PathBuf>,
    /// Admitted fetches that have not installed a lease or exited without a
    /// file yet. A retired job keeps its reservation while its blocking
    /// closure can still create the file.
    reserved: usize,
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
                            match std::fs::remove_file(&path) {
                                Ok(()) => {}
                                // Already gone: the path may leave the charged set.
                                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                                // Unknown outcome (permission, I/O): the file may
                                // still exist. Keep its pending entry charged
                                // against the plaintext bound; the startup sweep
                                // reconciles it.
                                Err(_) => continue,
                            }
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
/// Total `.viewer` plaintext: live leases, queued deletions and fetch
/// reservations that have not installed their file yet.
#[cfg(test)]
pub(crate) fn plaintext_files() -> usize {
    let leases = lock(&LEASES);
    leases.live.len() + leases.pending.len() + leases.reserved
}
/// Reserves one fetch's plaintext slot. The check and the reservation are one
/// step under the registry lock, so two concurrent admissions cannot both pass
/// a bound either will later fill.
pub(crate) fn reserve_plaintext(bound: usize) -> Option<PlaintextReservation> {
    let mut leases = lock(&LEASES);
    if leases.live.len() + leases.pending.len() + leases.reserved >= bound {
        return None;
    }
    leases.reserved += 1;
    Some(PlaintextReservation { armed: true })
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
        // Move live -> pending under one lock, so the file is continuously
        // counted while it still exists; release the lock before enqueueing so
        // the cleanup worker and admission never contend on a send. A queued
        // deletion stays reclaimable by the startup sweep.
        let cleanup = CLEANUP.get();
        {
            let mut leases = lock(&LEASES);
            leases.live.remove(&self.0);
            if cleanup.is_some() {
                leases.pending.insert(self.0.clone());
            }
        }
        if let Some(cleanup) = cleanup {
            // A full queue leaves the orphan charged for this process; the
            // startup sweep reclaims it. Enqueue never blocks and never does
            // filesystem I/O on the submitting thread.
            let _ = cleanup.try_send(CleanupJob::Remove(self.0.clone()));
        }
    }
}
pub(crate) struct InstallError {
    /// Only tests inspect the underlying failure; production classifies every
    /// install failure as a transient fetch failure.
    #[cfg(test)]
    pub(crate) error: std::io::Error,
    pub(crate) reservation: Option<PlaintextReservation>,
}
/// Test-only switch forcing the next [`install_lease`] to fail as if the
/// staging path vanished between creation and registration. Set immediately
/// before the fetch under test and clear after: a fetch that errors before
/// install leaves the flag set, so the test must assert it was consumed to
/// prove the install step ran.
#[cfg(test)]
pub(crate) static FORCE_INSTALL_FAILURE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The fetch's install step, wrapped so tests can force the rollback path.
/// Production always registers the created file here.
pub(crate) fn install_lease(
    path: &Path,
    reservation: Option<PlaintextReservation>,
) -> std::result::Result<FetchedFile, InstallError> {
    #[cfg(test)]
    if FORCE_INSTALL_FAILURE.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return Err(InstallError {
            error: std::io::Error::new(std::io::ErrorKind::NotFound, "injected install failure"),
            reservation,
        });
    }
    FetchedFile::install(path, reservation)
}
impl FetchedFile {
    /// Registers an existing file as a live lease. An admitted fetch's
    /// reservation becomes this live lease in one registry step, so the slot is
    /// never counted twice; a direct test without one only adds the live entry.
    /// On failure the reservation is returned to the caller, which keeps the
    /// staging file charged until its rollback removal is confirmed.
    pub(crate) fn install(
        path: &Path,
        reservation: Option<PlaintextReservation>,
    ) -> std::result::Result<Self, InstallError> {
        let path = match path.canonicalize() {
            Ok(path) => path,
            Err(error) => {
                #[cfg(not(test))]
                let _error = error;
                return Err(InstallError {
                    #[cfg(test)]
                    error,
                    reservation,
                });
            }
        };
        let lease = Arc::new(FileLease(path.clone()));
        let mut reservation = reservation;
        {
            let mut leases = lock(&LEASES);
            leases.live.insert(path);
            if let Some(reservation) = reservation.as_mut() {
                reservation.disarm(&mut leases);
            }
        }
        // Disarmed above; dropping it here never touches the counter again.
        drop(reservation);
        Ok(Self(lease))
    }
    #[cfg(test)]
    pub(crate) fn new(path: &Path) -> std::io::Result<Self> {
        Self::install(path, None).map_err(|failed| failed.error)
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
