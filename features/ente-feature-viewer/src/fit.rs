//! Current-photo Fit texture host (viewer slice 3b-lite, docs/design/viewer-broker.md).
//!
//! Drives the #105 [`MediaRunner`] for the current image only: decodes run off the UI thread
//! through an injected executor (the ente-sync runtime in the app, PLAN D3); uploads, retirements
//! and abandonment teardown are fenced on GPU completion through [`Gpu`], which the wgpu
//! compositor (`fit_gpu`) implements and tests fake. Neighbour prefetch and zoom tiles are later
//! slices. Official look: the image fits the pan area and never upscales past its natural size
//! (web/packages/gallery/components/viewer/photoswipe-core.ts:157-172 at 82415edd).
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use crate::image_protocol::broker::{BrokerState, Bytes, LeaseId, MAX_LEASES};
use crate::image_protocol::leases::{GpuResource, GpuRetirement, GpuTeardown, Quality, WorkPermit, WorkResource};
use crate::image_protocol::runner::{HostEffect, MediaRunner};
use crate::image_protocol::{
    BoundedPlan, Extent, ImageFailure, ImageState, MediaFormat, RecoveryCause, Request, RetainedView, SourceLease,
    Ticket,
};

/// `El::effect` tag of the current photo's slot.
pub const FIT_MARK: u32 = 0x0046_4954;
/// Audited decode peak beside the output: RGBA cap plus buffered input (`full_decode.rs:7-26`).
pub const WORKSPACE: u64 = 2 * ente_media::full::MAX_FULL_BYTES as u64;

/// A blocking decode job handed to the executor.
pub type Job = Box<dyn FnOnce() + Send>;
/// Starts a job off the UI thread; dropping it fails its permit (terminal Infrastructure).
pub type Spawn = std::rc::Rc<dyn Fn(Job)>;

/// Opaque file owner a decode job retains until it finishes: the host passes the
/// engine's fetched-file lease, so a superseding fetch cannot delete the delivered
/// path before this decode opens it (ledger gap closed in slice 3c-2a).
pub type Keepalive = std::sync::Arc<dyn Send + Sync>;

/// Fit-decoded pixels and the source's natural size, which sets the drawn size.
pub struct FitImage {
    pub rgba: ente_media::Rgba,
    pub native: (u32, u32),
}
/// A mounted texture and the sizes the compositor draws it with.
pub struct Tex<T> {
    pub texture: T,
    pub size: (u32, u32),
    pub native: (u32, u32),
}
/// GPU operations the host needs from the frame it runs in.
pub trait Gpu {
    type Texture: Send + 'static;
    /// Creates and writes a texture ahead of this frame's commands; `None` refuses placement.
    fn upload(&mut self, image: &ente_media::Rgba) -> Option<Self::Texture>;
    /// Calls `done` once this frame's submitted work completes.
    fn fence(&mut self, done: Box<dyn FnOnce() + Send>);
}

/// Who settles an upload once its fence completes.
enum Fate {
    Keep,
    Discard,
}
/// Per-lease GPU ownership. Each variant names the event that settles it next.
enum Entry<T: Send + 'static> {
    /// Decoded; waits for a frame with a device.
    Staged(WorkResource<FitImage>),
    /// Written in a submitted frame; settles (per its fate) when that frame's fence completes.
    Uploading(WorkResource<FitImage>, T, u64, Fate),
    /// Mountable texture.
    Live(GpuResource<Tex<T>>),
    /// Out of every draw; the next frame registers its fence.
    Retiring(GpuRetirement<Tex<T>>),
    /// Completes when this fence (a frame after its last draw) completes.
    Fencing(GpuRetirement<Tex<T>>, u64),
}
/// An abandonment acknowledgement waiting for its generation's teardown fence.
enum Ack {
    Unfenced(GpuTeardown),
    Fenced(GpuTeardown, u64),
}
/// A decoded answer for one attempt.
type Answer = (Ticket, WorkResource<FitImage>);

pub struct Session<T: Send + 'static> {
    runner: MediaRunner,
    source: PathBuf,
    keepalive: Option<Keepalive>,
    viewport: Extent,
    entries: Vec<(LeaseId, Entry<T>)>,
    acks: Vec<Ack>,
    decoded: (SyncSender<Answer>, Receiver<Answer>),
    fences: (SyncSender<u64>, Receiver<u64>),
    next_fence: u64,
}

/// The host's lifecycle. One runner exists at a time across viewer sessions, engine restarts and
/// logouts: a closed runner stays in `Closing` until its broker reports `BrokerState::Closed`
/// (every worker exited, every GPU owner retired or torn down), and only then is a new one built
/// (viewer-broker.md, "The app must own one MediaRunner").
pub enum FitState<T: Send + 'static> {
    Off,
    /// A source waits for the first frame that lays out its slot.
    Pending(PathBuf, Option<Keepalive>),
    Running(Box<Session<T>>),
    /// `MediaRunner::close` ran; owners settle, then the host moves on to `After`.
    Closing(Box<Session<T>>, After),
}

/// What a closing host does once its runner is closed.
pub enum After {
    Off,
    /// Start this source at the closed session's viewport (its slot is still laid out).
    Show(PathBuf, Option<Keepalive>),
}

/// What the view shows for the current photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitShow {
    Off,
    Loading,
    Presented,
}

pub struct FitHost<T: Send + 'static> {
    pub state: FitState<T>,
    /// Runs decode jobs; until set, jobs are dropped (their permits fail as Infrastructure).
    pub spawn: Spawn,
    /// Wakes the app for a pump (see [`wake_with`]); runners started later use it.
    pub wake: ente_media::Wake,
    next_generation: u64,
}

fn estimate(_image: usize, plan: BoundedPlan) -> Option<Bytes> {
    let out = u64::from(plan.extent.width).checked_mul(u64::from(plan.extent.height) * 4)?;
    Some(Bytes {
        cpu: out.checked_add(WORKSPACE)?,
        gpu: out,
    })
}

fn job(
    source: PathBuf,
    keepalive: Option<Keepalive>,
    ticket: Ticket,
    plan: BoundedPlan,
    permit: WorkPermit,
    to: SyncSender<Answer>,
    wake: ente_media::Wake,
) -> Job {
    Box::new(move || {
        // Retain the delivered file until the decode below opens it: the
        // binding outlives `decode_full` (and the downscale), then drops.
        let _keepalive = keepalive;
        let decoded = ente_media::full::decode_full(
            &ente_media::full::FullSource::Path(source),
            ente_media::full::MAX_FULL_BYTES,
        );
        match decoded {
            Ok(rgba) => {
                let native = (rgba.width, rgba.height);
                let rgba = crate::reconcile::downscale_to_box(rgba, plan.extent.width, plan.extent.height);
                let work = permit.own(FitImage { rgba, native });
                // A full or closed mailbox drops `work`, whose permit then reports the failure.
                if to.try_send((ticket, work)).is_ok() {
                    wake();
                }
            }
            // TODO(#57): oversized originals need the streaming decoder; until then they are terminal.
            Err(ente_media::full::FullError::Decode(_)) => permit.failed(ImageFailure::Undecodable),
            Err(_) => permit.failed(ImageFailure::Recoverable(RecoveryCause::Infrastructure)),
        }
    })
}

impl<T: Send + 'static> Default for FitHost<T> {
    fn default() -> Self {
        Self {
            state: FitState::Off,
            spawn: std::rc::Rc::new(drop),
            wake: Arc::new(|| {}),
            next_generation: 1,
        }
    }
}

impl<T: Send + 'static> FitHost<T> {
    /// Shows `source`, replacing whatever shows now. A running session closes first, and the new
    /// runner starts only after the old one's broker is closed.
    pub fn show(&mut self, source: PathBuf) {
        self.transition(After::Show(source, None));
    }

    /// Shows a leased fetch result: the decode jobs retain `keepalive` until they
    /// finish with the file, so a superseding fetch cannot delete it first.
    pub fn show_leased(&mut self, source: PathBuf, keepalive: Keepalive) {
        self.transition(After::Show(source, Some(keepalive)));
    }

    /// Closes the current photo: the runner settles in `Closing`, then the host is `Off`.
    pub fn close(&mut self) {
        self.transition(After::Off);
    }

    fn transition(&mut self, after: After) {
        self.state = match (std::mem::replace(&mut self.state, FitState::Off), after) {
            (FitState::Off | FitState::Pending(..), After::Off) => FitState::Off,
            (FitState::Off | FitState::Pending(..), After::Show(source, keepalive)) => {
                FitState::Pending(source, keepalive)
            }
            (FitState::Running(mut session), after) => {
                let effects = session.runner.close();
                self.execute(&mut session, effects);
                FitState::Closing(session, after)
            }
            (FitState::Closing(session, _), after) => FitState::Closing(session, after),
        };
    }

    pub fn show_state(&self) -> FitShow {
        match &self.state {
            FitState::Off | FitState::Closing(_, After::Off) => FitShow::Off,
            FitState::Pending(..) | FitState::Closing(_, After::Show(..)) => FitShow::Loading,
            FitState::Running(session) => match shown(session) {
                Some(_) => FitShow::Presented,
                None => FitShow::Loading,
            },
        }
    }

    /// The texture to draw now, if the current image shows a live lease.
    pub fn presented(&self) -> Option<&Tex<T>> {
        match &self.state {
            FitState::Running(session) => shown(session),
            // A closing session's texture is out of every draw (its retirement is pending).
            FitState::Off | FitState::Pending(..) | FitState::Closing(..) => None,
        }
    }

    /// True while settlement needs more frames: staged uploads or registered fences.
    pub fn wants_frames(&self) -> bool {
        match &self.state {
            // A pending source starts on the frame that lays out its slot; it needs no extra frames.
            FitState::Off | FitState::Pending(..) => false,
            FitState::Running(session) | FitState::Closing(session, _) => {
                let pending = |(_, e): &(LeaseId, Entry<T>)| !matches!(e, Entry::Live(_));
                session.entries.iter().any(pending) || !session.acks.is_empty()
            }
        }
    }

    /// Settles answers and runs effects; with a frame's `gpu`, uploads and registers one fence for
    /// the frame. `viewport` is the slot's device-pixel box. Returns whether the view changed.
    pub fn pump(&mut self, gpu: Option<&mut dyn Gpu<Texture = T>>, viewport: Option<Extent>) -> bool {
        let before = self.show_state();
        if let (FitState::Pending(..), Some(viewport)) = (&self.state, viewport)
            && let FitState::Pending(source, keepalive) = std::mem::replace(&mut self.state, FitState::Off)
        {
            self.start(source, keepalive, viewport);
        }
        let mut state = std::mem::replace(&mut self.state, FitState::Off);
        match &mut state {
            FitState::Running(session) => {
                self.settle(session);
                if let Some(viewport) = viewport
                    && viewport != session.viewport
                {
                    self.resize(session, viewport);
                }
                if let Some(gpu) = gpu {
                    stage(session, gpu, &self.wake);
                }
            }
            // Retirements still need a frame's fence; nothing new is admitted.
            FitState::Closing(session, _) => {
                self.settle(session);
                if let Some(gpu) = gpu {
                    stage(session, gpu, &self.wake);
                }
            }
            FitState::Off | FitState::Pending(..) => {}
        }
        match state {
            FitState::Closing(session, after) if matches!(session.runner.broker(), BrokerState::Closed) => {
                let at = viewport.unwrap_or(session.viewport);
                drop(session);
                if let After::Show(source, keepalive) = after {
                    self.start(source, keepalive, at);
                }
            }
            other => self.state = other,
        }
        self.show_state() != before
    }

    fn start(&mut self, source: PathBuf, keepalive: Option<Keepalive>, viewport: Extent) {
        let base = self.next_generation;
        self.next_generation += MAX_LEASES as u64;
        let sources = std::array::from_fn(|i| SourceLease {
            generation: base + i as u64,
            next_attempt: 1,
            format: MediaFormat::Other,
        });
        let Ok(mut runner) = MediaRunner::new(sources, 0, viewport, WORKSPACE, estimate as _, self.wake.clone()) else {
            unreachable!("four distinct generations and a valid current index")
        };
        let effects = runner.demand(0, Request::Fit(viewport)).unwrap_or_default();
        let mut session = Box::new(Session {
            runner,
            source,
            keepalive,
            viewport,
            entries: Vec::new(),
            acks: Vec::new(),
            decoded: sync_channel(MAX_LEASES),
            fences: sync_channel(4 * MAX_LEASES),
            next_fence: 1,
        });
        self.execute(&mut session, effects);
        self.state = FitState::Running(session);
    }

    fn resize(&mut self, session: &mut Session<T>, viewport: Extent) {
        let preview = match retained(session) {
            Some(id) => crate::image_protocol::broker::Preview::Retained(id),
            None => crate::image_protocol::broker::Preview::Empty,
        };
        let effects = session
            .runner
            .resize(0, viewport, preview, Request::Fit(viewport))
            .unwrap_or_default();
        // A refused resize is offered again on the next frame at this extent.
        if !effects.iter().any(|effect| matches!(effect, HostEffect::ResizeRefused)) {
            session.viewport = viewport;
        }
        self.execute(session, effects);
    }

    fn settle(&mut self, session: &mut Session<T>) {
        let done: Vec<u64> = session.fences.1.try_iter().collect();
        for fence in done {
            settle_fence(session, fence);
            for ack in extract(&mut session.acks, |ack| matches!(ack, Ack::Fenced(_, f) if *f == fence)) {
                let (Ack::Fenced(ack, _) | Ack::Unfenced(ack)) = ack;
                let effects = session.runner.release_gpu(&ack);
                self.execute(session, effects);
            }
        }
        let effects = session.runner.poll();
        self.execute(session, effects);
        let answers: Vec<Answer> = session.decoded.1.try_iter().collect();
        for (ticket, work) in answers {
            session.entries.push((LeaseId(0), Entry::Staged(work)));
            let pending = session.entries.len() - 1;
            let effects = session.runner.decoded(ticket);
            let upload = effects.iter().find_map(|effect| match effect {
                HostEffect::Upload { ticket: live, id, .. } if *live == ticket => Some(*id),
                _ => None,
            });
            match upload {
                Some(id) => session.entries[pending].0 = id,
                // A stale answer drops here; its permit reports the release.
                None => drop(session.entries.remove(pending)),
            }
            self.execute(session, effects);
        }
    }

    fn execute(&mut self, session: &mut Session<T>, effects: Vec<HostEffect>) {
        for effect in effects {
            match effect {
                HostEffect::Decode {
                    ticket, plan, permit, ..
                } => {
                    let job = job(
                        session.source.clone(),
                        session.keepalive.clone(),
                        ticket,
                        plan,
                        permit,
                        session.decoded.0.clone(),
                        self.wake.clone(),
                    );
                    (self.spawn)(job);
                }
                // Mapped when its decoded answer is matched in `settle`.
                HostEffect::Upload { .. }
                | HostEffect::ReleaseSource(_)
                | HostEffect::Rebuild(_)
                | HostEffect::Recovery { .. } => {}
                HostEffect::ResizeRefused => log::debug!("viewer: resize refused; keeping the current preview"),
                HostEffect::RetireWork(_, id) => {
                    // Unsubmitted work fails now (refunding the broker); submitted work at its fence.
                    for (_, entry) in extract(&mut session.entries, |(l, e)| *l == id && matches!(e, Entry::Staged(_)))
                    {
                        if let Entry::Staged(work) = entry {
                            work.failed(ImageFailure::Recoverable(RecoveryCause::Infrastructure));
                        }
                    }
                    discard(session, |lease| lease == id);
                }
                HostEffect::RetireTexture(id) => retire(session, |lease| lease == id),
                HostEffect::AbandonedTexture(ack) => {
                    // viewer-broker.md:58-62: wgpu keeps a dropped texture alive until its commands
                    // finish, so the next frame's fence confirms teardown. Other owners stay
                    // (viewer-broker.md:153-156; decisions.md "fenced abandonment teardown").
                    log::warn!(
                        "viewer: GPU lease {:?} abandoned; acking after the next fence",
                        ack.id()
                    );
                    session.acks.push(Ack::Unfenced(ack));
                }
            }
        }
    }

    /// Rune dropped the device (`release_gpu`): teardown is confirmed; settle every owner and ack.
    pub fn device_lost(&mut self) {
        let mut state = std::mem::replace(&mut self.state, FitState::Off);
        if let FitState::Running(session) | FitState::Closing(session, _) = &mut state {
            for (id, entry) in std::mem::take(&mut session.entries) {
                match entry {
                    // The CPU pixels are still owned: upload them again on the replacement device.
                    Entry::Staged(work) | Entry::Uploading(work, _, _, Fate::Keep) => {
                        session.entries.push((id, Entry::Staged(work)));
                    }
                    Entry::Uploading(work, _, _, Fate::Discard) => {
                        work.failed(ImageFailure::Recoverable(RecoveryCause::Infrastructure));
                    }
                    Entry::Live(gpu) => gpu.retire().complete(),
                    Entry::Retiring(retirement) | Entry::Fencing(retirement, _) => retirement.complete(),
                }
            }
            // Abandonments still in the inbox are confirmed by this teardown too.
            let effects = session.runner.poll();
            self.execute(session, effects);
            for ack in std::mem::take(&mut session.acks) {
                let (Ack::Unfenced(ack) | Ack::Fenced(ack, _)) = ack;
                let effects = session.runner.release_gpu(&ack);
                self.execute(session, effects);
            }
        }
        self.state = state;
    }
}

fn extract<V>(items: &mut Vec<V>, take: impl Fn(&V) -> bool) -> Vec<V> {
    let (taken, kept) = std::mem::take(items).into_iter().partition(|item| take(item));
    *items = kept;
    taken
}

fn retire<T: Send + 'static>(session: &mut Session<T>, which: impl Fn(LeaseId) -> bool) {
    for (id, entry) in std::mem::take(&mut session.entries) {
        let entry = match entry {
            Entry::Live(gpu) if which(id) => Entry::Retiring(gpu.retire()),
            other => other,
        };
        session.entries.push((id, entry));
    }
}

fn discard<T: Send + 'static>(session: &mut Session<T>, which: impl Fn(LeaseId) -> bool) {
    for (id, entry) in &mut session.entries {
        if let Entry::Uploading(.., fate) = entry
            && which(*id)
        {
            *fate = Fate::Discard;
        }
    }
}

fn settle_fence<T: Send + 'static>(session: &mut Session<T>, fence: u64) {
    for (id, entry) in std::mem::take(&mut session.entries) {
        match entry {
            Entry::Uploading(work, texture, f, Fate::Keep) if f == fence => {
                let (image, native) = (&work.value().rgba, work.value().native);
                let (size, coverage) = (
                    (image.width, image.height),
                    Request::Fit(Extent {
                        width: image.width,
                        height: image.height,
                    }),
                );
                let gpu = work.uploaded(Tex { texture, size, native }, coverage, Quality::Complete);
                session.entries.push((id, Entry::Live(gpu)));
            }
            Entry::Uploading(work, texture, f, Fate::Discard) if f == fence => {
                drop(texture);
                work.failed(ImageFailure::Recoverable(RecoveryCause::Infrastructure));
            }
            Entry::Fencing(retirement, f) if f == fence => retirement.complete(),
            other => session.entries.push((id, other)),
        }
    }
}

fn stage<T: Send + 'static>(session: &mut Session<T>, gpu: &mut dyn Gpu<Texture = T>, wake: &ente_media::Wake) {
    let fence = session.next_fence;
    let mut used = false;
    for (id, entry) in std::mem::take(&mut session.entries) {
        let entry = match entry {
            Entry::Staged(work) => match gpu.upload(&work.value().rgba) {
                Some(texture) => {
                    used = true;
                    Entry::Uploading(work, texture, fence, Fate::Keep)
                }
                None => {
                    // Typed placement refusal (extent or device limits), never a content diagnosis.
                    work.failed(ImageFailure::Recoverable(RecoveryCause::Renderer));
                    continue;
                }
            },
            Entry::Retiring(retirement) => {
                used = true;
                Entry::Fencing(retirement, fence)
            }
            other => other,
        };
        session.entries.push((id, entry));
    }
    for ack in std::mem::take(&mut session.acks) {
        session.acks.push(match ack {
            Ack::Unfenced(ack) => {
                used = true;
                Ack::Fenced(ack, fence)
            }
            fenced @ Ack::Fenced(..) => fenced,
        });
    }
    if used {
        session.next_fence += 1;
        let (to, wake) = (session.fences.0.clone(), wake.clone());
        gpu.fence(Box::new(move || {
            if to.try_send(fence).is_ok() {
                wake();
            }
        }));
    }
}

/// The lease the current image keeps on screen: its view, or the preview it retains.
fn retained<T: Send + 'static>(session: &Session<T>) -> Option<LeaseId> {
    match session.runner.image(0)? {
        ImageState::Visible { view, .. } => Some(view.id()),
        ImageState::Reserving { work, .. }
        | ImageState::Decoding { work, .. }
        | ImageState::Uploading { work, .. }
        | ImageState::Superseding { work, .. }
        | ImageState::Yielding { work, .. }
        | ImageState::Recoverable { work, .. }
        | ImageState::Exhausted { work } => mounted(&work.retained),
        ImageState::Unsupported { retained, .. } => mounted(retained),
        ImageState::Dormant { .. } | ImageState::Undecodable { .. } | ImageState::Retired => None,
    }
}

fn mounted(view: &RetainedView) -> Option<LeaseId> {
    match view {
        RetainedView::Mounted(view) => Some(view.id()),
        RetainedView::Empty => None,
    }
}

fn shown<T: Send + 'static>(session: &Session<T>) -> Option<&Tex<T>> {
    let id = retained(session)?;
    session.entries.iter().find_map(|(lease, entry)| match entry {
        Entry::Live(gpu) if *lease == id => Some(gpu.value()),
        Entry::Staged(_) | Entry::Uploading(..) | Entry::Live(_) | Entry::Retiring(_) | Entry::Fencing(..) => None,
    })
}

/// Shares one host between the app state (view, poll) and the compositor (render, device loss).
pub type FitLink<T> = std::rc::Rc<std::cell::RefCell<FitHost<T>>>;

/// Drawn device pixels: fit the slot, never past natural size (photoswipe-core.ts:157-172 `fit`,
/// capped at 1 by its zoom levels), at least one pixel so a sliver photo still draws.
pub fn drawn_size(native: (u32, u32), slot: (f32, f32), scale: f32) -> (f32, f32) {
    let (nw, nh) = (native.0.max(1) as f32, native.1.max(1) as f32);
    let k = (slot.0 / nw).min(slot.1 / nh).min(scale);
    ((nw * k).max(1.0), (nh * k).max(1.0))
}

/// Runner and decode wake: flag the owed pump, then ask Rune for a poll (the store can't panic).
pub fn wake_with(flag: Arc<std::sync::atomic::AtomicBool>, schedule: ente_media::Wake) -> ente_media::Wake {
    Arc::new(move || {
        flag.store(true, std::sync::atomic::Ordering::Release);
        schedule();
    })
}

#[cfg(test)]
#[path = "fit_tests.rs"]
mod tests;
