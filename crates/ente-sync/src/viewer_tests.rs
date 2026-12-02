//! Offline fakes through the production supervisors, fence, lane, and queue.
use super::*;
use crate::{ViewerReply, viewer_execution::ViewerFailure};
use ente_media::{
    DecodeError, Rgba,
    full::{FullBusy, LaneState},
};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

struct FakeClock(watch::Sender<Instant>);
impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self(watch::channel(Instant::now()).0))
    }
    fn advance(&self) {
        self.0.send_modify(|now| *now += Duration::from_secs(10));
    }
}
impl Clock for FakeClock {
    fn now(&self) -> Instant {
        *self.0.borrow()
    }
    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let mut rx = self.0.subscribe();
        Box::pin(async move {
            while *rx.borrow_and_update() < deadline {
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}
struct FakeFetch {
    entered: Notify,
    release: Notify,
    result: u8,
    path: PathBuf,
    calls: AtomicUsize,
}
impl FetchBackend for Arc<FakeFetch> {
    fn fetch(&self, _: ViewerTicket, progress: watch::Sender<FetchProgress>) -> FetchFuture {
        let this = self.clone();
        Box::pin(async move {
            this.calls.fetch_add(1, Ordering::SeqCst);
            this.entered.notify_one();
            progress.send_replace(FetchProgress::Downloading {
                loaded: 7,
                total: Some(9),
            });
            this.release.notified().await;
            match this.result {
                0 => Ok(FetchedFile::new(this.path.clone())),
                1 => Err(ViewerFailure::Transient),
                _ => panic!("fake fetch panic"),
            }
        })
    }
}
struct Harness {
    runner: ViewerRunner,
    clock: Arc<FakeClock>,
    wake: Arc<Notify>,
    dir: tempfile::TempDir,
}
impl Harness {
    fn new() -> Self {
        let wake = Arc::new(Notify::new());
        let w = wake.clone();
        let events = Events {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            waker: Arc::new(move || w.notify_one()),
            drained: Arc::new(Notify::new()),
        };
        let clock = FakeClock::new();
        let mut runner = ViewerRunner::new(events, clock.clone()).unwrap();
        let available = Arc::new(Notify::new());
        let a = available.clone();
        runner.lane = Arc::new(FullDecodeLane::new(Arc::new(move || a.notify_waiters())).unwrap());
        runner.available = available;
        Self {
            runner,
            clock,
            wake,
            dir: tempfile::tempdir().unwrap(),
        }
    }
    fn ticket(&self, attempt: u64) -> ViewerTicket {
        ViewerTicket {
            generation: 1,
            attempt,
            file_id: 9,
        }
    }
    fn deadline(&self) -> Instant {
        self.clock.now() + Duration::from_secs(10)
    }
    fn command(&mut self, command: ViewerCommand) {
        self.runner.execute(command, None, 1);
    }
    fn fake(&self, result: u8) -> Arc<FakeFetch> {
        Arc::new(FakeFetch {
            entered: Notify::new(),
            release: Notify::new(),
            result,
            path: self.dir.path().join("file.viewer"),
            calls: AtomicUsize::new(0),
        })
    }
    fn fetch(&mut self, attempt: u64, fake: Arc<FakeFetch>) {
        self.runner.execute(
            ViewerCommand::Fetch {
                ticket: self.ticket(attempt),
                deadline: self.deadline(),
            },
            Some(Arc::new(fake)),
            1,
        );
    }
    async fn reply(&self) -> ViewerReply {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let notified = self.wake.notified();
                let index = {
                    lock(&self.runner.events.queue)
                        .iter()
                        .position(|e| matches!(e, Event::Viewer(_)))
                };
                if let Some(i) = index {
                    let Some(Event::Viewer(reply)) = lock(&self.runner.events.queue).remove(i) else {
                        unreachable!()
                    };
                    return reply;
                }
                notified.await;
            }
        })
        .await
        .unwrap()
    }
    fn decode(&mut self, attempt: u64) {
        self.command(ViewerCommand::Decode {
            ticket: self.ticket(attempt),
            deadline: self.deadline(),
            max_bytes: 16,
            source: DecodeSource::Synthetic { seed: 1 },
        });
    }
    async fn settled(&self) {
        if let Some(job) = &self.runner.fetch {
            while !job.task.is_finished() {
                tokio::task::yield_now().await;
            }
        }
        if let Some(job) = &self.runner.decode {
            while !job.task.is_finished() {
                tokio::task::yield_now().await;
            }
        }
    }
}

#[tokio::test]
async fn hung_fetch_progress_does_not_extend_absolute_deadline_and_silence() {
    let mut h = Harness::new();
    let fake = h.fake(0);
    h.fetch(1, fake.clone());
    fake.entered.notified().await;
    h.clock.advance();
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
    ));
    fake.release.notify_one();
    h.settled().await;
    for _ in 0..1000 {
        h.runner.fetch.as_ref().unwrap().fence.expire();
        h.command(ViewerCommand::CancelWake { timer: 88 });
    }
    assert!(
        !lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::Viewer(_)))
    );
    assert!(matches!(*lock(&h.runner.timer), TimerState::Idle));
}

#[tokio::test]
async fn fetch_success_error_panic_and_cancel_have_one_or_silent_answer() {
    for result in 0..3 {
        let mut h = Harness::new();
        let fake = h.fake(result);
        h.fetch(1, fake.clone());
        fake.entered.notified().await;
        fake.release.notify_one();
        let answer = h.reply().await.take();
        if result == 0 {
            assert!(matches!(answer, Some(ViewerAnswer::Fetched(_))));
        } else {
            assert!(matches!(answer, Some(ViewerAnswer::Failed(ViewerFailure::Transient))));
        }
        h.settled().await;
        assert!(
            !lock(&h.runner.events.queue)
                .iter()
                .any(|e| matches!(e, Event::Viewer(_)))
        );
    }
    let mut h = Harness::new();
    let fake = h.fake(0);
    h.fetch(1, fake.clone());
    fake.entered.notified().await;
    h.command(ViewerCommand::CancelFetch { attempt: 999 });
    assert!(!h.runner.fetch.as_ref().unwrap().task.is_finished());
    h.command(ViewerCommand::CancelFetch { attempt: 1 });
    fake.release.notify_one();
    h.clock.advance();
    assert!(
        !lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::Viewer(_)))
    );
}

#[tokio::test]
async fn undrained_decode_expires_and_releases_only_its_own_handoff() {
    let mut h = Harness::new();
    h.decode(1);
    let reply = h.reply().await;
    assert!(matches!(h.runner.lane.state(), LaneState::Handoff { bytes: 16, .. }));
    h.clock.advance();
    assert!(matches!(
        reply.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
    ));
    assert_eq!(h.runner.lane.state(), LaneState::Ready);
    h.decode(2);
    let answer = h.reply().await.take().unwrap();
    assert!(matches!(h.runner.lane.state(), LaneState::Handoff { ticket, .. } if ticket.attempt == 2));
    // The old timer cannot release attempt 2's permit.
    h.runner.lane.retire(h.ticket(1));
    assert!(matches!(h.runner.lane.state(), LaneState::Handoff { ticket, .. } if ticket.attempt == 2));
    let ViewerAnswer::Decoded(image) = answer else {
        panic!("expected pixels")
    };
    assert_eq!(image.into_rgba().bytes(), 4);
    assert_eq!(h.runner.lane.state(), LaneState::Ready);
}

#[tokio::test]
async fn queued_decode_expires_without_allocating_behind_a_handoff() {
    let mut h = Harness::new();
    h.decode(1);
    let ViewerAnswer::Decoded(image) = h.reply().await.take().unwrap() else {
        panic!("pixels")
    };
    h.decode(2);
    // Poll the actual supervisor to its permit wait on this current-thread runtime.
    tokio::task::yield_now().await;
    h.clock.advance();
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
    ));
    assert!(matches!(h.runner.lane.state(), LaneState::Handoff { ticket, bytes: 16 } if ticket.attempt == 1));
    drop(image);
    h.settled().await;
    assert_eq!(h.runner.lane.state(), LaneState::Ready);
}

#[tokio::test]
async fn running_decode_timeout_stays_wedged_until_worker_drops_then_recovers() {
    let mut h = Harness::new();
    let (release, blocked) = mpsc::sync_channel(0);
    let (entered, mut during) = tokio::sync::mpsc::unbounded_channel();
    let a = h.runner.available.clone();
    h.runner.lane = Arc::new(
        FullDecodeLane::with_decoder(Arc::new(move || a.notify_waiters()), move |_, _| {
            entered.send(()).unwrap();
            blocked.recv().unwrap();
            Ok(Rgba {
                width: 1,
                height: 1,
                pixels: vec![0; 4],
            })
        })
        .unwrap(),
    );
    h.decode(1);
    during.recv().await.unwrap(); // gate INSIDE running decoder with its reservation held
    h.clock.advance();
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
    ));
    assert!(matches!(h.runner.lane.state(), LaneState::Wedged { ticket, bytes: 16 } if ticket.attempt == 1));
    h.decode(2);
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Decoder(FullBusy::Wedged)))
    ));
    let notification = h.runner.available.clone();
    let available = notification.notified();
    tokio::pin!(available);
    available.as_mut().enable();
    release.send(()).unwrap();
    available.await;
    assert_eq!(h.runner.lane.state(), LaneState::Ready);
    assert!(during.try_recv().is_err(), "no replacement was started while wedged");
    h.decode(3);
    during.recv().await.unwrap();
    release.send(()).unwrap();
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Decoded(_))));
}

#[tokio::test]
async fn close_reopen_fences_late_fetch_and_decode_answers() {
    let mut h = Harness::new();
    let fake = h.fake(0);
    h.fetch(1, fake.clone());
    fake.entered.notified().await;
    h.decode(1);
    let old = h.reply().await;
    h.command(ViewerCommand::Close);
    assert!(old.take().is_none());
    fake.release.notify_one();
    h.decode(2);
    let reply = h.reply().await;
    assert_eq!(reply.ticket().attempt, 2);
    assert!(matches!(reply.take(), Some(ViewerAnswer::Decoded(_))));
    h.settled().await;
}

#[tokio::test]
async fn wake_uses_exact_deadline_replaces_and_cancels_by_id_then_stays_quiet() {
    let mut h = Harness::new();
    h.command(ViewerCommand::WakeAt {
        deadline: h.deadline(),
        timer: 1,
    });
    h.command(ViewerCommand::WakeAt {
        deadline: h.deadline(),
        timer: 2,
    });
    h.command(ViewerCommand::CancelWake { timer: 1 });
    h.clock.advance();
    while !h.runner.timer_task.as_ref().unwrap().is_finished() {
        tokio::task::yield_now().await;
    }
    assert!(
        matches!(lock(&h.runner.events.queue).pop_front(), Some(Event::ViewerWake { timer: 2, now }) if now == h.clock.now())
    );
    assert!(matches!(*lock(&h.runner.timer), TimerState::Idle));
    for _ in 0..1000 {
        h.command(ViewerCommand::CancelWake { timer: 2 });
    }
    h.command(ViewerCommand::WakeAt {
        deadline: h.deadline(),
        timer: 3,
    });
    h.command(ViewerCommand::CancelWake { timer: 3 });
    h.clock.advance();
    assert!(matches!(*lock(&h.runner.timer), TimerState::Idle));
    assert!(lock(&h.runner.events.queue).is_empty());
}

#[tokio::test]
async fn codec_caps_native_resolution_and_handles_corrupt_data_and_worker_panics() {
    let mut h = Harness::new();
    let path = h.dir.path().join("photo.png");
    image::RgbaImage::new(10, 8).save(&path).unwrap();
    assert!(matches!(
        ente_media::full::decode_full(&FullSource::Path(path.clone()), 319),
        Err(DecodeError::TooLarge)
    ));
    assert_eq!(
        ente_media::full::decode_full(&FullSource::Path(path), 320)
            .unwrap()
            .bytes(),
        320
    );
    let a = h.runner.available.clone();
    h.runner.lane = Arc::new(
        FullDecodeLane::with_decoder(Arc::new(move || a.notify_waiters()), |_, _| {
            panic!("fake decoder panic")
        })
        .unwrap(),
    );
    h.decode(1);
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Decode(
            ente_media::full::FullError::Worker
        )))
    ));
    assert_eq!(h.runner.lane.state(), LaneState::Ready);
}
