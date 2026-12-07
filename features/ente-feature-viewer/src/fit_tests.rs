//! Host adapter journeys: real runner/broker, real fixture JPEG decode on an inline executor,
//! and a fake GPU whose fences the test completes by hand (mock GPU, real everything else).
use super::*;
use crate::image_protocol::broker::Slot;
use std::cell::Cell;
use std::rc::Rc;

impl<T: Send + 'static> FitHost<T> {
    fn session(&self) -> Option<&Session<T>> {
        match &self.state {
            FitState::Running(session) => Some(session),
            FitState::Off | FitState::Pending(_) => None,
        }
    }
    fn session_mut(&mut self) -> Option<&mut Session<T>> {
        match &mut self.state {
            FitState::Running(session) => Some(session),
            FitState::Off | FitState::Pending(_) => None,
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
    assert!(host.show(crate::fixture::FIT_FIXTURE.into()));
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
