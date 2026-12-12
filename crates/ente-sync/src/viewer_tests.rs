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
        atomic::{AtomicU64, AtomicUsize, Ordering},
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
        self.advance_by(Duration::from_secs(10));
    }
    fn advance_by(&self, by: Duration) {
        self.0.send_modify(|now| *now += by);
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
pub(super) struct FakeFetch {
    pub(super) entered: Notify,
    /// Held until the test releases it, so progress can arrive at a chosen
    /// point on the fake clock. `Harness::fake` pre-arms it.
    progress: Notify,
    pub(super) release: Notify,
    result: u8,
    path: PathBuf,
    calls: AtomicUsize,
}
impl FetchBackend for Arc<FakeFetch> {
    fn fetch(
        &self,
        _: Arc<Fence>,
        progress: watch::Sender<FetchProgress>,
        _: Option<PlaintextReservation>,
    ) -> FetchFuture {
        let this = self.clone();
        Box::pin(async move {
            this.calls.fetch_add(1, Ordering::SeqCst);
            this.entered.notify_one();
            this.progress.notified().await;
            progress.send_replace(FetchProgress::Downloading {
                loaded: 7,
                total: Some(9),
            });
            this.release.notified().await;
            match this.result {
                0 => {
                    progress.send_replace(FetchProgress::Decrypting);
                    std::fs::write(&this.path, []).unwrap();
                    Ok(FetchedFile::new(&this.path).unwrap())
                }
                1 => Err(ViewerFailure::Transient),
                2 => Err(ViewerFailure::Permanent),
                _ => panic!("fake fetch panic"),
            }
        })
    }
}
pub(super) struct Harness {
    runner: ViewerRunner,
    clock: Arc<FakeClock>,
    wake: Arc<Notify>,
    dir: tempfile::TempDir,
    /// Each fake fetch owns its own plaintext path, like the real backend's
    /// per-ticket `{generation}-{attempt}-{file_id}.viewer` (`viewer_fetch.rs`).
    /// A shared path lets the process-global cleanup worker unlink a later
    /// fetch's file between its write and its lease install.
    next_plaintext: AtomicU64,
}

/// A backend that returns a prebuilt lease immediately, so the supervisor
/// reaches its publish-point check on the test's schedule, and that reads
/// visibility from the shared store instead of bypassing it.
struct PublishCheckFetch {
    file: FetchedFile,
    store: Arc<Mutex<ente_store::Store>>,
}
impl FetchBackend for Arc<PublishCheckFetch> {
    fn fetch(&self, _: Arc<Fence>, _: watch::Sender<FetchProgress>, _: Option<PlaintextReservation>) -> FetchFuture {
        let file = self.file.clone();
        let store = self.store.clone();
        Box::pin(async move {
            // The file is visible when the fetch starts; hide it only as the
            // lease returns, so a pre-fetch check still sees it and only the
            // publish-point recheck can refuse it.
            assert!(lock(&store).is_visible(9).unwrap());
            lock(&store)
                .apply_files(
                    1,
                    &[ente_store::FileChange {
                        id: 9,
                        file: None,
                        remote_json: "{}".into(),
                    }],
                    &[],
                    2,
                )
                .unwrap();
            Ok(file)
        })
    }
    fn visible(&self, file_id: i64) -> Result<bool, ViewerFailure> {
        lock(&self.store)
            .is_visible(file_id)
            .map_err(|_| ViewerFailure::Transient)
    }
}
impl Harness {
    pub(super) fn new() -> Self {
        let wake = Arc::new(Notify::new());
        let w = wake.clone();
        let events = Events {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            waker: Arc::new(move || w.notify_one()),
            drained: Arc::new(Notify::new()),
        };
        let clock = FakeClock::new();
        let mut runner = ViewerRunner::new(events, clock.clone());
        let available = Arc::new(Notify::new());
        let a = available.clone();
        runner.decoder = DecoderState::Available {
            lane: Arc::new(FullDecodeLane::new(Arc::new(move || a.notify_waiters())).unwrap()),
            available,
        };
        Self {
            runner,
            clock,
            wake,
            dir: tempfile::tempdir().unwrap(),
            next_plaintext: AtomicU64::new(0),
        }
    }
    fn install_lane(&mut self, lane: Arc<FullDecodeLane>) {
        self.runner.decoder = DecoderState::Available {
            lane,
            available: self.runner.available().clone(),
        };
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
    pub(super) fn fake(&self, result: u8) -> Arc<FakeFetch> {
        let fake = self.fake_holding_progress(result);
        fake.progress.notify_one();
        fake
    }
    fn fake_holding_progress(&self, result: u8) -> Arc<FakeFetch> {
        Arc::new(FakeFetch {
            entered: Notify::new(),
            progress: Notify::new(),
            release: Notify::new(),
            result,
            path: self.dir.path().join(format!(
                "file-{}.viewer",
                self.next_plaintext.fetch_add(1, Ordering::Relaxed)
            )),
            calls: AtomicUsize::new(0),
        })
    }
    pub(super) fn fetch(&mut self, attempt: u64, fake: Arc<FakeFetch>) {
        self.runner.execute(
            ViewerCommand::Fetch {
                ticket: self.ticket(attempt),
                deadline: self.deadline(),
                reservation: None,
            },
            Some(Arc::new(fake)),
            1,
        );
    }
    pub(super) async fn reply(&self) -> ViewerReply {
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
    pub(super) fn decode(&mut self, attempt: u64) {
        self.command(ViewerCommand::Decode {
            ticket: self.ticket(attempt),
            deadline: self.deadline(),
            max_bytes: 16,
            source: DecodeSource::Synthetic { seed: 1 },
        });
    }
    pub(super) async fn settled(&self) {
        for (name, job) in [
            ("fetch", self.runner.fetch.as_ref()),
            ("decode", self.runner.decode.as_ref()),
        ] {
            if let Some(job) = job {
                tokio::time::timeout(Duration::from_secs(10), async {
                    while !job.task.is_finished() {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap_or_else(|_| panic!("{name} supervisor did not exit"));
            }
        }
    }
}

#[tokio::test]
async fn fetch_success_error_panic_and_cancel_have_one_or_silent_answer() {
    for result in 0..4 {
        let mut h = Harness::new();
        let fake = h.fake(result);
        h.fetch(1, fake.clone());
        tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
            .await
            .expect("fetch never entered");
        fake.release.notify_one();
        let answer = h.reply().await.take();
        if result == 0 {
            assert!(matches!(answer, Some(ViewerAnswer::Fetched(_))));
        } else if result == 2 {
            assert!(matches!(answer, Some(ViewerAnswer::Failed(ViewerFailure::Permanent))));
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
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .expect("fetch never entered");
    h.command(ViewerCommand::CancelFetch { attempt: 999 });
    assert!(!h.runner.fetch.as_ref().unwrap().task.is_finished());
    let original = h.runner.fetch.as_ref().unwrap().task.abort_handle();
    h.command(ViewerCommand::CancelFetch { attempt: 1 });
    fake.release.notify_one();
    h.clock.advance();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !original.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("cancelled fetch did not exit");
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
    assert!(matches!(h.runner.lane().state(), LaneState::Handoff { bytes: 16, .. }));
    h.clock.advance();
    // The supervisor must observe the expired deadline and release the handoff
    // on its own: `reply.take()` also checks the clock, so taking first would
    // pass even if the supervisor never exits.
    let decode_task = h.runner.decode.as_ref().unwrap().task.abort_handle();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !decode_task.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("expired decode supervisor did not exit before its reply was taken");
    assert_eq!(h.runner.lane().state(), LaneState::Ready);
    assert!(matches!(
        reply.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
    ));
    assert_eq!(h.runner.lane().state(), LaneState::Ready);
    h.decode(2);
    let answer = h.reply().await.take().unwrap();
    assert!(matches!(h.runner.lane().state(), LaneState::Handoff { ticket, .. } if ticket.attempt == 2));
    // The old timer cannot release attempt 2's permit.
    h.runner.lane().retire(h.ticket(1));
    assert!(matches!(h.runner.lane().state(), LaneState::Handoff { ticket, .. } if ticket.attempt == 2));
    let ViewerAnswer::Decoded(image) = answer else {
        panic!("expected pixels")
    };
    assert_eq!(image.into_rgba().bytes(), 4);
    assert_eq!(h.runner.lane().state(), LaneState::Ready);
}

#[tokio::test]
async fn queued_decode_expires_without_allocating_behind_a_handoff() {
    let mut h = Harness::new();
    h.decode(1);
    let ViewerAnswer::Decoded(image) = h.reply().await.take().unwrap() else {
        panic!("pixels")
    };
    h.decode(2);
    // This checkpoint fires only AFTER the production submit returns Busy.
    let fence = h.runner.decode.as_ref().unwrap().fence.clone();
    tokio::time::timeout(Duration::from_secs(10), fence.busy.notified())
        .await
        .expect("decode never observed Busy");
    h.clock.advance();
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
    ));
    assert!(matches!(h.runner.lane().state(), LaneState::Handoff { ticket, bytes: 16 } if ticket.attempt == 1));
    drop(image);
    h.settled().await;
    assert_eq!(h.runner.lane().state(), LaneState::Ready);
}

#[tokio::test]
async fn running_decode_timeout_stays_wedged_until_worker_drops_then_recovers() {
    let mut h = Harness::new();
    let (release, blocked) = mpsc::sync_channel(0);
    let (entered, mut during) = tokio::sync::mpsc::unbounded_channel();
    let a = h.runner.available().clone();
    h.install_lane(Arc::new(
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
    ));
    h.decode(1);
    tokio::time::timeout(Duration::from_secs(10), during.recv())
        .await
        .expect("decoder never entered")
        .unwrap(); // gate INSIDE running decoder with its reservation held
    h.clock.advance();
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Deadline))
    ));
    assert!(matches!(h.runner.lane().state(), LaneState::Wedged { ticket, bytes: 16 } if ticket.attempt == 1));
    h.decode(2);
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Decoder(FullBusy::Wedged)))
    ));
    let notification = h.runner.available().clone();
    let available = notification.notified();
    tokio::pin!(available);
    available.as_mut().enable();
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), available)
        .await
        .expect("decoder never released capacity");
    assert_eq!(h.runner.lane().state(), LaneState::Ready);
    assert!(during.try_recv().is_err(), "no replacement was started while wedged");
    h.decode(3);
    tokio::time::timeout(Duration::from_secs(10), during.recv())
        .await
        .expect("decoder never entered")
        .unwrap();
    release.send(()).unwrap();
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Decoded(_))));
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
    tokio::time::timeout(Duration::from_secs(10), async {
        while !h.runner.timer_task.as_ref().unwrap().is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("wake timer did not exit");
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
        Err(ente_media::full::FullError::Decode(DecodeError::TooLarge))
    ));
    assert_eq!(
        ente_media::full::decode_full(&FullSource::Path(path), 320)
            .unwrap()
            .bytes(),
        320
    );
    let corrupt = h.dir.path().join("corrupt.png");
    std::fs::write(&corrupt, b"invalid image").unwrap();
    assert!(matches!(
        ente_media::full::decode_full(&FullSource::Path(corrupt), 320),
        Err(ente_media::full::FullError::Decode(_))
    ));
    assert!(matches!(
        ente_media::full::decode_full(&FullSource::Path(h.dir.path().join("missing.png")), 320),
        Err(ente_media::full::FullError::Io(_))
    ));
    let a = h.runner.available().clone();
    h.install_lane(Arc::new(
        FullDecodeLane::with_decoder(Arc::new(move || a.notify_waiters()), |_, _| {
            panic!("fake decoder panic")
        })
        .unwrap(),
    ));
    h.decode(1);
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Decode(
            ente_media::full::FullError::Worker
        )))
    ));
    assert_eq!(h.runner.lane().state(), LaneState::Ready);
}

/// Saturate the real runtime blocking pool; the production Backend closure must
/// recheck the engine clock after queueing, before even consulting the store.
#[test]
fn blocking_fetch_admission_rechecks_absolute_clock() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let h = Harness::new();
        let (release, blocked) = mpsc::sync_channel(0);
        let (entered, during) = oneshot::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            entered.send(()).unwrap();
            blocked.recv().unwrap();
        });
        tokio::time::timeout(Duration::from_secs(10), during)
            .await
            .expect("blocking worker never entered")
            .unwrap();
        let session = Arc::new(Client {
            session: ente_core::Session::new(
                ente_core::http::ApiConfig::new("https://test.invalid".into()),
                7,
                ente_core::crypto::Key::generate(),
                ente_core::crypto::Key::generate(),
                ente_core::crypto::SecretKey::try_from_slice(&[4; 32]).unwrap(),
            )
            .unwrap(),
            thumbnails: ente_core::http::Api::new(
                ente_core::http::Http::new().unwrap(),
                ente_core::http::ApiConfig::new("https://test.invalid".into()),
            ),
            production: false,
            verifier: Default::default(),
            token: ente_core::crypto::SecretString::new("test-token".into()),
        });
        let store = Arc::new(Mutex::new(ente_store::Store::memory().unwrap()));
        let backend = Backend {
            session,
            store,
            cache: h.dir.path().into(),
            owner: "offline-fixture".into(),
            gate: h.runner.fetch_blocking.clone(),
            limit: crate::viewer_fetch::MAX_FETCH_BYTES,
        };
        let fence = h.runner.fence(h.ticket(1), h.deadline());
        let (progress, _) = watch::channel(FetchProgress::Preparing);
        let mut operation = backend.fetch(fence, progress, None);
        // Poll production future to the blocking JoinHandle wait, while the
        // sole worker is occupied; this is a queue checkpoint, not a sleep.
        assert!(futures_util::poll!(&mut operation).is_pending());
        h.clock.advance();
        release.send(()).unwrap();
        blocker.await.unwrap();
        assert!(matches!(operation.await, Err(ViewerFailure::Deadline)));
    });
}

#[test]
fn detached_decode_lease_survives_runtime_restart_and_startup_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("held.viewer");
    std::fs::write(&path, b"fixture").unwrap();
    std::fs::create_dir(dir.path().join("alias")).unwrap();
    let lease_path = dir.path().join("alias/../held.viewer");
    let (release, blocked) = mpsc::sync_channel(0);
    let (entered, mut during) = tokio::sync::mpsc::unbounded_channel();
    let (released, exited) = mpsc::channel();
    let lane = Arc::new(
        FullDecodeLane::with_decoder(
            Arc::new(move || {
                let _ = released.send(());
            }),
            move |source, _| {
                let FullSource::Path(path) = source else { panic!("file") };
                // Keep a real handle open at retirement, including Windows semantics.
                let input = std::fs::File::open(path).unwrap();
                entered.send(()).unwrap();
                blocked.recv().unwrap();
                drop(input);
                Ok(Rgba {
                    width: 1,
                    height: 1,
                    pixels: vec![0; 4],
                })
            },
        )
        .unwrap(),
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut h = runtime.block_on(async {
        let mut h = Harness::new();
        h.install_lane(lane.clone());
        h.command(ViewerCommand::Decode {
            ticket: h.ticket(1),
            deadline: h.deadline(),
            max_bytes: 4,
            source: DecodeSource::Fetched(FetchedFile::new(&lease_path).unwrap()),
        });
        tokio::time::timeout(Duration::from_secs(10), during.recv())
            .await
            .expect("decoder never opened its input")
            .unwrap();
        h
    });
    h.command(ViewerCommand::Close);
    drop(h);
    drop(runtime);
    assert!(matches!(lane.state(), LaneState::Wedged { .. }));
    // This is the real startup sweep, after the owning runtime is gone.
    crate::media::clear_full_staging(&dir.path().join("alias/..")).unwrap();
    assert!(path.exists());
    release.send(()).unwrap();
    exited.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(lane.state(), LaneState::Ready);
    // The lane's wake after answer disposal proves the retained lease is gone.
    // The checkpoint then processes every removal queued before it, with no
    // wall-clock polling.
    crate::viewer_execution::cleanup_checkpoint().unwrap();
    assert!(!path.exists(), "plaintext cleanup did not run after runtime exit");
    assert!(!crate::viewer_execution::leased(&path));
}

#[test]
fn startup_sweep_accepts_cleanup_winning_during_removal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orphan.viewer");
    std::fs::write(&path, b"fixture").unwrap();
    // Production's sweep calls this same kernel with a no-op checkpoint.
    // Delete exactly AFTER identity/lease inspection, BEFORE its remove call.
    // The counter pins that the sweep reached the hook: without the hook the
    // file would still vanish (the sweep removes it) and the test would pass
    // without ever exercising the NotFound race it claims to cover.
    let hooks = AtomicUsize::new(0);
    crate::media::clear_full_staging_with(dir.path(), &|selected| {
        assert_eq!(selected, path);
        hooks.fetch_add(1, Ordering::SeqCst);
        std::fs::remove_file(selected).unwrap();
    })
    .unwrap();
    assert_eq!(hooks.load(Ordering::SeqCst), 1, "sweep never reached its hook");
    assert!(!path.exists());
}

#[tokio::test]
async fn successful_fetch_flushes_final_progress_before_handoff() {
    let mut h = Harness::new();
    let fake = h.fake(0);
    fake.release.notify_one(); // Both result and progress become ready in one poll.
    h.fetch(1, fake);
    // Wait until both the final progress and the terminal reply are queued,
    // then require Decrypting for this ticket at an earlier queue index than
    // the reply: same triggering batch, verified in order, before consuming.
    let ticket = h.ticket(1);
    let (decrypting, answered) = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let notified = h.wake.notified();
            let found = {
                let queue = lock(&h.runner.events.queue);
                let decrypting = queue.iter().position(|e| {
                    matches!(e, Event::ViewerProgress { ticket: t, progress: FetchProgress::Decrypting } if *t == ticket)
                });
                let answered = queue.iter().position(|e| matches!(e, Event::Viewer(_)));
                decrypting.zip(answered)
            };
            if let Some(positions) = found {
                break positions;
            }
            notified.await;
        }
    })
    .await
    .expect("fetch never published its final progress and reply");
    assert!(
        decrypting < answered,
        "terminal reply preceded its final Decrypting progress"
    );
    let reply = h.reply().await;
    assert!(matches!(reply.take(), Some(ViewerAnswer::Fetched(_))));
}

#[tokio::test]
async fn unavailable_decoder_keeps_one_terminal_answer_per_live_ticket() {
    let mut h = Harness::new();
    h.runner.decoder = DecoderState::Unavailable;
    let fake = h.fake(0);
    for _ in 0..1000 {
        h.fetch(1, fake.clone());
    }
    for _ in 0..1000 {
        h.decode(1);
    }
    // One tagged refusal per live ticket; every replay stayed silent.
    let queued = {
        let queue = lock(&h.runner.events.queue);
        queue.iter().filter(|e| matches!(e, Event::Viewer(_))).count()
    };
    assert_eq!(queued, 2, "live-ticket replay queued a second answer");
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Unavailable))
    ));
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Unavailable))
    ));
    // Delivered identities refuse replays; no backend ever ran.
    h.fetch(1, fake.clone());
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    h.decode(1);
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    h.settled().await;
    assert!(
        !lock(&h.runner.events.queue)
            .iter()
            .any(|e| matches!(e, Event::Viewer(_))),
        "unavailable answers were not driven to silence"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn admitted_fetch_reports_preparing_before_byte_progress() {
    let mut h = Harness::new();
    let fake = h.fake(0);
    h.fetch(1, fake.clone());
    // No yield since admission on this runtime: the supervisor cannot have run
    // yet, so the synchronously pushed Preparing is the only queued progress.
    let first = {
        let queue = lock(&h.runner.events.queue);
        queue
            .iter()
            .filter_map(|e| match e {
                Event::ViewerProgress { ticket, progress } if *ticket == h.ticket(1) => Some(*progress),
                _ => None,
            })
            .next()
    };
    assert!(
        matches!(first, Some(crate::FetchProgress::Preparing)),
        "admission did not publish Preparing first"
    );
    fake.release.notify_one();
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Fetched(_))));
    h.settled().await;
}

#[tokio::test]
async fn publication_rechecks_visibility_after_backend_returns() {
    let mut h = Harness::new();
    let store = Arc::new(Mutex::new(crate::tests::replica_with_file(9).unwrap()));
    let path = h.dir.path().join("publish.viewer");
    std::fs::write(&path, b"fixture").unwrap();
    let fake = Arc::new(PublishCheckFetch {
        file: FetchedFile::new(&path).unwrap(),
        store: store.clone(),
    });
    h.runner.execute(
        ViewerCommand::Fetch {
            ticket: h.ticket(1),
            deadline: h.deadline(),
            reservation: None,
        },
        Some(Arc::new(fake)),
        1,
    );
    assert!(matches!(
        h.reply().await.take(),
        Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
    ));
    h.settled().await;
}

#[path = "viewer_review_tests.rs"]
mod review;

#[path = "viewer_close_tests.rs"]
mod close;
