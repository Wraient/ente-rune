//! Decode worker thread, thread-safe control handle and effect execution loop.

#[cfg(target_os = "linux")]
use crate::ffmpeg::Backend;
use crate::machine::{DecoderEffect, DecoderEvent, DecoderState, DrainOutcome, StepOutcome, step};
use crate::queue::{BoundedQueue, PushInterrupted, QueueReader, QueuedItem};
use crate::types::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

static LIVE_WORKERS: AtomicUsize = AtomicUsize::new(0);

type Mailbox = (VecDeque<DecoderEvent>, DecoderState, u64, bool);

struct WorkerSlot<'a>(&'a AtomicUsize, Option<Arc<Shared>>);
impl Drop for WorkerSlot<'_> {
    fn drop(&mut self) {
        if let Some(s) = self.1.take() {
            lock_unpoison(&s.mb).3 = true;
            s.obs.notify_all();
        }
        self.0.fetch_sub(1, Ordering::Release);
    }
}
fn acquire_slot(c: &AtomicUsize, cap: usize, notify: Option<Arc<Shared>>) -> Result<WorkerSlot<'_>, VideoError> {
    c.try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < cap).then_some(n + 1))
        .map(|_| WorkerSlot(c, notify))
        .map_err(|_| VideoError::corrupt("too many live video decode workers"))
}

pub(crate) enum StepData {
    More(Option<VideoFrame>, Option<AudioChunk>),
    Eof,
    Interrupted,
}

#[cfg(not(target_os = "linux"))]
struct Backend;
#[cfg(not(target_os = "linux"))]
impl Backend {
    fn open(_: Box<dyn MediaSource>, _: Arc<AtomicBool>) -> Result<(Self, MediaInfo), VideoError> {
        Err(VideoError::UnsupportedPlatform)
    }
    fn step_decode(&mut self, _: bool, _: &dyn Fn() -> bool) -> Result<StepData, VideoError> {
        Err(VideoError::UnsupportedPlatform)
    }
}

#[derive(Debug)]
struct Shared {
    mb: Mutex<Mailbox>,
    cv: Condvar,
    obs: Condvar,
    stop: Arc<AtomicBool>,
    pause: AtomicBool,
    vq: Arc<BoundedQueue<VideoFrame>>,
    aq: Arc<BoundedQueue<AudioChunk>>,
}

impl Shared {
    fn set_paused(&self, paused: bool, ev: DecoderEvent) {
        let mut g = lock_unpoison(&self.mb);
        if self.stop.load(Ordering::Acquire) {
            return;
        }
        self.pause.store(paused, Ordering::Release);
        if g.0.len() >= 64 {
            g.0.pop_front();
        }
        g.0.push_back(ev);
        self.cv.notify_all();
    }
    fn finish_queues(&self, close: bool) {
        self.vq.finish(close);
        self.aq.finish(close);
    }
}

/// Thread-safe playback control handle returned inside [`Opened`].
#[derive(Debug)]
pub struct VideoControl {
    shared: Arc<Shared>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl VideoControl {
    pub fn play(&self) {
        self.shared.set_paused(false, DecoderEvent::Play);
    }
    pub fn pause(&self) {
        self.shared.set_paused(true, DecoderEvent::Pause);
        self.shared.vq.wake_producers();
        self.shared.aq.wake_producers();
    }
    pub fn stop(&self) {
        let first = !self.shared.stop.swap(true, Ordering::AcqRel);
        self.shared.finish_queues(true);
        let mut g = lock_unpoison(&self.shared.mb);
        let s = &self.shared;
        if first {
            g.0.push_back(DecoderEvent::Stop);
        }
        s.cv.notify_all();
        let exited = s
            .obs
            .wait_timeout_while(g, Duration::from_millis(500), |g| !g.3)
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .3;
        if let Some(h) = lock_unpoison(&self.join).take().filter(|h| exited || h.is_finished()) {
            let _ = h.join();
        }
    }
    pub fn state(&self) -> DecoderState {
        lock_unpoison(&self.shared.mb).1.clone()
    }
    pub fn wait_parked(&self, after: u64, max: Duration) -> u64 {
        let s = &self.shared;
        s.obs
            .wait_timeout_while(lock_unpoison(&s.mb), max, |g| {
                g.2 <= after && g.1 != DecoderState::Stopped
            })
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .2
    }
}

impl Drop for VideoControl {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Opened video decode session: metadata, playback controls and bounded output queues.
#[derive(Debug)]
pub struct Opened {
    pub info: MediaInfo,
    pub control: VideoControl,
    pub video: QueueReader<VideoFrame>,
    pub audio: QueueReader<AudioChunk>,
}

/// Entry point for opening a seekable media stream for background decoding.
pub struct VideoEngine;

impl VideoEngine {
    pub fn open(source: Box<dyn MediaSource>) -> Result<Opened, VideoError> {
        let shared = Arc::new(Shared {
            mb: Mutex::new((VecDeque::with_capacity(8), DecoderState::Opening, 0, false)),
            cv: Condvar::new(),
            obs: Condvar::new(),
            stop: Arc::new(AtomicBool::new(false)),
            pause: AtomicBool::new(true),
            vq: BoundedQueue::new(MAX_VIDEO_FRAMES, MAX_VIDEO_BYTES),
            aq: BoundedQueue::new(MAX_AUDIO_CHUNKS, MAX_AUDIO_BYTES),
        });
        let slot = acquire_slot(&LIVE_WORKERS, 16, Some(Arc::clone(&shared)))?;
        let (ws, (tx, rx)) = (Arc::clone(&shared), mpsc::sync_channel(1));
        let handle = std::thread::Builder::new()
            .name("ente-video-decode".into())
            .spawn(move || {
                let _s = slot;
                run_worker(source, &ws, &tx);
            })
            .map_err(|e| VideoError::corrupt(format!("failed to spawn decode thread: {e}")))?;
        let res = rx
            .recv()
            .unwrap_or_else(|_| Err(VideoError::corrupt("worker exited during open")));
        let info = match res {
            Ok(info) => info,
            Err(err) => {
                let _ = handle.join();
                return Err(err);
            }
        };
        Ok(Opened {
            info,
            video: QueueReader(Arc::clone(&shared.vq)),
            audio: QueueReader(Arc::clone(&shared.aq)),
            control: VideoControl {
                shared,
                join: Mutex::new(Some(handle)),
            },
        })
    }
}

fn push_slot<T: QueuedItem>(q: &BoundedQueue<T>, slot: &mut Option<T>, s: &Shared) -> Result<bool, VideoError> {
    let Some(item) = slot.take() else { return Ok(true) };
    match q.push(item, &s.stop, &s.pause) {
        Ok(()) => Ok(true),
        Err(PushInterrupted::Paused(ret)) => {
            *slot = Some(ret);
            Ok(false)
        }
        Err(PushInterrupted::Stopped) => Ok(false),
        Err(PushInterrupted::Oversized) => Err(VideoError::corrupt("queued frame exceeds queue budget")),
    }
}

fn apply_ev(s: &Shared, st: &mut DecoderState, ev: DecoderEvent) -> bool {
    use DecoderEffect as Fx;
    let fx = step(st, ev);
    lock_unpoison(&s.mb).1 = st.clone();
    s.obs.notify_all();
    for effect in fx {
        match effect {
            Fx::NotifyOpenOk | Fx::NotifyOpenErr(_) | Fx::DecodeNextPacket | Fx::DrainDecoders | Fx::Park => {}
            Fx::NotifyEnded | Fx::NotifyFailed(_) => s.finish_queues(false),
            Fx::Shutdown => {
                s.finish_queues(true);
                return false;
            }
        }
    }
    true
}

fn run_worker(source: Box<dyn MediaSource>, s: &Arc<Shared>, tx: &mpsc::SyncSender<Result<MediaInfo, VideoError>>) {
    let (mut st, mut sv, mut sa) = (DecoderState::Opening, None, None);
    let mut backend = match Backend::open(source, Arc::clone(&s.stop)) {
        Ok((b, info)) => {
            let _ = apply_ev(s, &mut st, DecoderEvent::OpenSucceeded);
            let _ = tx.send(Ok(info));
            b
        }
        Err(e) => {
            let _ = apply_ev(s, &mut st, DecoderEvent::OpenFailed(e.clone()));
            let _ = tx.send(Err(e));
            return;
        }
    };
    loop {
        if s.stop.load(Ordering::Acquire) {
            let _ = apply_ev(s, &mut st, DecoderEvent::Stop);
            return;
        }
        loop {
            let Some(ev) = lock_unpoison(&s.mb).0.pop_front() else {
                break;
            };
            if !apply_ev(s, &mut st, ev) {
                return;
            }
        }
        let draining = match st {
            DecoderState::Opening | DecoderState::Stopped => return,
            DecoderState::Paused | DecoderState::Ended | DecoderState::Failed(_) => {
                let mut g = lock_unpoison(&s.mb);
                if g.0.is_empty() && !s.stop.load(Ordering::Acquire) {
                    g.2 = g.2.saturating_add(1);
                    s.obs.notify_all();
                    while g.0.is_empty() && !s.stop.load(Ordering::Acquire) {
                        g = s.cv.wait(g).unwrap_or_else(PoisonError::into_inner);
                    }
                }
                continue;
            }
            DecoderState::Decoding => false,
            DecoderState::Draining => true,
        };
        let mut flush = |v, a| -> Result<bool, VideoError> {
            (sv, sa) = (sv.take().or(v), sa.take().or(a));
            Ok(push_slot(&s.vq, &mut sv, s)? && push_slot(&s.aq, &mut sa, s)?)
        };
        let abort = || s.stop.load(Ordering::Acquire) || s.pause.load(Ordering::Acquire);
        let res = flush(None, None).and_then(|ok| {
            if !ok {
                return Ok(Some(false));
            }
            match backend.step_decode(draining, &abort)? {
                StepData::More(v, a) => flush(v, a).map(Some),
                StepData::Interrupted => Ok(Some(false)),
                StepData::Eof => Ok(None),
            }
        });
        let ev = match (draining, res) {
            (true, Ok(Some(_))) => DecoderEvent::DrainFinished(DrainOutcome::Interrupted),
            (true, Ok(None)) => DecoderEvent::DrainFinished(DrainOutcome::Done),
            (true, Err(e)) => DecoderEvent::DrainFinished(DrainOutcome::Failed(e)),
            (false, Ok(Some(true))) => DecoderEvent::PacketStep(StepOutcome::Continue),
            (false, Ok(Some(false))) => DecoderEvent::PacketStep(StepOutcome::Interrupted),
            (false, Ok(None)) => DecoderEvent::PacketStep(StepOutcome::Eof),
            (false, Err(e)) => DecoderEvent::PacketStep(StepOutcome::Failed(e)),
        };
        if !apply_ev(s, &mut st, ev) {
            return;
        }
    }
}

#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;
