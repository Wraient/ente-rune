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
