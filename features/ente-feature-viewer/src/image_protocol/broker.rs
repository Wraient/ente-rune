//! One owner for admitted CPU/GPU bytes, including retiring work. No allocation occurs in step.
use super::{BoundedPlan, Extent, Ticket};

pub const MAX_LEASES: usize = 4;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseId(pub u64);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bytes {
    pub cpu: u64,
    pub gpu: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Current,
    Prefetch,
}
/// Whether a publication can advance other images' pending refinements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapacityCause {
    Change,
    NonProgress,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preview {
    Empty,
    Retained(LeaseId),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportState {
    Steady(Extent),
    Replacing { extent: Extent, preview: Preview },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub id: LeaseId,
    pub ticket: Ticket,
    pub viewport: Extent,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Empty,
    Working(Owner, Bytes, Role),
    Texture(Owner, u64, Role, CapacityCause),
    RetiringWork(Owner, Bytes),
    RetiringTexture(Owner, u64, CapacityCause),
    Abandoned(Owner, u64),
}
impl Slot {
    fn owner(self) -> Option<Owner> {
        match self {
            Self::Empty => None,
            Self::Working(owner, ..)
            | Self::Texture(owner, ..)
            | Self::RetiringWork(owner, ..)
            | Self::RetiringTexture(owner, ..)
            | Self::Abandoned(owner, _) => Some(owner),
        }
    }
    pub fn id(self) -> Option<LeaseId> {
        self.owner().map(|o| o.id)
    }
    pub fn ticket(self) -> Option<Ticket> {
        self.owner().map(|o| o.ticket)
    }
    pub(crate) fn bytes(self) -> Bytes {
        match self {
            Self::Empty => Bytes::default(),
            Self::Working(_, bytes, _) | Self::RetiringWork(_, bytes) => bytes,
            Self::Texture(_, bytes, ..) | Self::RetiringTexture(_, bytes, ..) | Self::Abandoned(_, bytes) => {
                Bytes { cpu: 0, gpu: bytes }
            }
        }
    }
}
#[derive(Debug)]
pub struct Budget {
    slots: [Slot; MAX_LEASES],
    viewport: ViewportState,
    next: u64,
    epoch: u64,
    /// Decoder/metadata/input workspace. The caller supplies an audited peak, not output bytes.
    workspace: u64,
}
#[derive(Debug)]
pub enum BrokerState {
    Open(Budget),
    Closing(Budget),
    Closed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Capacity,
    Invalid,
    Exhausted,
    Closed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrokerEvent {
    Reserve {
        ticket: Ticket,
        plan: BoundedPlan,
        bytes: Bytes,
        role: Role,
    },
    /// CPU payload and staging have actually dropped; GPU bytes remain charged.
    Uploaded(LeaseId, CapacityCause),
    Mounted(LeaseId),
    Reuse(LeaseId),
    Retire(LeaseId),
    /// Actual worker exit or GPU completion/drop, never logical cancellation.
    Released(LeaseId),
    Abandoned(LeaseId),
    Teardown(LeaseId),
    Resize {
        extent: Extent,
        preview: Preview,
    },
    Close,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrokerEffect {
    Granted(Ticket, LeaseId),
    Refused {
        ticket: Ticket,
        reason: Refusal,
        epoch: u64,
    },
    RetireWork(Ticket, LeaseId),
    RetireTexture(LeaseId),
    Released(Ticket),
    Abandoned(LeaseId),
    Capacity(u64, CapacityCause),
}
impl BrokerState {
    pub fn new(viewport: Extent, workspace: u64) -> Self {
        Self::Open(Budget {
            slots: [Slot::Empty; MAX_LEASES],
            viewport: ViewportState::Steady(viewport),
            next: 1,
            epoch: 0,
            workspace,
        })
    }
    pub fn slots(&self) -> &[Slot] {
        match self {
            Self::Open(b) | Self::Closing(b) => &b.slots,
            Self::Closed => &[],
        }
    }
    pub(crate) fn by_id(&self, id: LeaseId) -> Option<Slot> {
        self.slots().iter().copied().find(|s| s.id() == Some(id))
    }
    pub(crate) fn by_ticket(&self, ticket: Ticket) -> Option<Slot> {
        self.slots().iter().copied().find(|s| s.ticket() == Some(ticket))
    }
    pub fn epoch(&self) -> u64 {
        match self {
            Self::Open(b) | Self::Closing(b) => b.epoch,
            Self::Closed => u64::MAX,
        }
    }
    pub(crate) fn accepts_resize(&self, extent: Extent, preview: Preview) -> bool {
        match self {
            Self::Open(b) => valid_resize(b, extent, preview),
            Self::Closing(..) | Self::Closed => false,
        }
    }
    pub fn used(&self) -> Bytes {
        self.slots().iter().fold(Bytes::default(), |total, slot| {
            let n = slot.bytes();
            Bytes {
                cpu: total.cpu + n.cpu,
                gpu: total.gpu + n.gpu,
            }
        })
    }
}
fn rgba(extent: Extent) -> Option<u64> {
    if extent.width == 0 || extent.height == 0 {
        return None;
    }
    u64::from(extent.width)
        .checked_mul(u64::from(extent.height))?
        .checked_mul(4)
}
fn extent(viewport: ViewportState) -> Extent {
    match viewport {
        ViewportState::Steady(e) | ViewportState::Replacing { extent: e, .. } => e,
    }
}
fn refuse(ticket: Ticket, reason: Refusal, epoch: u64) -> Vec<BrokerEffect> {
    vec![BrokerEffect::Refused { ticket, reason, epoch }]
}
fn reserve(b: &mut Budget, ticket: Ticket, plan: BoundedPlan, bytes: Bytes, role: Role) -> Vec<BrokerEffect> {
    // Duplicate live identity is ignored: a refusal must not poison its original answer.
    if b.slots.iter().any(|s| s.ticket() == Some(ticket)) {
        return vec![];
    }
    let viewport = extent(b.viewport);
    let Some(output) = rgba(plan.extent) else {
        return refuse(ticket, Refusal::Invalid, b.epoch);
    };
    let Some(viewport_bytes) = rgba(viewport) else {
        return refuse(ticket, Refusal::Invalid, b.epoch);
    };
    if bytes.gpu != output || bytes.cpu < output {
        return refuse(ticket, Refusal::Invalid, b.epoch);
    }
    let largest = b
        .slots
        .iter()
        .filter_map(|s| s.owner().map(|o| o.viewport))
        .filter_map(rgba)
        .fold(viewport_bytes, u64::max);
    let Some(gpu_limit) = largest.checked_mul(4) else {
        return refuse(ticket, Refusal::Invalid, b.epoch);
    };
    let Some(cpu_limit) = viewport_bytes.checked_mul(4).and_then(|n| n.checked_add(b.workspace)) else {
        return refuse(ticket, Refusal::Invalid, b.epoch);
    };
    let used = b.slots.iter().fold(Bytes::default(), |n, s| {
        let x = s.bytes();
        Bytes {
            cpu: n.cpu + x.cpu,
            gpu: n.gpu + x.gpu,
        }
    });
    let busy = b
        .slots
        .iter()
        .any(|s| matches!(s, Slot::Working(..) | Slot::RetiringWork(..)));
    let speculative = role == Role::Prefetch && matches!(b.viewport, ViewportState::Replacing { .. });
    let Some(index) = b.slots.iter().position(|s| matches!(s, Slot::Empty)) else {
        return refuse(ticket, Refusal::Capacity, b.epoch);
    };
    if busy
        || output > viewport_bytes
        || speculative
        || bytes.cpu > cpu_limit.saturating_sub(used.cpu)
        || bytes.gpu > gpu_limit.saturating_sub(used.gpu)
    {
        return refuse(ticket, Refusal::Capacity, b.epoch);
    }
    let Some(next) = b.next.checked_add(1) else {
        return refuse(ticket, Refusal::Exhausted, b.epoch);
    };
    let id = LeaseId(b.next);
    b.next = next;
    b.slots[index] = Slot::Working(Owner { id, ticket, viewport }, bytes, role);
    vec![BrokerEffect::Granted(ticket, id)]
}
fn valid_resize(b: &Budget, extent: Extent, preview: Preview) -> bool {
    rgba(extent).and_then(|n| n.checked_mul(4)).is_some()
        && match preview {
            Preview::Empty => true,
            Preview::Retained(id) => b
                .slots
                .iter()
                .any(|s| matches!(s, Slot::Texture(owner, ..) if owner.id == id)),
        }
}
fn retire(slot: &mut Slot) -> Vec<BrokerEffect> {
    match *slot {
        Slot::Working(owner, bytes, _) => {
            *slot = Slot::RetiringWork(owner, bytes);
            vec![BrokerEffect::RetireWork(owner.ticket, owner.id)]
        }
        Slot::Texture(owner, bytes, _, cause) => {
            *slot = Slot::RetiringTexture(owner, bytes, cause);
            vec![BrokerEffect::RetireTexture(owner.id)]
        }
        Slot::Empty | Slot::RetiringWork(..) | Slot::RetiringTexture(..) | Slot::Abandoned(..) => vec![],
    }
}
fn released(b: &mut Budget, id: LeaseId) -> Vec<BrokerEffect> {
    let Some(slot) = b.slots.iter_mut().find(|s| s.id() == Some(id)) else {
        return vec![];
    };
    match *slot {
        Slot::RetiringWork(owner, _) | Slot::RetiringTexture(owner, ..) | Slot::Abandoned(owner, _) => {
            let cause = match *slot {
                Slot::RetiringTexture(_, _, cause) => cause,
                Slot::Empty | Slot::Working(..) | Slot::Texture(..) | Slot::RetiringWork(..) | Slot::Abandoned(..) => {
                    CapacityCause::Change
                }
            };
            let ticket = owner.ticket;
            *slot = Slot::Empty;
            b.epoch = b.epoch.saturating_add(1);
            match b.viewport {
                ViewportState::Replacing {
                    extent,
                    preview: Preview::Retained(old),
                } if old == id => {
                    b.viewport = ViewportState::Replacing {
                        extent,
                        preview: Preview::Empty,
                    }
                }
                ViewportState::Steady(..) | ViewportState::Replacing { .. } => {}
            }
            vec![BrokerEffect::Released(ticket), BrokerEffect::Capacity(b.epoch, cause)]
        }
        Slot::Empty | Slot::Working(..) | Slot::Texture(..) => vec![],
    }
}
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn broker_step(state: &mut BrokerState, event: BrokerEvent) -> Vec<BrokerEffect> {
    match (state, event) {
        (
            BrokerState::Open(b),
            BrokerEvent::Reserve {
                ticket,
                plan,
                bytes,
                role,
            },
        ) => reserve(b, ticket, plan, bytes, role),
        (BrokerState::Closing(b), BrokerEvent::Reserve { ticket, .. })
            if b.slots.iter().any(|slot| slot.ticket() == Some(ticket)) =>
        {
            vec![]
        }
        (BrokerState::Closing(b), BrokerEvent::Reserve { ticket, .. }) => refuse(ticket, Refusal::Closed, b.epoch),
        (BrokerState::Closed, BrokerEvent::Reserve { ticket, .. }) => refuse(ticket, Refusal::Closed, u64::MAX),
        (BrokerState::Open(b) | BrokerState::Closing(b), BrokerEvent::Uploaded(id, cause)) => {
            let Some(slot) = b.slots.iter_mut().find(|s| s.id() == Some(id)) else {
                return vec![];
            };
            match *slot {
                Slot::Working(owner, bytes, role) => {
                    *slot = Slot::Texture(owner, bytes.gpu, role, cause);
                    b.epoch = b.epoch.saturating_add(1);
                    vec![BrokerEffect::Capacity(b.epoch, cause)]
                }
                Slot::RetiringWork(owner, bytes) => {
                    let cause = CapacityCause::NonProgress;
                    *slot = Slot::RetiringTexture(owner, bytes.gpu, CapacityCause::NonProgress);
                    b.epoch = b.epoch.saturating_add(1);
                    vec![BrokerEffect::RetireTexture(id), BrokerEffect::Capacity(b.epoch, cause)]
                }
                Slot::Empty | Slot::Texture(..) | Slot::RetiringTexture(..) | Slot::Abandoned(..) => vec![],
            }
        }
        (BrokerState::Open(b), event @ (BrokerEvent::Mounted(id) | BrokerEvent::Reuse(id))) => {
            let Some(cause) = b.slots.iter().find_map(|slot| match *slot {
                Slot::Texture(owner, _, _, cause) if owner.id == id => Some(cause),
                Slot::Empty
                | Slot::Working(..)
                | Slot::Texture(..)
                | Slot::RetiringWork(..)
                | Slot::RetiringTexture(..)
                | Slot::Abandoned(..) => None,
            }) else {
                return vec![];
            };
            if matches!((b.viewport, event), (ViewportState::Replacing { preview: Preview::Retained(old), .. }, BrokerEvent::Mounted(_)) if old == id)
            {
                return vec![];
            }
            b.viewport = match b.viewport {
                ViewportState::Replacing { extent, .. } => ViewportState::Steady(extent),
                ViewportState::Steady(..) => return vec![],
            };
            b.epoch = b.epoch.saturating_add(1);
            vec![BrokerEffect::Capacity(b.epoch, cause)]
        }
        (BrokerState::Open(b) | BrokerState::Closing(b), BrokerEvent::Retire(id)) => {
            match b.slots.iter_mut().find(|s| s.id() == Some(id)) {
                Some(slot) => retire(slot),
                None => vec![],
            }
        }
        (BrokerState::Open(b), BrokerEvent::Resize { extent, preview }) => {
            if !valid_resize(b, extent, preview) {
                return vec![];
            }
            b.viewport = ViewportState::Replacing { extent, preview };
            let mut effects: Vec<_> = b
                .slots
                .iter_mut()
                .filter(|s| match preview {
                    Preview::Empty => true,
                    Preview::Retained(id) => s.id() != Some(id),
                })
                .flat_map(retire)
                .collect();
            b.epoch = b.epoch.saturating_add(1);
            effects.push(BrokerEffect::Capacity(b.epoch, CapacityCause::Change));
            effects
        }
        (BrokerState::Open(b) | BrokerState::Closing(b), BrokerEvent::Abandoned(id)) => {
            let Some(slot) = b.slots.iter_mut().find(|s| s.id() == Some(id)) else {
                return vec![];
            };
            let (owner, bytes, working) = match *slot {
                Slot::Working(owner, bytes, _) | Slot::RetiringWork(owner, bytes) => (owner, bytes.gpu, true),
                Slot::Texture(owner, bytes, ..) | Slot::RetiringTexture(owner, bytes, _) => (owner, bytes, false),
                Slot::Empty | Slot::Abandoned(..) => return vec![],
            };
            *slot = Slot::Abandoned(owner, bytes);
            let mut effects = vec![BrokerEffect::Released(owner.ticket), BrokerEffect::Abandoned(id)];
            if working {
                b.epoch = b.epoch.saturating_add(1);
                effects.push(BrokerEffect::Capacity(b.epoch, CapacityCause::NonProgress));
            }
            effects
        }
        (
            state @ (BrokerState::Open(..) | BrokerState::Closing(..)),
            event @ (BrokerEvent::Released(id) | BrokerEvent::Teardown(id)),
        ) => {
            let effects = match state {
                BrokerState::Open(b) | BrokerState::Closing(b) => {
                    if matches!(event, BrokerEvent::Teardown(..))
                        == matches!(b.slots.iter().find(|s| s.id() == Some(id)), Some(Slot::Abandoned(..)))
                    {
                        released(b, id)
                    } else {
                        vec![]
                    }
                }
                BrokerState::Closed => vec![],
            };
            if matches!(state,BrokerState::Closing(b) if b.slots.iter().all(|s|matches!(s,Slot::Empty))) {
                *state = BrokerState::Closed;
            }
            effects
        }
        (state @ BrokerState::Open(..), BrokerEvent::Close) => {
            let previous = std::mem::replace(state, BrokerState::Closed);
            match previous {
                BrokerState::Open(mut b) => {
                    let effects = b.slots.iter_mut().flat_map(retire).collect();
                    if b.slots.iter().any(|s| !matches!(s, Slot::Empty)) {
                        *state = BrokerState::Closing(b);
                    }
                    effects
                }
                BrokerState::Closing(..) | BrokerState::Closed => vec![],
            }
        }
        (
            BrokerState::Closing(..) | BrokerState::Closed,
            BrokerEvent::Mounted(..) | BrokerEvent::Reuse(..) | BrokerEvent::Resize { .. } | BrokerEvent::Close,
        )
        | (
            BrokerState::Closed,
            BrokerEvent::Uploaded(..)
            | BrokerEvent::Retire(..)
            | BrokerEvent::Released(..)
            | BrokerEvent::Abandoned(..)
            | BrokerEvent::Teardown(..),
        ) => {
            vec![]
        }
    }
}
