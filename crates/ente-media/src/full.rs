//! Dedicated, byte-reserved full-image lane. See `docs/design/viewer.md`.
use crate::{DecodeError, Rgba, Wake};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, mpsc},
};

pub const MAX_FULL_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FullTicket {
    pub generation: u64,
    pub attempt: u64,
    pub file_id: i64,
}
#[derive(Clone, Debug)]
pub enum FullSource {
    Path(PathBuf),
    Synthetic { seed: u64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullBusy {
    Busy,
    Wedged,
    Closed,
}
#[derive(Debug)]
pub enum FullError {
    Decode(DecodeError),
    Io(std::io::Error),
    Worker,
}

impl From<DecodeError> for FullError {
    fn from(error: DecodeError) -> Self {
        Self::Decode(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneState {
    Ready,
    Running { ticket: FullTicket, bytes: usize },
    Wedged { ticket: FullTicket, bytes: usize },
    Handoff { ticket: FullTicket, bytes: usize },
    Closing { ticket: FullTicket, bytes: usize },
    Closed,
}
enum LaneEvent {
    Submit { ticket: FullTicket, bytes: usize },
    Retire(FullTicket),
    Complete(FullTicket),
    Begin(FullTicket),
    Release(FullTicket),
    Close,
}
#[derive(PartialEq, Eq)]
enum LaneEffect {
    Start,
    Deliver,
    Wake,
    Refuse(FullBusy),
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn step(state: &mut LaneState, event: LaneEvent) -> Vec<LaneEffect> {
    use LaneEffect as Fx;
    use LaneEvent as Ev;
    use LaneState as St;
    match (*state, event) {
        (St::Ready, Ev::Submit { ticket, bytes }) => {
            *state = St::Running { ticket, bytes };
            vec![Fx::Start]
        }
        (St::Running { .. } | St::Handoff { .. }, Ev::Submit { .. }) => vec![Fx::Refuse(FullBusy::Busy)],
        (St::Wedged { .. }, Ev::Submit { .. }) => vec![Fx::Refuse(FullBusy::Wedged)],
        (St::Closed | St::Closing { .. }, Ev::Submit { .. }) => vec![Fx::Refuse(FullBusy::Closed)],
        (St::Running { ticket, bytes }, Ev::Retire(t)) => {
            if ticket == t {
                *state = St::Wedged { ticket, bytes };
            }
            vec![]
        }
        (St::Running { ticket, .. }, Ev::Begin(t)) => {
            if ticket == t {
                vec![Fx::Start]
            } else {
                vec![]
            }
        }
        (St::Ready | St::Wedged { .. } | St::Handoff { .. } | St::Closing { .. } | St::Closed, Ev::Begin(_)) => vec![],
        (St::Running { ticket, bytes }, Ev::Complete(t)) => {
            if ticket == t {
                *state = St::Handoff { ticket, bytes };
                vec![Fx::Deliver]
            } else {
                vec![]
            }
        }
        (St::Handoff { ticket, .. } | St::Wedged { ticket, .. }, Ev::Release(t)) => {
            if ticket == t {
                *state = St::Ready;
                vec![Fx::Wake]
            } else {
                vec![]
            }
        }
        (St::Closing { ticket, .. }, Ev::Release(t)) => {
            if ticket == t {
                *state = St::Closed;
                vec![Fx::Wake]
            } else {
                vec![]
            }
        }
        (St::Ready | St::Closed, Ev::Close) => {
            *state = St::Closed;
            vec![]
        }
        (
            St::Running { ticket, bytes }
            | St::Wedged { ticket, bytes }
            | St::Handoff { ticket, bytes }
            | St::Closing { ticket, bytes },
            Ev::Close,
        ) => {
            *state = St::Closing { ticket, bytes };
            vec![]
        }
        (St::Ready | St::Wedged { .. } | St::Handoff { .. } | St::Closing { .. } | St::Closed, Ev::Retire(_))
        | (St::Ready | St::Wedged { .. } | St::Handoff { .. } | St::Closing { .. } | St::Closed, Ev::Complete(_))
        | (St::Ready | St::Running { .. } | St::Closed, Ev::Release(_)) => vec![],
    }
}
struct Shared {
    state: Mutex<LaneState>,
    wake: Wake,
    #[cfg(test)]
    after_answer: Mutex<Option<(FullTicket, mpsc::Sender<()>)>>,
    #[cfg(test)]
    pixel_drops: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    during: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}
impl Shared {
    fn transition(&self, event: LaneEvent) -> Vec<LaneEffect> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        #[cfg(test)]
        if matches!(event, LaneEvent::Complete(_))
            && let Some((entered, release)) = self.during.lock().unwrap().take()
        {
            entered.send(()).unwrap();
            release.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        }
        step(&mut state, event)
    }
    fn release(&self, ticket: FullTicket) {
        if self.transition(LaneEvent::Release(ticket)).contains(&LaneEffect::Wake) {
            let _ = isolate(|| (self.wake)());
        }
    }
}

// Field order is deliberate: the actual Vec drops before the test observer.
#[derive(Debug)]
struct PixelBuffer {
    rgba: Rgba,
    #[cfg(test)]
    _probe: DropProbe,
}
#[cfg(test)]
#[derive(Debug)]
struct DropProbe(Arc<std::sync::atomic::AtomicUsize>);
#[cfg(test)]
impl Drop for DropProbe {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Move-only lease; the lane remains occupied through the answer queue. Transfer
/// into the viewer's accounted cache with `into_rgba`, or drop to discard it.
#[derive(Debug)]
pub struct FullImage {
    rgba: Option<PixelBuffer>,
    ticket: FullTicket,
    shared: Arc<Shared>,
}
impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FullDecodeLane")
    }
}
impl FullImage {
    pub fn into_rgba(mut self) -> Rgba {
        // Always Some until this consuming transfer; Option only supports moving from Drop.
        self.rgba
            .take()
            .unwrap_or_else(|| unreachable!("image already transferred"))
            .rgba
    }
}
impl Drop for FullImage {
    fn drop(&mut self) {
        drop(self.rgba.take()); // free the buffer BEFORE admitting another allocation
        self.shared.release(self.ticket);
    }
}

/// A foreign closure (including a panic payload's Drop) cannot kill the lane.
fn isolate<T>(f: impl FnOnce() -> T) -> Result<T, ()> {
    // reason: admission, decoder, answer and wake callbacks are caller code.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(value) => Ok(value),
        Err(payload) => {
            // reason: even a malicious panic payload destructor stays inside the boundary.
            if let Err(nested) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(nested);
            }
            Err(())
        }
    }
}

type Answer = Box<dyn FnOnce(Result<FullImage, FullError>) + Send>;
fn discard_answer(answer: Answer, shared: &Shared, ticket: FullTicket) {
    // A closure's captures can panic even when the closure is never invoked.
    // Dispose before advertising capacity, and isolate each foreign owner alone.
    let _ = isolate(|| drop(answer));
    shared.release(ticket);
}
/// Unused callback ownership on refusal. The caller chooses where to dispose
/// captures; the lane never runs or drops them on this submission path.
pub struct FullRefused {
    pub reason: FullBusy,
    pub answer: Answer,
    pub allowed: Box<dyn FnOnce() -> bool + Send>,
}
struct Work {
    ticket: FullTicket,
    source: FullSource,
    bytes: usize,
    answer: Answer,
    allowed: Box<dyn FnOnce() -> bool + Send>,
}
/// One dedicated thread, one admission permit, no unbounded queue. A retired
/// running worker retains its byte reservation until its buffer is dropped.
pub struct FullDecodeLane {
    shared: Arc<Shared>,
    sender: mpsc::SyncSender<Work>,
}
impl FullDecodeLane {
    pub fn new(wake: Wake) -> std::io::Result<Self> {
        Self::with_decoder(wake, decode_full)
    }
    /// Injected decoders must honor the issued byte cap. Production uses `decode_full`.
    pub fn with_decoder(
        wake: Wake,
        decoder: impl Fn(&FullSource, usize) -> Result<Rgba, FullError> + Send + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(LaneState::Ready),
            wake,
            #[cfg(test)]
            after_answer: Mutex::new(None),
            #[cfg(test)]
            pixel_drops: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(test)]
            during: Mutex::new(None),
        });
        let (sender, receiver) = mpsc::sync_channel::<Work>(1);
        let worker = shared.clone();
        std::thread::Builder::new().name("ente-full-decode".into()).spawn(move || {
            for job in receiver {
                if !matches!(*worker.state.lock().unwrap_or_else(PoisonError::into_inner), LaneState::Running { ticket, .. } if ticket == job.ticket) {
                    let _ = isolate(|| drop(job.allowed));
                    discard_answer(job.answer, &worker, job.ticket);
                    continue;
                }
                let result = match isolate(job.allowed) {
                    Ok(false) => { worker.transition(LaneEvent::Retire(job.ticket)); discard_answer(job.answer, &worker, job.ticket); continue; }
                    Ok(true) => {
                        if !worker.transition(LaneEvent::Begin(job.ticket)).contains(&LaneEffect::Start) { discard_answer(job.answer, &worker, job.ticket); continue; }
                        isolate(|| decoder(&job.source, job.bytes)).unwrap_or(Err(FullError::Worker))
                    }
                    Err(()) => Err(FullError::Worker),
                };
                let deliver = worker.transition(LaneEvent::Complete(job.ticket)).contains(&LaneEffect::Deliver);
                if deliver {
                    let result = result.map(|rgba| FullImage { rgba: Some(PixelBuffer { rgba, #[cfg(test)] _probe: DropProbe(worker.pixel_drops.clone()) }), ticket: job.ticket, shared: worker.clone() });
                    if result.is_err() { worker.release(job.ticket); }
                    let _ = isolate(|| (job.answer)(result));
                    #[cfg(test)]
                    {
                        let signal = {
                            let mut hook = worker.after_answer.lock().unwrap();
                            if hook.as_ref().is_some_and(|(ticket, _)| *ticket == job.ticket) { hook.take().map(|(_, sender)| sender) } else { None }
                        };
                        if let Some(signal) = signal { signal.send(()).unwrap(); }
                    }
                } else {
                    let _ = isolate(|| drop(result));
                    discard_answer(job.answer, &worker, job.ticket);
                }
            }
        })?;
        Ok(Self { shared, sender })
    }
    pub fn state(&self) -> LaneState {
        *self.shared.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn retire(&self, ticket: FullTicket) {
        self.shared.transition(LaneEvent::Retire(ticket));
    }
    /// `allowed` rechecks the caller's deadline on the worker. It and `answer`
    /// must be nonblocking. Panics are contained outside the lane lock; a callback
    /// that keeps an image before panicking still owns its reservation.
    pub fn submit(
        &self,
        ticket: FullTicket,
        source: FullSource,
        bytes: usize,
        answer: Answer,
        allowed: Box<dyn FnOnce() -> bool + Send>,
    ) -> Result<(), FullBusy> {
        self.submit_returning(ticket, source, bytes, answer, allowed)
            .map_err(|refused| {
                let reason = refused.reason;
                let _ = isolate(|| drop(refused.answer));
                let _ = isolate(|| drop(refused.allowed));
                reason
            })
    }
    /// Like `submit`, returning unused captures on refusal without dropping them.
    pub fn submit_returning(
        &self,
        ticket: FullTicket,
        source: FullSource,
        bytes: usize,
        answer: Answer,
        allowed: Box<dyn FnOnce() -> bool + Send>,
    ) -> Result<(), FullRefused> {
        let effects = self.shared.transition(LaneEvent::Submit {
            ticket,
            bytes: bytes.min(MAX_FULL_BYTES),
        });
        if let Some(LaneEffect::Refuse(why)) = effects.first() {
            return Err(FullRefused {
                reason: *why,
                answer,
                allowed,
            });
        }
        if let Err(refused) = self.sender.try_send(Work {
            ticket,
            source,
            bytes: bytes.min(MAX_FULL_BYTES),
            answer,
            allowed,
        }) {
            let job = match refused {
                mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job) => job,
            };
            self.shared.transition(LaneEvent::Close);
            self.shared.release(ticket);
            return Err(FullRefused {
                reason: FullBusy::Closed,
                answer: job.answer,
                allowed: job.allowed,
            });
        }
        Ok(())
    }
}
impl Drop for FullDecodeLane {
    fn drop(&mut self) {
        self.shared.transition(LaneEvent::Close);
    }
}

#[path = "full_decode.rs"]
mod codec;
pub use codec::decode_full;
#[cfg(test)]
use codec::{CappedInput, decode_input, orient};

#[cfg(test)]
#[path = "full_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "full_codec_tests.rs"]
mod codec_tests;

#[cfg(test)]
#[path = "full_review_tests.rs"]
mod review_tests;

#[cfg(test)]
#[path = "full_webp_tests.rs"]
mod webp_tests;
