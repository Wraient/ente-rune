//! Host adapter journeys: real runner/broker, real fixture JPEG decode on an inline executor,
//! and a fake GPU whose fences the test completes by hand (mock GPU, real everything else).
use super::*;
use crate::image_protocol::broker::{BrokerState, Slot};
use std::cell::Cell;
use std::rc::Rc;

impl<T: Send + 'static> FitHost<T> {
    fn session(&self) -> Option<&Session<T>> {
        match &self.state {
            FitState::Running(session) | FitState::Closing(session, _) => Some(session),
            FitState::Off | FitState::Pending(..) => None,
        }
    }
    fn session_mut(&mut self) -> Option<&mut Session<T>> {
        match &mut self.state {
            FitState::Running(session) | FitState::Closing(session, _) => Some(session),
            FitState::Off | FitState::Pending(..) => None,
        }
    }
}

impl<T: Send + 'static> Session<T> {
    fn runner(&self) -> &MediaRunner {
        &self.runner
    }
    /// Drops a live owner without retirement, as a panicking host path would.
    fn abandon(&mut self, id: LeaseId) {
        let live = |(lease, e): &(LeaseId, Entry<T>)| *lease == id && matches!(e, Entry::Live(_));
        if let Some(position) = self.entries.iter().position(live) {
            drop(self.entries.remove(position));
        }
    }
    fn pending_acks(&self) -> usize {
        self.acks.len()
    }
}

#[derive(Default)]
struct FakeGpu {
    fences: Vec<Box<dyn FnOnce() + Send>>,
    uploads: usize,
}
impl Gpu for FakeGpu {
    type Texture = (u32, u32);
    fn upload(&mut self, image: &ente_media::Rgba) -> Option<(u32, u32)> {
        self.uploads += 1;
        Some((image.width, image.height))
    }
    fn fence(&mut self, done: Box<dyn FnOnce() + Send>) {
        self.fences.push(done);
    }
}
impl FakeGpu {
    /// The submitted frames completed on the GPU.
    fn complete(&mut self) {
        for done in self.fences.drain(..) {
            done();
        }
    }
}

const VIEW: Extent = Extent {
    width: 600,
    height: 400,
};

fn host() -> (FitHost<(u32, u32)>, Rc<Cell<usize>>) {
    let jobs = Rc::new(Cell::new(0));
    let counted = jobs.clone();
    let mut host = FitHost {
        spawn: Rc::new(move |job: Job| {
            counted.set(counted.get() + 1);
            job();
        }),
        ..FitHost::default()
    };
    host.show(crate::fixture::FIT_FIXTURE.into());
    (host, jobs)
}

/// One frame: pump with the GPU, then the frame's submission completes.
fn frame(host: &mut FitHost<(u32, u32)>, gpu: &mut FakeGpu) {
    host.pump(Some(gpu), Some(VIEW));
    gpu.complete();
}

fn presented(host: &FitHost<(u32, u32)>) -> LeaseId {
    let session = host.session().expect("running");
    match session.runner().image(0) {
        Some(ImageState::Visible { view, .. }) => view.id(),
        other => panic!("current image not visible: {other:?}"),
    }
}

fn show_fixture(host: &mut FitHost<(u32, u32)>, gpu: &mut FakeGpu) -> LeaseId {
    frame(host, gpu);
    frame(host, gpu);
    assert_eq!(host.show_state(), FitShow::Presented);
    presented(host)
}

#[test]
fn fixture_photo_mounts_as_one_fit_texture_after_its_upload_fence() {
    let (mut host, jobs) = host();
    let mut gpu = FakeGpu::default();
    host.pump(Some(&mut gpu), Some(VIEW));
    assert_eq!((jobs.get(), gpu.uploads), (1, 1));
    // Before the fence the CPU payload stays charged and nothing is shown.
    let used = host.session().unwrap().runner().broker().used();
    assert_eq!(
        used.cpu,
        WORKSPACE + 600 * 400 * 4,
        "decode admission charges output plus workspace"
    );
    // Later frames before the fence still show nothing: mounting waits for upload completion.
    host.pump(Some(&mut gpu), Some(VIEW));
    assert_eq!(host.show_state(), FitShow::Loading);
    gpu.complete();
    host.pump(Some(&mut gpu), Some(VIEW));
    assert_eq!(host.show_state(), FitShow::Presented);
    let tex = host.presented().unwrap();
    // 1200×750 fitted into 600×400 keeps its aspect: 600×375, natural size retained.
    assert_eq!(
        (tex.size, tex.native, tex.texture),
        ((600, 375), (1200, 750), (600, 375))
    );
    let used = host.session().unwrap().runner().broker().used();
    assert_eq!(
        used,
        Bytes {
            cpu: 0,
            gpu: 600 * 400 * 4
        }
    );
}

#[test]
fn abandoned_texture_tears_down_the_generation_then_acks_and_redecodes() {
    let (mut host, jobs) = host();
    let mut gpu = FakeGpu::default();
    let first = show_fixture(&mut host, &mut gpu);
    host.session_mut().unwrap().abandon(first);
    host.pump(Some(&mut gpu), Some(VIEW));
    // Teardown is fenced: the ack waits, the slot stays charged and abandoned.
    let session = host.session().unwrap();
    assert_eq!(session.pending_acks(), 1);
    assert!(matches!(
        session.runner().broker().by_id(first),
        Some(Slot::Abandoned(..))
    ));
    assert_eq!(jobs.get(), 1);
    gpu.complete();
    host.pump(Some(&mut gpu), Some(VIEW));
    // The ack reached runner.release_gpu: the slot is free and the image re-decodes.
    let session = host.session().unwrap();
    assert_eq!(session.pending_acks(), 0);
    assert!(session.runner().broker().by_id(first).is_none());
    assert_eq!(jobs.get(), 2);
    frame(&mut host, &mut gpu);
    frame(&mut host, &mut gpu);
    let second = presented(&host);
    assert_ne!(second, first);
    let used = host.session().unwrap().runner().broker().used();
    assert_eq!(
        used,
        Bytes {
            cpu: 0,
            gpu: 600 * 400 * 4
        }
    );
}

#[test]
fn never_fenced_abandonment_stays_charged_without_a_decode_loop() {
    // #109 (b): a teardown fence that never completes (hung GPU) is a documented stuck state:
    // the slot stays charged and abandoned, the view falls back to the thumbnail, frames stay
    // requested for the fence, and nothing re-decodes, however often the host is pumped.
    let (mut host, jobs) = host();
    let mut gpu = FakeGpu::default();
    let first = show_fixture(&mut host, &mut gpu);
    host.session_mut().unwrap().abandon(first);
    for _ in 0..1000 {
        host.pump(Some(&mut gpu), Some(VIEW));
        host.pump(None, None);
    }
    let session = host.session().unwrap();
    assert_eq!(jobs.get(), 1);
    assert_eq!(session.pending_acks(), 1);
    assert!(matches!(
        session.runner().broker().by_id(first),
        Some(Slot::Abandoned(..))
    ));
    assert_eq!(host.show_state(), FitShow::Loading);
    assert!(host.wants_frames());
    assert_eq!(gpu.fences.len(), 1, "one teardown fence, never re-registered");
}

#[test]
fn abandoned_preview_keeps_the_in_flight_replacement() {
    // viewer-broker.md:153-156: abandonment keeps the image's replacement; only the dropped
    // owner waits for its teardown fence.
    let (mut host, jobs) = host();
    let mut gpu = FakeGpu::default();
    let first = show_fixture(&mut host, &mut gpu);
    let larger = Extent {
        width: 800,
        height: 600,
    };
    host.pump(Some(&mut gpu), Some(larger));
    host.pump(Some(&mut gpu), Some(larger));
    assert_eq!(gpu.uploads, 2, "the replacement is written, its fence pending");
    host.session_mut().unwrap().abandon(first);
    host.pump(Some(&mut gpu), Some(larger));
    for _ in 0..2 {
        gpu.complete();
        host.pump(Some(&mut gpu), Some(larger));
    }
    let session = host.session().unwrap();
    assert_eq!(session.pending_acks(), 0);
    assert!(session.runner().broker().by_id(first).is_none());
    assert_eq!(jobs.get(), 2, "no re-decode: the replacement mounted");
    assert_eq!(host.presented().map(|t| t.size), Some((800, 500)));
    assert_eq!(
        host.session().unwrap().runner().broker().used(),
        Bytes {
            cpu: 0,
            gpu: 800 * 600 * 4
        }
    );
}

#[test]
fn device_loss_during_the_first_upload_reuploads_on_the_new_device() {
    let (mut host, jobs) = host();
    let mut old = FakeGpu::default();
    host.pump(Some(&mut old), Some(VIEW));
    assert_eq!(old.uploads, 1);
    // The pixels are still owned and go up again on the new device.
    host.device_lost();
    let mut gpu = FakeGpu::default();
    host.pump(Some(&mut gpu), Some(VIEW));
    assert_eq!((gpu.uploads, gpu.fences.len()), (1, 1));
    // The old device's late fence must not settle the replacement upload.
    old.complete();
    host.pump(Some(&mut gpu), Some(VIEW));
    assert_eq!(host.show_state(), FitShow::Loading);
    gpu.complete();
    host.pump(Some(&mut gpu), Some(VIEW));
    assert_eq!(host.show_state(), FitShow::Presented);
    assert_eq!((jobs.get(), gpu.uploads), (1, 1));
}

#[test]
fn device_loss_settles_a_cancelled_upload_instead_of_reuploading_it() {
    let (mut host, jobs) = host();
    let mut gpu = FakeGpu::default();
    host.pump(Some(&mut gpu), Some(VIEW));
    let larger = Extent {
        width: 800,
        height: 600,
    };
    // Resize before the first upload's fence: the image supersedes it (marked Discard) and waits
    // for its settlement before decoding the replacement.
    host.pump(Some(&mut gpu), Some(larger));
    assert_eq!((jobs.get(), gpu.uploads), (1, 1));
    host.device_lost();
    let mut gpu = FakeGpu::default();
    for _ in 0..2 {
        host.pump(Some(&mut gpu), Some(larger));
        gpu.complete();
    }
    host.pump(Some(&mut gpu), Some(larger));
    assert_eq!(gpu.uploads, 1, "only the replacement reaches the new device");
    assert_eq!(jobs.get(), 2);
    assert_eq!(host.presented().map(|t| t.size), Some((800, 500)));
}

#[test]
fn device_loss_releases_an_abandonment_not_yet_polled() {
    let (mut host, _) = host();
    let mut gpu = FakeGpu::default();
    let first = show_fixture(&mut host, &mut gpu);
    host.session_mut().unwrap().abandon(first);
    host.device_lost();
    // No replacement frame yet: the confirmed teardown already freed the slot.
    let session = host.session().unwrap();
    assert!(session.runner().broker().by_id(first).is_none());
    assert_eq!(session.pending_acks(), 0);
}

#[test]
fn device_loss_settles_owners_now_and_redecodes() {
    let (mut host, jobs) = host();
    let mut gpu = FakeGpu::default();
    let first = show_fixture(&mut host, &mut gpu);
    host.device_lost();
    // Confirmed teardown completes the live owner without a fence; recovery decodes again.
    host.pump(None, None);
    assert_eq!(jobs.get(), 2);
    let mut gpu = FakeGpu::default();
    frame(&mut host, &mut gpu);
    frame(&mut host, &mut gpu);
    assert_ne!(presented(&host), first);
}

#[test]
fn resize_keeps_the_old_preview_until_its_replacement_mounts() {
    let (mut host, jobs) = host();
    let mut gpu = FakeGpu::default();
    let first = show_fixture(&mut host, &mut gpu);
    let larger = Extent {
        width: 800,
        height: 600,
    };
    host.pump(Some(&mut gpu), Some(larger));
    assert_eq!(jobs.get(), 2);
    // The new upload waits on its fence; the old texture is still the one drawn.
    assert_eq!(host.presented().map(|t| t.size), Some((600, 375)));
    gpu.complete();
    host.pump(Some(&mut gpu), Some(larger));
    // The replacement is uploaded and its fence pending: the old preview is still drawn.
    assert_eq!((gpu.uploads, gpu.fences.len()), (2, 1));
    assert_eq!(host.presented().map(|t| t.size), Some((600, 375)));
    gpu.complete();
    host.pump(Some(&mut gpu), Some(larger));
    let second = presented(&host);
    assert_ne!(second, first);
    assert_eq!(host.presented().map(|t| t.size), Some((800, 500)));
    // The old preview stays charged until the fence after its last draw.
    let used = host.session().unwrap().runner().broker().used();
    assert_eq!(used.gpu, 600 * 400 * 4 + 800 * 600 * 4);
    host.pump(Some(&mut gpu), Some(larger));
    assert_eq!(host.session().unwrap().runner().broker().used(), used);
    gpu.complete();
    host.pump(Some(&mut gpu), Some(larger));
    let used = host.session().unwrap().runner().broker().used();
    assert_eq!(
        used,
        Bytes {
            cpu: 0,
            gpu: 800 * 600 * 4
        }
    );
}

#[test]
fn refused_executor_answers_the_attempt_without_retrying() {
    let mut host: FitHost<(u32, u32)> = FitHost::default();
    host.show(crate::fixture::FIT_FIXTURE.into());
    let mut gpu = FakeGpu::default();
    for _ in 0..1000 {
        host.pump(Some(&mut gpu), Some(VIEW));
    }
    let session = host.session().unwrap();
    assert!(matches!(
        session.runner().image(0),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::Infrastructure,
            ..
        })
    ));
    assert_eq!(session.runner().broker().used(), Bytes::default());
    assert!(!host.wants_frames());
}

#[test]
fn drawn_size_fits_the_slot_and_never_upscales_past_natural_size() {
    assert_eq!(drawn_size((1200, 750), (988.0, 640.0), 1.0), (988.0, 617.5));
    // A small photo at 2× draws at its natural size in points (2× device pixels).
    assert_eq!(drawn_size((400, 250), (1976.0, 1280.0), 2.0), (800.0, 500.0));
    assert_eq!(drawn_size((400, 250), (988.0, 640.0), 1.0), (400.0, 250.0));
    assert_eq!(drawn_size((1200, 1), (600.0, 400.0), 1.0), (600.0, 1.0));
}

/// Slice 3c acceptance: one runner at a time across viewer sessions, logouts and engine restarts.
/// A closed runner stays `Closing` until its broker is `Closed`; only then does the next start.
fn closing(host: &FitHost<(u32, u32)>) -> bool {
    matches!(host.state, FitState::Closing(..))
}

fn closed(host: &FitHost<(u32, u32)>) -> bool {
    matches!(host.session().map(|s| s.runner().broker()), Some(BrokerState::Closed))
}

/// Decode jobs an executor holds before its worker runs them.
type Held = Rc<std::cell::RefCell<Vec<Job>>>;

/// A host whose executor holds jobs, as an engine queue does before its worker runs them.
fn held_host() -> (FitHost<(u32, u32)>, Held) {
    let held: Held = Rc::default();
    let queue = held.clone();
    let mut host = FitHost {
        spawn: Rc::new(move |job: Job| queue.borrow_mut().push(job)),
        ..FitHost::default()
    };
    host.show(crate::fixture::FIT_FIXTURE.into());
    (host, held)
}

#[test]
fn reopen_waits_for_the_closed_runner_to_retire_its_texture() {
    let (mut host, jobs) = host();
    let mut gpu = FakeGpu::default();
    show_fixture(&mut host, &mut gpu);
    host.show(crate::fixture::FIT_FIXTURE.into());
    // The old texture left every draw at once, but its retirement waits for a fence.
    assert!(closing(&host));
    assert_eq!(
        (host.show_state(), host.presented().is_none()),
        (FitShow::Loading, true)
    );
    host.pump(Some(&mut gpu), Some(VIEW));
    assert!(closing(&host), "retirement fenced, not yet complete");
    assert!(host.wants_frames());
    assert_eq!(jobs.get(), 1, "no second runner while the first holds GPU memory");
    gpu.complete();
    host.pump(Some(&mut gpu), Some(VIEW));
    // The fence completed the retirement: the broker closed and the new runner started.
    assert!(matches!(host.state, FitState::Running(_)));
    assert_eq!(jobs.get(), 2);
    show_fixture(&mut host, &mut gpu);
    assert_eq!(host.session().unwrap().runner().broker().used().gpu, 600 * 400 * 4);
}

#[test]
fn logout_during_a_decode_closes_once_the_worker_exits() {
    let (mut host, held) = held_host();
    host.pump(None, Some(VIEW));
    assert_eq!(held.borrow().len(), 1, "the decode is queued on the engine");
    host.close();
    host.pump(None, None);
    assert!(closing(&host), "the worker still owns its reservation");
    assert_eq!(host.show_state(), FitShow::Off);
    // The worker finishes after logout: its answer is dropped and its permit released.
    let job = held.borrow_mut().pop().unwrap();
    job();
    host.pump(None, None);
    assert!(
        closing(&host),
        "the dropped answer's release is a notice for the next pump"
    );
    // That notice wakes the app, whose poll pumps again.
    host.pump(None, None);
    assert!(matches!(host.state, FitState::Off));
    assert!(!host.wants_frames());
}

#[test]
fn engine_restart_starts_the_new_runner_only_after_the_old_worker_is_dropped() {
    let (mut host, old_engine) = held_host();
    host.pump(None, Some(VIEW));
    // The engine restarts (logout, worker loss): a new executor replaces the old one while the
    // old queue still holds the decode, and the viewer asks for a photo again.
    let started = Rc::new(Cell::new(0));
    let counted = started.clone();
    host.spawn = Rc::new(move |job: Job| {
        counted.set(counted.get() + 1);
        job();
    });
    host.show(crate::fixture::FIT_FIXTURE.into());
    for _ in 0..3 {
        host.pump(None, Some(VIEW));
    }
    assert!(closing(&host));
    assert_eq!(started.get(), 0, "no new runner while the old worker holds its permit");
    // The old engine drops its queue unrun: the permit fails, the broker closes, the new runner
    // starts on the new executor.
    old_engine.borrow_mut().clear();
    host.pump(None, Some(VIEW));
    assert!(matches!(host.state, FitState::Running(_)));
    assert_eq!(started.get(), 1);
    let mut gpu = FakeGpu::default();
    show_fixture(&mut host, &mut gpu);
}

#[test]
fn device_loss_while_closing_settles_the_held_gpu_owner() {
    let (mut host, _) = host();
    let mut gpu = FakeGpu::default();
    show_fixture(&mut host, &mut gpu);
    host.close();
    // The retirement fence is registered but the device goes away before it completes.
    host.pump(Some(&mut gpu), Some(VIEW));
    assert!(closing(&host) && !closed(&host));
    host.device_lost();
    host.pump(None, None);
    assert!(matches!(host.state, FitState::Off));
}

#[test]
fn an_abandoned_texture_holds_close_until_its_teardown_fence_acks() {
    // #109: the host always acks an abandonment after its fence, so close completes; until the
    // fence completes the runner stays Closing and frames stay requested (never a silent stall).
    let (mut host, _) = host();
    let mut gpu = FakeGpu::default();
    let first = show_fixture(&mut host, &mut gpu);
    host.session_mut().unwrap().abandon(first);
    host.close();
    for _ in 0..100 {
        host.pump(Some(&mut gpu), None);
    }
    assert!(closing(&host));
    assert!(host.wants_frames());
    assert_eq!(host.session().unwrap().pending_acks(), 1);
    gpu.complete();
    host.pump(Some(&mut gpu), None);
    assert!(matches!(host.state, FitState::Off));
}

/// A decode job retains the delivered file until it opens it: dropping the session
/// (close/navigation/new engine) before the queued job runs must not release the
/// keepalive the job still needs. Slice 3c-2a closes the ledger gap where rapid
/// back-and-forth deleted a delivered path before its decode opened it.
#[test]
fn a_queued_decode_retains_its_keepalive_past_session_drop() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Flag(std::sync::Arc<AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let released = std::sync::Arc::new(AtomicBool::new(false));
    let keepalive: Keepalive = std::sync::Arc::new(Flag(released.clone()));
    // A private copy of the fixture photo stands in for a leased delivery: the
    // production lease deletes its file on last drop, which the flag observes.
    let path = std::env::temp_dir().join(format!(
        "ente-keepalive-{}-{}.jpg",
        std::process::id(),
        released.as_ptr() as usize
    ));
    std::fs::write(&path, std::fs::read(crate::fixture::FIT_FIXTURE).unwrap()).unwrap();
    let stashed: Rc<std::cell::RefCell<Vec<Job>>> = Rc::default();
    let capture = stashed.clone();
    let mut host = FitHost::<(u32, u32)> {
        spawn: Rc::new(move |job: Job| capture.borrow_mut().push(job)),
        ..FitHost::default()
    };
    host.show_leased(path.clone(), keepalive);
    // The demand issues the decode job, which waits queued instead of running.
    host.pump(None, Some(VIEW));
    assert_eq!(stashed.borrow().len(), 1, "the decode waits queued");
    // Closing (or navigating away) drops the session while the job still waits.
    drop(host);
    assert!(
        !released.load(Ordering::SeqCst),
        "the queued job retains the delivered file past session drop"
    );
    assert!(
        path.exists(),
        "nothing deleted the delivery before its decode opened it"
    );
    // The queued job still decodes the retained file when it finally runs.
    let mut gpu = FakeGpu::default();
    let _ = &mut gpu;
    stashed.borrow_mut().pop().expect("queued decode")();
    assert!(
        released.load(Ordering::SeqCst),
        "the keepalive releases once the decode finishes with the file"
    );
    std::fs::remove_file(&path).unwrap();
}
