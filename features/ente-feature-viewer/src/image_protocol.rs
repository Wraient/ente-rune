//! Replacement image protocol; not wired to the active viewer yet.
//!
//! Tokens name runner-owned resources, not allocated pixels. The future broker must
//! hold their byte reservations until actual worker/GPU release (docs/design/viewer.md).
//! Reference: ente 82415ed, web/packages/gallery/components/viewer/data-source-core.ts:278-284.

#[path = "image_protocol/transition.rs"]
mod transition;
pub(crate) use transition::step;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub generation: u64,
    pub attempt: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent {
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Fit(Extent),
    Region { extent: Extent, level: u8, rect: [u32; 4] },
}
impl Request {
    pub fn extent(self) -> Extent {
        match self {
            Self::Fit(extent) | Self::Region { extent, .. } => extent,
        }
    }
    /// Regions use oriented-source [x, y, width, height]; extent is output pixels.
    /// level selects reduced IDCT, not the displayed scale.
    pub fn covers(self, requested: Self) -> bool {
        match (self, requested) {
            (Self::Fit(have), Self::Fit(need)) => have.width >= need.width && have.height >= need.height,
            (
                Self::Region {
                    extent: have,
                    level: a,
                    rect: r,
                },
                Self::Region {
                    extent: need,
                    level: b,
                    rect: q,
                },
            ) => a == b && r == q && have.width >= need.width && have.height >= need.height,
            (Self::Fit(..), Self::Region { .. }) | (Self::Region { .. }, Self::Fit(..)) => false,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Native,
    Converter,
    Heif,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendChoices {
    Exhausted,
    Next(Backend),
    Then(Backend, Backend),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FallbackState {
    Primary,
    Refining {
        backend: Backend,
        remaining: BackendChoices,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundedPlan {
    pub backend: Backend,
    pub extent: Extent,
}
#[derive(Debug, PartialEq, Eq)]
pub struct SourceLease {
    pub generation: u64,
    pub next_attempt: u64,
    pub format: MediaFormat,
}
#[derive(Debug, PartialEq, Eq)]
pub struct MediaLease(u64);
#[derive(Debug, PartialEq, Eq)]
pub struct DecodedLease(u64);
/// A bundle of mounted textures; the runner owns retirement, never a pixel clone.
#[derive(Debug, PartialEq, Eq)]
pub struct TextureLease(u64, Request);
#[derive(Debug, PartialEq, Eq)]
pub enum RetainedView {
    Empty,
    Mounted(TextureLease),
}
#[derive(Debug, PartialEq, Eq)]
pub enum Lease {
    Source(SourceLease),
    Media(MediaLease),
    Decoded(DecodedLease),
    Texture(TextureLease),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryCause {
    Capacity,
    Infrastructure,
    Renderer,
    AttemptExhausted,
    RefinementPending,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaFormat {
    Heif,
    Raw,
    Avif,
    Other,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFailure {
    Undecodable,
    Unsupported(MediaFormat),
    Recoverable(RecoveryCause),
}
#[derive(Debug, PartialEq, Eq)]
pub enum UploadState {
    Complete(TextureLease),
    Provisional(TextureLease),
}
/// Identity of the broker snapshot that last constrained this operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapacityEpoch {
    Unseen,
    Observed(u64),
}
impl CapacityEpoch {
    fn observe(&mut self, epoch: u64) {
        *self = Self::Observed(match *self {
            Self::Unseen => epoch,
            Self::Observed(old) => old.max(epoch),
        });
    }
    fn accepts(self, epoch: u64) -> bool {
        match self {
            Self::Unseen => true,
            Self::Observed(old) => epoch > old,
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct Work {
    pub source: SourceLease,
    pub request: Request,
    pub fallback: FallbackState,
    pub retained: RetainedView,
    pub plan: BoundedPlan,
    pub capacity: CapacityEpoch,
}
#[derive(Debug, PartialEq, Eq)]
pub enum ImageState {
    Dormant {
        source: SourceLease,
        fallback: FallbackState,
    },
    Reserving {
        ticket: Ticket,
        work: Work,
    },
    Decoding {
        ticket: Ticket,
        work: Work,
    },
    Uploading {
        ticket: Ticket,
        work: Work,
    },
    Visible {
        source: SourceLease,
        request: Request,
        fallback: FallbackState,
        view: TextureLease,
    },
    Superseding {
        retiring: Ticket,
        next: Request,
        work: Work,
    },
    Yielding {
        retiring: Ticket,
        work: Work,
    },
    Recoverable {
        work: Work,
        cause: RecoveryCause,
    },
    Unsupported {
        source: SourceLease,
        retained: RetainedView,
        format: MediaFormat,
    },
    Undecodable {
        source: SourceLease,
    },
    Exhausted {
        work: Work,
    },
    Retired,
}
#[derive(Debug, PartialEq, Eq)]
pub enum ImageEvent {
    Demand(Request),
    Retry,
    Granted {
        ticket: Ticket,
        lease: MediaLease,
    },
    Decoded {
        ticket: Ticket,
        decoded: DecodedLease,
    },
    Uploaded {
        ticket: Ticket,
        result: UploadState,
    },
    ResourceLimited {
        ticket: Ticket,
        epoch: u64,
    },
    Failed {
        ticket: Ticket,
        failure: ImageFailure,
        /// Broker epoch evaluated at diagnosis, before releasing the operation lease.
        diagnosed_at: u64,
    },
    Released {
        ticket: Ticket,
    },
    CapacityAvailable(u64),
    DeviceLost {
        generation: u64,
        texture: u64,
    },
    Yield,
    Retire,
}
#[derive(Debug, PartialEq, Eq)]
pub enum ImageEffect {
    Reserve {
        ticket: Ticket,
        plan: BoundedPlan,
    },
    Decode {
        ticket: Ticket,
        source_generation: u64,
        request: Request,
        plan: BoundedPlan,
        lease: MediaLease,
    },
    Upload {
        ticket: Ticket,
        decoded: DecodedLease,
    },
    Retire(Ticket),
    Release(Lease),
    Rebuild,
    ShowRecovery(RecoveryCause),
}
/// Broker artifacts only: no allocator or renderer is implemented in this slice.
#[derive(Debug)]
pub enum BrokerState {
    Ready { cpu_bytes: u64, gpu_bytes: u64 },
    Reserved { ticket: Ticket, lease: MediaLease },
    Retiring { ticket: Ticket, lease: MediaLease },
    Closed,
}
#[derive(Debug)]
pub enum BrokerEvent {
    Reserve { ticket: Ticket, plan: BoundedPlan },
    Retire(Ticket),
    Released(Ticket),
    Close,
}
#[derive(Debug)]
pub enum BrokerEffect {
    Granted { ticket: Ticket, lease: MediaLease },
    Limited(Ticket),
    Released(Ticket),
}
/// Four preload candidates. Actual broker allocation and parent routing are later slices.
#[derive(Debug)]
pub struct ViewerMediaState {
    pub images: [ImageState; 4],
    pub broker: BrokerState,
    pub indexes: [index::IndexState; 4],
}

/// Exhaustive broker design stub; allocation awaits the broker implementation slice.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn broker_step(state: &mut BrokerState, event: BrokerEvent) -> Vec<BrokerEffect> {
    match (state, event) {
        (
            BrokerState::Ready { .. }
            | BrokerState::Reserved { .. }
            | BrokerState::Retiring { .. }
            | BrokerState::Closed,
            BrokerEvent::Reserve { .. } | BrokerEvent::Retire(..) | BrokerEvent::Released(..) | BrokerEvent::Close,
        ) => vec![],
    }
}

#[path = "image_protocol/index.rs"]
pub mod index;

/// Required broker delivery boundary: serialize each answer with its current capacity snapshot.
/// Publish this entire batch before processing another answer; never coalesce away its snapshot.
/// Upload completion snapshots replay capacity changes that arrived while decode was active.
/// The raw transition is inaccessible to external callers:
/// ```compile_fail
/// use ente_feature_viewer::image_protocol::{step, ImageEvent, ImageState};
/// fn bypass(state: &mut ImageState) { step(state, ImageEvent::CapacityAvailable(1)); }
/// ```
pub fn deliver(state: &mut ImageState, answer: ImageEvent, capacity_epoch: u64) -> Vec<ImageEffect> {
    // Only a live capacity diagnosis describes capacity already evaluated. Progress and stale
    // replies must preserve admission/refusal history for the final wake replay.
    if let (
        ImageState::Reserving { ticket: live, .. }
        | ImageState::Decoding { ticket: live, .. }
        | ImageState::Uploading { ticket: live, .. },
        ImageEvent::Failed {
            ticket,
            failure: ImageFailure::Recoverable(RecoveryCause::Capacity),
            diagnosed_at,
        },
    ) = (&*state, &answer)
        && live == ticket
    {
        let epoch = *diagnosed_at;
        observe_capacity(state, epoch);
    }
    let intent = matches!(
        answer,
        ImageEvent::Demand(..) | ImageEvent::Retry | ImageEvent::DeviceLost { .. } | ImageEvent::Released { .. }
    );
    let mut effects = step(state, answer);
    if intent
        && effects
            .iter()
            .any(|effect| matches!(effect, ImageEffect::Reserve { .. }))
    {
        observe_capacity(state, capacity_epoch);
    }
    effects.extend(notify_capacity(state, capacity_epoch));
    effects
}

/// Publish a broker capacity change through the same serialized parent lane as `deliver`.
pub fn notify_capacity(state: &mut ImageState, epoch: u64) -> Vec<ImageEffect> {
    step(state, ImageEvent::CapacityAvailable(epoch))
}
fn observe_capacity(state: &mut ImageState, epoch: u64) {
    match state {
        ImageState::Reserving { work, .. }
        | ImageState::Decoding { work, .. }
        | ImageState::Uploading { work, .. }
        | ImageState::Superseding { work, .. }
        | ImageState::Yielding { work, .. }
        | ImageState::Recoverable { work, .. }
        | ImageState::Exhausted { work } => work.capacity.observe(epoch),
        ImageState::Dormant { .. }
        | ImageState::Visible { .. }
        | ImageState::Unsupported { .. }
        | ImageState::Undecodable { .. }
        | ImageState::Retired => {}
    }
}

#[cfg(test)]
#[path = "image_protocol/tests.rs"]
mod tests;
