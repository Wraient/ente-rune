//! Headless effect runner on the existing engine runtime. The feature adapter
//! maps these types to ViewerEffect/ViewerEvent; this tier never imports Rune.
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
    sync::{Notify, oneshot, watch},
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
    fn fetch(&self, fence: Arc<Fence>, progress: watch::Sender<FetchProgress>) -> FetchFuture;
}
struct Backend {
    session: Arc<Client>,
    store: Arc<Mutex<ente_store::Store>>,
    cache: PathBuf,
    owner: String,
}
impl FetchBackend for Backend {
    fn fetch(&self, fence: Arc<Fence>, progress: watch::Sender<FetchProgress>) -> FetchFuture {
        let (session, store, cache, owner) = (
            self.session.clone(),
            self.store.clone(),
            self.cache.clone(),
            self.owner.clone(),
        );
        Box::pin(async move {
            let (cancel, cancelled) = oneshot::channel::<()>();
            let handle = tokio::runtime::Handle::current();
            let task = tokio::task::spawn_blocking(move || {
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
                        result = crate::viewer_fetch::fetch(session, store, cache, fence.ticket, progress) => result,
                    }
                })
            });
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

pub(crate) struct ViewerRunner {
    events: Events,
    clock: Arc<dyn Clock>,
    lane: Arc<FullDecodeLane>,
    available: Arc<Notify>,
    fetch: Option<Job>,
    decode: Option<Job>,
    timer: Arc<Mutex<TimerState>>,
    timer_task: Option<JoinHandle<()>>,
    admission: AdmissionState,
}
impl ViewerRunner {
    pub fn new(events: Events, clock: Arc<dyn Clock>) -> std::io::Result<Self> {
        crate::viewer_execution::start_cleanup()?;
        // Process-wide ownership: an engine restart must not replace a hung lane
        // while its old allocation remains live. The idle thread waits on recv.
        static LANE: std::sync::OnceLock<(Arc<FullDecodeLane>, Arc<Notify>)> = std::sync::OnceLock::new();
        let (lane, available) = if let Some(shared) = LANE.get() {
            shared.clone()
        } else {
            let available = Arc::new(Notify::new());
            let wake = available.clone();
            let lane = Arc::new(FullDecodeLane::new(Arc::new(move || wake.notify_waiters()))?);
            LANE.get_or_init(|| (lane, available)).clone()
        };
        Ok(Self {
            events,
            clock,
            lane,
            available,
            fetch: None,
            decode: None,
            timer: Arc::new(Mutex::new(TimerState::Idle)),
            timer_task: None,
            admission: AdmissionState::Current {
                minimum: 0,
                fetch: crate::auth_admission::AdmissionState::Initial,
                decode: crate::auth_admission::AdmissionState::Initial,
            },
        })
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
        let backend = session.map(|session| {
            let owner = crate::replica_owner(endpoint, session.user_id);
            Arc::new(Backend {
                session,
                store,
                cache,
                owner,
            }) as Arc<dyn FetchBackend>
        });
        self.execute(command, backend, generation);
    }
    fn execute(&mut self, command: ViewerCommand, backend: Option<Arc<dyn FetchBackend>>, generation: u64) {
        match command {
            ViewerCommand::Fetch { ticket, deadline } => {
                let fence = self.fence(ticket, deadline);
                if ticket.generation != generation
                    || !admission_step(&mut self.admission, AdmissionEvent::Fetch(ticket))
                {
                    fence.complete(ViewerAnswer::Failed(ViewerFailure::Permanent));
                    return;
                }
                if let Some(job) = self.fetch.take() {
                    job.retire();
                }
                let task = tokio::spawn(fetch(fence.clone(), backend, self.clock.clone(), self.events.clone()));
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
                    fence.complete(ViewerAnswer::Failed(ViewerFailure::Permanent));
                    return;
                }
                self.retire_decode();
                let task = tokio::spawn(decode(
                    fence.clone(),
                    source,
                    max_bytes,
                    self.lane.clone(),
                    self.available.clone(),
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
                self.timer_event(TimerEvent::Arm { timer, deadline });
                let (state, clock, events) = (self.timer.clone(), self.clock.clone(), self.events.clone());
                self.timer_task = Some(tokio::spawn(async move {
                    clock.sleep_until(deadline).await;
                    let now = clock.now();
                    let effects = timer_step(&mut lock(&state), TimerEvent::Fire { timer, now });
                    if effects.iter().any(|e| matches!(e, TimerEffect::Fire)) {
                        events.push(Event::ViewerWake { timer, now });
                    }
                }));
            }
            ViewerCommand::CancelWake { timer } => self.timer_event(TimerEvent::Cancel(timer)),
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
        if let Some(job) = self.decode.take() {
            self.lane.retire(job.fence.ticket);
            job.retire();
        }
    }
    pub fn close(&mut self) {
        if let Some(job) = self.fetch.take() {
            job.retire();
        }
        self.retire_decode();
        self.timer_event(TimerEvent::Close);
    }
}
impl Drop for ViewerRunner {
    fn drop(&mut self) {
        self.close();
    }
}

async fn fetch(fence: Arc<Fence>, backend: Option<Arc<dyn FetchBackend>>, clock: Arc<dyn Clock>, events: Events) {
    if !fence.begin() {
        return;
    }
    let Some(backend) = backend else {
        fence.complete(ViewerAnswer::Failed(ViewerFailure::Permanent));
        return;
    };
    let (progress, mut changed) = watch::channel(FetchProgress::Preparing);
    let result = std::panic::AssertUnwindSafe(async { backend.fetch(fence.clone(), progress).await }).catch_unwind();
    let result = std::pin::pin!(result);
    let deadline = clock.sleep_until(fence.deadline);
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
                fence.complete(match result { Ok(Ok(file)) => ViewerAnswer::Fetched(file), Ok(Err(error)) => ViewerAnswer::Failed(error), Err(_) => ViewerAnswer::Failed(ViewerFailure::Transient) });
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
    let deadline = clock.sleep_until(fence.deadline);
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
#[path = "viewer_tests.rs"]
mod tests;
