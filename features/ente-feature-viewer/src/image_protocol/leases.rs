//! Move-only ownership across worker, upload completion and GPU retirement.
use super::{
    ImageFailure, RecoveryCause, Request, Ticket,
    broker::{Bytes, LeaseId, MAX_LEASES},
};
use std::sync::{
    Arc,
    mpsc::{self, Receiver, SyncSender, TrySendError},
};
#[derive(Clone)]
pub(crate) struct Port {
    pub sender: SyncSender<Notice>,
    pub wake: ente_media::Wake,
    origin: Arc<()>,
}
impl Port {
    pub(crate) fn channel(wake: ente_media::Wake) -> (Self, Receiver<Notice>) {
        let (sender, inbox) = mpsc::sync_channel(2 * MAX_LEASES);
        (
            Self {
                sender,
                wake,
                origin: Arc::new(()),
            },
            inbox,
        )
    }
    pub(crate) fn teardown(&self, id: LeaseId) -> GpuTeardown {
        GpuTeardown {
            id,
            origin: self.origin.clone(),
        }
    }
    pub(crate) fn accepts(&self, acknowledgement: &GpuTeardown) -> bool {
        Arc::ptr_eq(&self.origin, &acknowledgement.origin)
    }
}
/// Issued only after abandonment is consumed; acknowledge after device teardown.
#[derive(Debug)]
pub struct GpuTeardown {
    id: LeaseId,
    origin: Arc<()>,
}
impl GpuTeardown {
    pub fn id(&self) -> LeaseId {
        self.id
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Complete,
    Provisional,
}
pub(crate) enum Notice {
    Uploaded {
        id: LeaseId,
        ticket: Ticket,
        coverage: Request,
        quality: Quality,
    },
    Released(LeaseId),
    UploadAbandoned {
        id: LeaseId,
        ticket: Ticket,
    },
    Abandoned(LeaseId),
    Failed {
        id: LeaseId,
        ticket: Ticket,
        failure: ImageFailure,
    },
}
/// Compose the queue-only Rune scheduler with a fallible observer.
/// `schedule` must only enqueue a poll; application hooks belong in `observer`.
pub fn wake_after_schedule(schedule: ente_media::Wake, observer: ente_media::Wake) -> ente_media::Wake {
    std::sync::Arc::new(move || {
        schedule();
        observer();
    })
}
pub(crate) fn isolate<T>(f: impl FnOnce() -> T) -> Option<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(value) => Some(value),
        Err(payload) => {
            if let Err(nested) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(nested);
            }
            None
        }
    }
}
fn publish(port: &Port, notice: Notice) {
    // At most two notices per admitted lease; disconnected means the runner is gone.
    let sent = port.sender.try_send(notice);
    debug_assert!(
        !matches!(&sent, Err(TrySendError::Full(..))),
        "ownership notice queue exceeded its producer bound"
    );
    if sent.is_ok() {
        let _ = isolate(|| (port.wake)());
    }
}
/// Sent before allocation. Dropping it after worker exit refunds even a failed/unused command.
pub struct WorkPermit {
    ticket: Ticket,
    id: LeaseId,
    limits: Bytes,
    // Option exists solely to move the sender out of a Drop type during GPU transfer.
    sender: Option<Port>,
}
impl WorkPermit {
    pub(crate) fn new(ticket: Ticket, id: LeaseId, sender: Port, limits: Bytes) -> Self {
        Self {
            ticket,
            id,
            limits,
            sender: Some(sender),
        }
    }
    pub fn own<T>(self, value: T) -> WorkResource<T> {
        WorkResource {
            value: CpuPayload(Some(value)),
            permit: self,
        }
    }
    pub fn limits(&self) -> Bytes {
        self.limits
    }
    pub fn failed(mut self, mut failure: ImageFailure) {
        // Capacity is decided before admission; an owned worker cannot wake on its own refund.
        if failure == ImageFailure::Recoverable(RecoveryCause::Capacity) {
            failure = ImageFailure::Recoverable(RecoveryCause::Infrastructure);
        }
        if let Some(sender) = self.sender.take() {
            publish(
                &sender,
                Notice::Failed {
                    id: self.id,
                    ticket: self.ticket,
                    failure,
                },
            );
        }
    }
}
impl Drop for WorkPermit {
    fn drop(&mut self) {
        if let Some(sender) = &self.sender {
            publish(
                sender,
                Notice::Failed {
                    id: self.id,
                    ticket: self.ticket,
                    failure: ImageFailure::Recoverable(RecoveryCause::Infrastructure),
                },
            );
        }
    }
}
// Option permits extracting a payload from its Drop guard.
struct CpuPayload<T>(Option<T>);
impl<T> Drop for CpuPayload<T> {
    fn drop(&mut self) {
        if let Some(value) = self.0.take() {
            if std::thread::panicking() {
                let _ = isolate(|| drop(value));
            } else {
                drop(value);
            }
        }
    }
}
/// Field order ensures the payload drops BEFORE the permit publishes worker release.
pub struct WorkResource<T> {
    value: CpuPayload<T>,
    permit: WorkPermit,
}
impl<T> WorkResource<T> {
    pub fn value(&self) -> &T {
        match &self.value.0 {
            Some(value) => value,
            None => unreachable!("CPU payload transfers exactly once"),
        }
    }
    pub fn failed(self, failure: ImageFailure) {
        let Self { value, permit } = self;
        drop(value);
        permit.failed(failure);
    }
    /// Invoke only after upload/staging completion. No decoded CPU owner survives this transfer.
    pub fn uploaded<U>(self, texture: U, coverage: Request, quality: Quality) -> GpuResource<U> {
        let Self { mut value, mut permit } = self;
        let value = match value.0.take() {
            Some(value) => value,
            None => unreachable!("CPU payload transfers exactly once"),
        };
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(value))) {
            // CPU unwinding has stopped: a second destructor panic gets its own boundary.
            if isolate(|| drop(texture)).is_some() {
                permit.failed(ImageFailure::Recoverable(RecoveryCause::Infrastructure));
            } else if let Some(sender) = permit.sender.take() {
                publish(
                    &sender,
                    Notice::UploadAbandoned {
                        id: permit.id,
                        ticket: permit.ticket,
                    },
                );
            }
            std::panic::resume_unwind(payload);
        }
        let sender = permit.sender.take();
        if let Some(sender) = sender {
            publish(
                &sender,
                Notice::Uploaded {
                    id: permit.id,
                    ticket: permit.ticket,
                    coverage,
                    quality,
                },
            );
            GpuResource {
                value: Some(texture),
                id: permit.id,
                sender,
            }
        } else {
            unreachable!("work permit transfers exactly once")
        }
    }
}
/// GPU-only owner; dropping it without retirement confirmation keeps its charge.
pub struct GpuResource<T> {
    value: Option<T>,
    id: LeaseId,
    sender: Port,
}
impl<T> GpuResource<T> {
    pub fn id(&self) -> LeaseId {
        self.id
    }
    pub fn value(&self) -> &T {
        match &self.value {
            Some(value) => value,
            None => unreachable!("GPU owner moves into retirement before its value is taken"),
        }
    }
    /// Remove from every draw first, then carry this owner in an encoder-completion callback.
    pub fn retire(self) -> GpuRetirement<T> {
        GpuRetirement(self)
    }
    fn dispose(value: Option<T>) -> bool {
        if std::thread::panicking() {
            isolate(|| drop(value)).is_some()
        } else {
            drop(value);
            true
        }
    }
}
/// The armed notice survives a foreign texture destructor unwinding.
struct GpuSettlement<'a> {
    port: &'a Port,
    notice: Option<Notice>,
}
impl Drop for GpuSettlement<'_> {
    fn drop(&mut self) {
        if let Some(notice) = self.notice.take() {
            publish(self.port, notice);
        }
    }
}
impl<T> Drop for GpuResource<T> {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
            let _settlement = GpuSettlement {
                port: &self.sender,
                notice: Some(Notice::Abandoned(self.id)),
            };
            let _ = Self::dispose(Some(value));
        }
    }
}
pub struct GpuRetirement<T>(GpuResource<T>);
impl<T> GpuRetirement<T> {
    /// Called by GPU completion (or confirmed device teardown), never logical cancellation.
    pub fn complete(mut self) {
        let mut settlement = GpuSettlement {
            port: &self.0.sender,
            notice: Some(Notice::Abandoned(self.0.id)),
        };
        if GpuResource::dispose(self.0.value.take()) {
            settlement.notice = Some(Notice::Released(self.0.id));
        }
    }
}
