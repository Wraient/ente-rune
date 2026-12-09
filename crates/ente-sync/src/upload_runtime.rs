//! Runtime bridge for the upload runner: `Spawn` over this crate's tokio blocking pool and
//! an `AnswerSink` over a channel plus the host waker (design slice 2b/4b seam).
//!
//! `TokioSpawn` hands each `Work` to `spawn_blocking` exactly once; the work answers through
//! the sink, never by returning through the join handle. `ChannelSink::complete` enqueues
//! before waking, so a pump that drains the channel after a wake always finds the answer.
use ente_upload::{Answer, AnswerSink, Spawn, Work, WorkProgress};
use std::sync::{Arc, mpsc};

/// One message from a worker back to whoever pumps [`ente_upload::Runner::handle`].
pub enum SinkMsg {
    Answer(Box<Answer>),
    Progress(WorkProgress),
}

/// Receives [`SinkMsg`]s; the host pump feeds them to the runner as `Input`.
pub type SinkReceiver = mpsc::Receiver<SinkMsg>;

pub struct ChannelSink {
    tx: mpsc::Sender<SinkMsg>,
    waker: Arc<dyn Fn() + Send + Sync>,
}

impl ChannelSink {
    pub fn new(tx: mpsc::Sender<SinkMsg>, waker: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { tx, waker }
    }
}

impl AnswerSink for ChannelSink {
    fn complete(&self, answer: Answer) {
        let _ = self.tx.send(SinkMsg::Answer(Box::new(answer)));
        (self.waker)();
    }

    fn progress(&self, progress: WorkProgress) {
        let _ = self.tx.send(SinkMsg::Progress(progress));
        (self.waker)();
    }

    fn wake(&self) {
        (self.waker)();
    }
}

/// Creates a sink/receiver pair feeding one host pump.
pub fn channel_sink(waker: Arc<dyn Fn() + Send + Sync>) -> (ChannelSink, SinkReceiver) {
    let (tx, rx) = mpsc::channel();
    (ChannelSink::new(tx, waker), rx)
}

pub struct TokioSpawn {
    handle: tokio::runtime::Handle,
}

impl TokioSpawn {
    pub fn new(handle: tokio::runtime::Handle) -> Self {
        Self { handle }
    }

    /// The current thread's runtime handle; call only inside the engine runtime.
    pub fn current() -> Self {
        Self {
            handle: tokio::runtime::Handle::current(),
        }
    }
}

impl Spawn for TokioSpawn {
    fn spawn(&self, work: Work) {
        self.handle.spawn_blocking(move || work.run());
    }
}

/// Dedicated upload worker pool: a fixed number of owned threads, independent of
/// the engine runtime's blocking pool and of the auth/viewer semaphores, so PUT
/// saturation can never delay viewer or auth work (design #140 #2). The queue is
/// unbounded in the channel but bounded in practice by the runner's admission
/// (`MAX_JOBS` descriptors, one in-flight work each); `spawn` never blocks the
/// engine thread. [`close`](Self::close) stops accepting work; workers drain the
/// queue and exit, detached — a blocked send must not hang engine teardown.
pub struct UploadPool {
    tx: std::sync::Mutex<Option<mpsc::Sender<Work>>>,
}

impl UploadPool {
    pub fn new(workers: usize) -> Self {
        let (tx, rx) = mpsc::channel::<Work>();
        let rx = Arc::new(std::sync::Mutex::new(rx));
        for index in 0..workers.max(1) {
            let rx = Arc::clone(&rx);
            let _ = std::thread::Builder::new()
                .name(format!("ente-upload-{index}"))
                .spawn(move || {
                    loop {
                        // The receiver lock is held across `recv`: with two workers the
                        // waiter owns the channel, the other waits on the mutex.
                        let work = rx.lock().unwrap_or_else(std::sync::PoisonError::into_inner).recv();
                        match work {
                            Ok(work) => work.run(),
                            Err(_) => break,
                        }
                    }
                });
        }
        Self {
            tx: std::sync::Mutex::new(Some(tx)),
        }
    }

    /// Stops accepting work and drops the queue sender; workers exit once the
    /// queue is drained and any in-flight work answers.
    pub fn close(&self) {
        let _ = self.tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    }
}

impl Spawn for UploadPool {
    fn spawn(&self, work: Work) {
        let tx = self.tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(tx) = tx.as_ref() {
            let _ = tx.send(work);
        }
    }
}
