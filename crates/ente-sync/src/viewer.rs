//! Headless effect runner on the existing engine runtime. The feature adapter
//! maps these types to ViewerEffect/ViewerEvent; this tier never imports Rune.
pub use crate::viewer_execution::PlaintextReservation;
use crate::{Clock, Event, Events, lock, session::Client, viewer_execution::Fence};
use crate::{FetchProgress, FetchedFile, ViewerAnswer, ViewerFailure, ViewerTicket};
use ente_media::full::{FullBusy, FullDecodeLane, FullSource};
use futures_util::FutureExt;
use std::{
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::{
    sync::{Notify, Semaphore, TryAcquireError, oneshot, watch},
    task::JoinHandle,
    time::Instant,
};

pub enum DecodeSource {
    Fetched(FetchedFile),
    Synthetic { seed: u64 },
}
pub enum ViewerCommand {
    Fetch {
        ticket: ViewerTicket,
        deadline: Instant,
        /// Admission's owned plaintext slot, installed as the live lease or
        /// released when this fetch exits without a file (`Engine::send` sets it).
        reservation: Option<PlaintextReservation>,
    },
    CancelFetch {
        attempt: u64,
    },
    Decode {
        ticket: ViewerTicket,
        deadline: Instant,
        max_bytes: usize,
        source: DecodeSource,
    },
    DecodeGeneration(u64),
    WakeAt {
        deadline: Instant,
        timer: u64,
    },
    CancelWake {
        timer: u64,
    },
    Close,
}
type FetchFuture = Pin<Box<dyn Future<Output = Result<FetchedFile, ViewerFailure>> + Send>>;
pub(crate) trait FetchBackend: Send + Sync {
    fn fetch(
        &self,
        fence: Arc<Fence>,
        progress: watch::Sender<FetchProgress>,
        reservation: Option<PlaintextReservation>,
    ) -> FetchFuture;
    /// Publish-point replica check. Fakes bypass the store and stay visible;
    /// the real backend re-reads the replica, so a hide committed before this
    /// check is rejected instead of published. A hide committing between the
    /// check and completion can still publish, the legacy publish paths' window.
    /// Store errors stay retryable. Runs on the engine thread like those paths,
    /// with no await between the check and publication.
    fn visible(&self, _file_id: i64) -> Result<bool, ViewerFailure> {
        Ok(true)
    }
}
struct Backend {
    session: Arc<Client>,
    store: Arc<Mutex<ente_store::Store>>,
    cache: PathBuf,
    owner: String,
    gate: Arc<Semaphore>,
    limit: u64,
}
impl FetchBackend for Backend {
    fn visible(&self, file_id: i64) -> Result<bool, ViewerFailure> {
        lock(&self.store)
            .is_viewable(file_id)
            .map_err(|_| ViewerFailure::Transient)
    }
    fn fetch(
        &self,
        fence: Arc<Fence>,
        progress: watch::Sender<FetchProgress>,
        reservation: Option<PlaintextReservation>,
    ) -> FetchFuture {
        let (session, store, cache, owner) = (
            self.session.clone(),
            self.store.clone(),
            self.cache.clone(),
            self.owner.clone(),
        );
        let gate = self.gate.clone();
        let limit = self.limit;
        Box::pin(async move {
            let permit = match gate.clone().try_acquire_owned() {
                Ok(permit) => permit,
                Err(TryAcquireError::NoPermits) => {
                    #[cfg(test)]
                    fence.fetch_waiting.notify_one();
                    gate.acquire_owned().await.map_err(|_| ViewerFailure::Transient)?
                }
                Err(TryAcquireError::Closed) => return Err(ViewerFailure::Transient),
            };
            let (cancel, cancelled) = oneshot::channel::<()>();
            let handle = tokio::runtime::Handle::current();
            #[cfg(test)]
            let fence_for_queue = fence.fetch_queued.clone();
            let task = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                // The reservation stays owned by this closure: a retired
                // supervisor aborts its future, not this started blocking work,
                // so a file it is about to create remains charged to the bound.
                if !fence.begin() {
                    return Err(ViewerFailure::Deadline);
                }
                let Ok(cache) = crate::owner_cache(&cache, &owner) else {
                    return Err(ViewerFailure::Transient);
                };
                handle.block_on(async move {
                    tokio::select! {
                        biased;
                        _ = cancelled => Err(ViewerFailure::Transient),
                        result = crate::viewer_fetch::fetch(session, store, cache, fence.ticket, progress, limit, reservation) => result,
                    }
                })
            });
            #[cfg(test)]
            fence_for_queue.notify_one();
            // Retiring/aborting this future drops cancel, cooperatively dropping
            // the network future on the blocking worker, including its file lease.
            let result = task.await.unwrap_or(Err(ViewerFailure::Transient));
            drop(cancel);
            result
        })
    }
}
struct Job {
    fence: Arc<Fence>,
    task: JoinHandle<()>,
}
impl Job {
    fn retire(self) {
        self.fence.retire();
        self.task.abort();
    }
}
#[derive(Clone, Copy)]
enum TimerState {
    Idle,
    Armed { timer: u64, deadline: Instant },
}
enum TimerEvent {
    Arm { timer: u64, deadline: Instant },
    Cancel(u64),
    Fire { timer: u64, now: Instant },
    Close,
}
enum TimerEffect {
    Cancel,
    Fire,
}
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn timer_step(state: &mut TimerState, event: TimerEvent) -> Vec<TimerEffect> {
    match (*state, event) {
        (TimerState::Idle | TimerState::Armed { .. }, TimerEvent::Arm { timer, deadline }) => {
            *state = TimerState::Armed { timer, deadline };
            vec![TimerEffect::Cancel]
        }
        (TimerState::Armed { timer, .. }, TimerEvent::Cancel(id)) => {
            if timer == id {
                *state = TimerState::Idle;
                vec![TimerEffect::Cancel]
            } else {
                vec![]
            }
        }
        (TimerState::Armed { timer, deadline }, TimerEvent::Fire { timer: id, now }) => {
            if timer == id && now >= deadline {
                *state = TimerState::Idle;
                vec![TimerEffect::Fire]
            } else {
                vec![]
            }
        }
        (TimerState::Idle | TimerState::Armed { .. }, TimerEvent::Close) => {
            *state = TimerState::Idle;
            vec![TimerEffect::Cancel]
        }
        (TimerState::Idle, TimerEvent::Cancel(_) | TimerEvent::Fire { .. }) => vec![],
    }
}

enum AdmissionState {
    Current {
        minimum: u64,
        fetch: crate::auth_admission::AdmissionState,
        decode: crate::auth_admission::AdmissionState,
    },
}
#[derive(Clone, Copy)]
enum AdmissionEvent {
    Fetch(ViewerTicket),
    Decode(ViewerTicket),
    Generation(u64),
}
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn admission_step(state: &mut AdmissionState, event: AdmissionEvent) -> bool {
    let AdmissionState::Current { minimum, fetch, decode } = state;
    let (ticket, admission) = match event {
        AdmissionEvent::Fetch(t) => (t, fetch),
        AdmissionEvent::Decode(t) => (t, decode),
        AdmissionEvent::Generation(g) => {
            // One floor shared by fetch and decode admission; DecodeGeneration
            // raises both. Safe because viewer `reconcile.rs` allocates the
            // attempt and pushes its Fetch/Decode effect in one batch.
            *minimum = (*minimum).max(g);
            return true;
        }
    };
    ticket.attempt >= *minimum
        && ticket.attempt != 0
        && crate::auth_admission::step(
            admission,
            crate::auth_admission::AdmissionEvent::Request(crate::AuthTicket {
                generation: ticket.generation,
                attempt: ticket.attempt,
            }),
        )
        .iter()
        .any(|e| matches!(e, crate::auth_admission::AdmissionEffect::Proceed))
}

enum DecoderState {
    Available {
        lane: Arc<FullDecodeLane>,
        available: Arc<Notify>,
    },
    Unavailable,
}
pub(crate) struct ViewerRunner {
    events: Events,
    clock: Arc<dyn Clock>,
    decoder: DecoderState,
    fetch_blocking: Arc<Semaphore>,
    #[cfg(test)]
    pub(crate) fetch_limit: u64,
    fetch: Option<Job>,
    decode: Option<Job>,
    timer: Arc<Mutex<TimerState>>,
    timer_task: Option<JoinHandle<()>>,
    admission: AdmissionState,
}
impl ViewerRunner {
    pub fn new(events: Events, clock: Arc<dyn Clock>) -> Self {
        Self::with_lane(events, clock, FullDecodeLane::new)
    }
    pub(crate) fn with_lane(
        events: Events,
        clock: Arc<dyn Clock>,
        create: impl FnOnce(ente_media::Wake) -> std::io::Result<FullDecodeLane>,
    ) -> Self {
        let decoder = Self::shared_lane(create).map_or(DecoderState::Unavailable, |(lane, available)| {
            DecoderState::Available { lane, available }
        });
        Self {
            events,
            clock,
            decoder,
            fetch_blocking: Arc::new(Semaphore::new(1)),
            #[cfg(test)]
            fetch_limit: crate::viewer_fetch::MAX_FETCH_BYTES,
            fetch: None,
            decode: None,
            timer: Arc::new(Mutex::new(TimerState::Idle)),
            timer_task: None,
            admission: AdmissionState::Current {
                minimum: 0,
                fetch: crate::auth_admission::AdmissionState::Initial,
                decode: crate::auth_admission::AdmissionState::Initial,
            },
        }
    }
    fn shared_lane(
        create: impl FnOnce(ente_media::Wake) -> std::io::Result<FullDecodeLane>,
    ) -> std::io::Result<(Arc<FullDecodeLane>, Arc<Notify>)> {
        crate::viewer_execution::start_cleanup()?;
        // Process-wide ownership: an engine restart must not replace a hung lane
        // while its old allocation remains live. The idle thread waits on recv.
        static LANE: std::sync::OnceLock<(Arc<FullDecodeLane>, Arc<Notify>)> = std::sync::OnceLock::new();
        let (lane, available) = if let Some(shared) = LANE.get() {
            shared.clone()
        } else {
            let available = Arc::new(Notify::new());
            let wake = available.clone();
            let lane = Arc::new(create(Arc::new(move || wake.notify_waiters()))?);
            LANE.get_or_init(|| (lane, available)).clone()
        };
        Ok((lane, available))
    }
    #[cfg(test)]
    fn lane(&self) -> &Arc<FullDecodeLane> {
        let DecoderState::Available { lane, .. } = &self.decoder else {
            panic!("viewer unavailable")
        };
        lane
    }
    #[cfg(test)]
    fn available(&self) -> &Arc<Notify> {
        let DecoderState::Available { available, .. } = &self.decoder else {
            panic!("viewer unavailable")
        };
        available
    }
    fn fence(&self, ticket: ViewerTicket, deadline: Instant) -> Arc<Fence> {
        let queue = Arc::downgrade(&self.events.queue);
        let waker = Arc::downgrade(&self.events.waker);
        let drained = Arc::downgrade(&self.events.drained);
        Fence::new(
            ticket,
            deadline,
            self.clock.clone(),
            Arc::new(move |reply| {
                if let (Some(queue), Some(waker), Some(drained)) = (queue.upgrade(), waker.upgrade(), drained.upgrade())
                {
                    Events { queue, waker, drained }.push(Event::Viewer(reply));
                }
            }),
        )
    }

    pub fn command(
        &mut self,
        command: ViewerCommand,
        session: Option<Arc<Client>>,
        store: Arc<Mutex<ente_store::Store>>,
        cache: PathBuf,
        endpoint: &str,
        generation: u64,
    ) {
        #[cfg(not(test))]
        let limit = crate::viewer_fetch::MAX_FETCH_BYTES;
        #[cfg(test)]
        let limit = self.fetch_limit;
        let backend = session.map(|session| {
            let owner = crate::replica_owner(endpoint, session.user_id);
            Arc::new(Backend {
                session,
                store,
                cache,
                owner,
                gate: self.fetch_blocking.clone(),
                limit,
            }) as Arc<dyn FetchBackend>
        });
        self.execute(command, backend, generation);
    }
    fn execute(&mut self, command: ViewerCommand, backend: Option<Arc<dyn FetchBackend>>, generation: u64) {
        match command {
            ViewerCommand::Fetch {
                ticket,
                deadline,
                reservation,
            } => {
                let fence = self.fence(ticket, deadline);
                if ticket.generation != generation
                    || !admission_step(&mut self.admission, AdmissionEvent::Fetch(ticket))
                {
                    if ticket.generation == generation
                        && self
                            .fetch
                            .as_ref()
                            .is_some_and(|j| j.fence.ticket == ticket && j.fence.live())
                    {
                        return;
                    }
                    fence.complete(ViewerAnswer::Failed(ViewerFailure::Permanent));
                    return;
                }
                if matches!(self.decoder, DecoderState::Unavailable) {
                    // The first reply's fence stays in its job slot until delivery
                    // or retirement, so an exact replay of this live ticket stays
                    // silent instead of queueing a second terminal answer.
                    if let Some(job) = self.fetch.take() {
                        job.retire();
                    }
                    fence.complete(ViewerAnswer::Failed(ViewerFailure::Unavailable));
                    self.fetch = Some(Job {
                        fence,
                        task: tokio::spawn(async {}),
                    });
                    return;
                }
                if let Some(job) = self.fetch.take() {
                    job.retire();
                }
                // The documented preparing phase: the signed-URL request can
                // stall before any byte progress, so admission publishes it.
                // Later phases coalesce-replace this per ticket in the queue.
                self.events.push(Event::ViewerProgress {
                    ticket,
                    progress: FetchProgress::Preparing,
                });
                let task = tokio::spawn(fetch(
                    fence.clone(),
                    backend,
                    self.clock.clone(),
                    self.events.clone(),
                    reservation,
                ));
                self.fetch = Some(Job { fence, task });
            }
            ViewerCommand::CancelFetch { attempt } => {
                if self.fetch.as_ref().is_some_and(|j| j.fence.ticket.attempt == attempt)
                    && let Some(job) = self.fetch.take()
                {
                    job.retire();
                }
            }
            ViewerCommand::Decode {
                ticket,
                deadline,
                max_bytes,
                source,
            } => {
                let fence = self.fence(ticket, deadline);
                if ticket.generation != generation
                    || !admission_step(&mut self.admission, AdmissionEvent::Decode(ticket))
                {
                    if ticket.generation == generation
                        && self
                            .decode
                            .as_ref()
                            .is_some_and(|j| j.fence.ticket == ticket && j.fence.live())
                    {
                        return;
                    }
                    fence.complete(ViewerAnswer::Failed(ViewerFailure::Permanent));
                    return;
                }
                self.retire_decode();
                let DecoderState::Available { lane, available } = &self.decoder else {
                    // Same liveness slot as above: the undelivered refusal owns
                    // this ticket until take or retirement.
                    fence.complete(ViewerAnswer::Failed(ViewerFailure::Unavailable));
                    self.decode = Some(Job {
                        fence,
                        task: tokio::spawn(async {}),
                    });
                    return;
                };
                let task = tokio::spawn(decode(
                    fence.clone(),
                    source,
                    max_bytes,
                    lane.clone(),
                    available.clone(),
                    self.clock.clone(),
                ));
                self.decode = Some(Job { fence, task });
            }
            ViewerCommand::DecodeGeneration(generation) => {
                admission_step(&mut self.admission, AdmissionEvent::Generation(generation));
                if self
                    .decode
                    .as_ref()
                    .is_some_and(|j| j.fence.ticket.attempt < generation)
                {
                    self.retire_decode();
                }
            }
            ViewerCommand::WakeAt { deadline, timer } => {
                // A queued wake for this id belongs to a superseded arm; the new
                // arm owns the id from here on.
                self.events.drop_viewer_wakes(Some(timer));
                self.timer_event(TimerEvent::Arm { timer, deadline });
                let (state, clock, events) = (self.timer.clone(), self.clock.clone(), self.events.clone());
                self.timer_task = Some(tokio::spawn(async move {
                    loop {
                        clock.sleep_until(deadline).await;
                        let now = clock.now();
                        let effects = timer_step(&mut lock(&state), TimerEvent::Fire { timer, now });
                        if effects.iter().any(|e| matches!(e, TimerEffect::Fire)) {
                            events.push(Event::ViewerWake { timer, now });
                            break;
                        }
                        // A clock may resolve early; the same armed timer still owns its due.
                        tokio::task::yield_now().await;
                    }
                }));
            }
            ViewerCommand::CancelWake { timer } => {
                self.events.drop_viewer_wakes(Some(timer));
                self.timer_event(TimerEvent::Cancel(timer));
            }
            ViewerCommand::Close => self.close(),
        }
    }
    fn timer_event(&mut self, event: TimerEvent) {
        for effect in timer_step(&mut lock(&self.timer), event) {
            if matches!(effect, TimerEffect::Cancel)
                && let Some(task) = self.timer_task.take()
            {
                task.abort();
            }
        }
    }
    fn retire_decode(&mut self) {
        // Fence first: a queued reply's consumer may call take() at any time.
        // Retiring the fence closes that window before the lane releases the
        // ticket, while a handoff completed before this point still delivers.
        if let Some(job) = self.decode.take() {
            job.fence.retire();
            if let DecoderState::Available { lane, .. } = &self.decoder {
                lane.retire(job.fence.ticket);
            }
            job.task.abort();
        }
    }
    pub fn close(&mut self) {
        if let Some(job) = self.fetch.take() {
            job.retire();
        }
        self.retire_decode();
        self.events.drop_viewer_wakes(None);
        self.timer_event(TimerEvent::Close);
    }
}
impl Drop for ViewerRunner {
    fn drop(&mut self) {
        self.close();
    }
}

/// Re-armed absolute-deadline wait. A clock may resolve `sleep_until` before
/// `clock.now()` reaches the deadline; waiting again (instead of expiring the
/// operation or dropping its watchdog) keeps fetch, decode and handoff armed
/// until the deadline truly passes. Yields between waits so the executor can
/// run the operation the wait guards.
async fn sleep_to(clock: &Arc<dyn Clock>, deadline: Instant) {
    loop {
        clock.sleep_until(deadline).await;
        if clock.now() >= deadline {
            return;
        }
        tokio::task::yield_now().await;
    }
}

async fn fetch(
    fence: Arc<Fence>,
    backend: Option<Arc<dyn FetchBackend>>,
    clock: Arc<dyn Clock>,
    events: Events,
    reservation: Option<PlaintextReservation>,
) {
    if !fence.begin() {
        return;
    }
    let Some(backend) = backend else {
        fence.complete(ViewerAnswer::Failed(ViewerFailure::Permanent));
        return;
    };
    let (progress, mut changed) = watch::channel(FetchProgress::Preparing);
    let result = std::panic::AssertUnwindSafe(async { backend.fetch(fence.clone(), progress, reservation).await })
        .catch_unwind();
    let result = std::pin::pin!(result);
    let deadline = sleep_to(&clock, fence.deadline);
    let mut deadline = std::pin::pin!(deadline);
    let mut result = result;
    loop {
        tokio::select! {
            biased;
            _ = fence.cancelled.notified() => return,
            () = &mut deadline => { fence.expire(); return; }
            result = &mut result => {
                if matches!(&result, Ok(Ok(_))) && fence.progress() {
                    let progress = *changed.borrow_and_update();
                    events.push(Event::ViewerProgress { ticket: fence.ticket, progress });
                }
                // Publish-point recheck on the engine thread, mirroring the
                // legacy thumbnail/full publish paths: sync hid or removed the
                // file after the blocking fetch returned. The store lock drops
                // inside `visible`, so this refuses a hide committed before the
                // query. No await separates the check from completion, but a
                // concurrent replica write between the query and `complete` can
                // still publish, the same window as the legacy publish paths.
                let answer = match result {
                    Ok(Ok(file)) => match backend.visible(fence.ticket.file_id) {
                        Ok(true) => ViewerAnswer::Fetched(file),
                        Ok(false) => ViewerAnswer::Failed(ViewerFailure::Permanent),
                        Err(error) => ViewerAnswer::Failed(error),
                    },
                    Ok(Err(error)) => ViewerAnswer::Failed(error),
                    Err(_) => ViewerAnswer::Failed(ViewerFailure::Transient),
                };
                fence.complete(answer);
                // Keep the deadline live while a successful answer awaits handoff.
                tokio::select! { _ = fence.cancelled.notified() => {}, () = &mut deadline => fence.expire() }
                return;
            }
            Ok(()) = changed.changed() => {
                let progress = *changed.borrow_and_update();
                if fence.progress() { events.push(Event::ViewerProgress { ticket: fence.ticket, progress }); }
            },
        }
    }
}
async fn decode(
    fence: Arc<Fence>,
    source: DecodeSource,
    bytes: usize,
    lane: Arc<FullDecodeLane>,
    available: Arc<Notify>,
    clock: Arc<dyn Clock>,
) {
    let deadline = sleep_to(&clock, fence.deadline);
    let mut deadline = std::pin::pin!(deadline);
    let (source, lease) = match source {
        DecodeSource::Fetched(file) => (FullSource::Path(file.path().into()), Some(file)),
        DecodeSource::Synthetic { seed } => (FullSource::Synthetic { seed }, None),
    };
    loop {
        if clock.now() >= fence.deadline {
            fence.expire();
            return;
        }
        let notified = available.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let (tx, rx) = oneshot::channel();
        let retained = lease.clone();
        let admission = fence.clone();
        let submission = lane.submit_returning(
            fence.ticket,
            source.clone(),
            bytes,
            Box::new(move |result| {
                drop(retained);
                let _ = tx.send(result);
            }),
            Box::new(move || admission.begin()),
        );
        // Refused captures belong to this supervisor: only a oneshot sender,
        // file lease (nonblocking cleanup enqueue), and fence Arc. No foreign
        // callback or file handle is destroyed on this runtime thread.
        let submission = submission.map_err(|refused| {
            let reason = refused.reason;
            drop(refused.answer);
            drop(refused.allowed);
            reason
        });
        match submission {
            Ok(()) => {
                tokio::select! {
                    biased;
                    _ = fence.cancelled.notified() => lane.retire(fence.ticket),
                    () = &mut deadline => { lane.retire(fence.ticket); fence.expire(); }
                    result = rx => {
                        fence.complete(match result { Ok(Ok(image)) => ViewerAnswer::Decoded(image), Ok(Err(error)) => ViewerAnswer::Failed(ViewerFailure::Decode(error)), Err(_) => ViewerAnswer::Failed(ViewerFailure::Transient) });
                        tokio::select! { _ = fence.cancelled.notified() => {}, () = &mut deadline => fence.expire() }
                    }
                }
                return;
            }
            Err(FullBusy::Busy) => {
                #[cfg(test)]
                fence.busy.notify_one();
                tokio::select! { _ = fence.cancelled.notified() => return, () = &mut deadline => { fence.expire(); return; }, () = notified => {} }
            }
            Err(error @ (FullBusy::Wedged | FullBusy::Closed)) => {
                fence.complete(ViewerAnswer::Failed(ViewerFailure::Decoder(error)));
                return;
            }
        }
    }
}

#[cfg(test)]
#[path = "viewer_mixed_ticket_tests.rs"]
mod mixed_ticket_tests;
#[cfg(test)]
#[path = "viewer_tests.rs"]
mod tests;
