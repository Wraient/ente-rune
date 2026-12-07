//! Renderer-neutral publisher. Every broker answer and wake uses the ordered delivery boundary.
use super::{
    broker::*,
    leases::{GpuTeardown, Notice, Port, Quality, WorkPermit, isolate},
    *,
};
use std::{collections::VecDeque, sync::mpsc::Receiver};
pub enum HostEffect {
    Decode {
        image: usize,
        ticket: Ticket,
        request: Request,
        plan: BoundedPlan,
        permit: WorkPermit,
    },
    Upload {
        image: usize,
        ticket: Ticket,
        id: LeaseId,
    },
    RetireWork(Ticket, LeaseId),
    RetireTexture(LeaseId),
    AbandonedTexture(GpuTeardown),
    ResizeRefused,
    ReleaseSource(SourceLease),
    Rebuild(usize),
    Recovery {
        image: usize,
        cause: RecoveryCause,
    },
}
#[derive(Debug, PartialEq, Eq)]
pub enum RunnerError {
    InvalidImage,
    DuplicateGeneration,
}
enum Pending {
    Uploaded {
        id: LeaseId,
        ticket: Ticket,
        coverage: Request,
        quality: Quality,
    },
    Image(usize, ImageEvent),
    Broker(BrokerEvent),
}
pub struct MediaRunner<E = fn(usize, BoundedPlan) -> Option<Bytes>> {
    state: ViewerMediaState,
    generations: [u64; 4],
    current: usize,
    estimate: E,
    port: Port,
    notices: Receiver<Notice>,
    abandoned: Vec<(LeaseId, Ticket)>,
}
impl<E: Fn(usize, BoundedPlan) -> Option<Bytes>> MediaRunner<E> {
    /// estimate includes codec/input/staging peak; the legacy decoder remains unbounded.
    /// wake must enqueue a poll before fallible hooks (use leases::wake_after_schedule).
    /// An opaque callback that panics before scheduling violates this contract.
    pub fn new(
        sources: [SourceLease; 4],
        current: usize,
        viewport: Extent,
        workspace: u64,
        estimate: E,
        wake: ente_media::Wake,
    ) -> Result<Self, RunnerError> {
        if current >= 4 {
            return Err(RunnerError::InvalidImage);
        }
        let generations = std::array::from_fn(|i| sources[i].generation);
        if generations
            .iter()
            .enumerate()
            .any(|(i, g)| generations[..i].contains(g))
        {
            return Err(RunnerError::DuplicateGeneration);
        }
        let (port, notices) = Port::channel(wake);
        Ok(Self {
            state: ViewerMediaState {
                images: sources.map(|source| ImageState::Dormant {
                    source,
                    fallback: FallbackState::Primary,
                }),
                broker: BrokerState::new(viewport, workspace),
                indexes: std::array::from_fn(|_| index::IndexState::Retired),
            },
            generations,
            current,
            estimate,
            port,
            notices,
            abandoned: Vec::new(),
        })
    }
    pub fn image(&self, index: usize) -> Option<&ImageState> {
        self.state.images.get(index)
    }
    pub fn broker(&self) -> &BrokerState {
        &self.state.broker
    }
    fn image_for(&self, ticket: Ticket) -> Option<usize> {
        self.generations.iter().position(|g| *g == ticket.generation)
    }
    fn answer(&self, queue: &mut VecDeque<Pending>, ticket: Ticket, event: ImageEvent) {
        if let Some(image) = self.image_for(ticket) {
            queue.push_back(Pending::Image(image, event));
        }
    }
    pub fn demand(&mut self, image: usize, request: Request) -> Result<Vec<HostEffect>, RunnerError> {
        self.intent(image, ImageEvent::Demand(request))
    }
    pub fn retry(&mut self, image: usize) -> Result<Vec<HostEffect>, RunnerError> {
        self.intent(image, ImageEvent::Retry)
    }
    pub fn retire(&mut self, image: usize) -> Result<Vec<HostEffect>, RunnerError> {
        self.intent(image, ImageEvent::Retire)
    }
    fn intent(&mut self, image: usize, event: ImageEvent) -> Result<Vec<HostEffect>, RunnerError> {
        if image >= 4 {
            return Err(RunnerError::InvalidImage);
        }
        let mut effects = self.poll();
        effects.extend(self.run(VecDeque::from([Pending::Image(image, event)])));
        Ok(effects)
    }
    pub fn resize(
        &mut self,
        current: usize,
        extent: Extent,
        preview: Preview,
        request: Request,
    ) -> Result<Vec<HostEffect>, RunnerError> {
        if current >= 4 {
            return Err(RunnerError::InvalidImage);
        }
        let mut effects = self.poll();
        if matches!(self.image(current), Some(ImageState::Retired)) {
            effects.push(HostEffect::ResizeRefused);
            return Ok(effects);
        }
        // #109 (broker.rs:259): only the resized image's own texture can stay as its preview.
        let foreign = match preview {
            Preview::Empty => false,
            Preview::Retained(id) => {
                self.state.broker.by_id(id).and_then(Slot::ticket).map(|t| t.generation)
                    != Some(self.generations[current])
            }
        };
        if foreign || !self.state.broker.accepts_resize(extent, preview) {
            effects.push(HostEffect::ResizeRefused);
            return Ok(effects);
        }
        self.current = current;
        let mut queue = VecDeque::new();
        if matches!(preview, Preview::Empty) {
            queue.push_back(Pending::Image(current, ImageEvent::Yield));
        }
        queue.extend([
            Pending::Broker(BrokerEvent::Resize { extent, preview }),
            Pending::Image(current, ImageEvent::Demand(request)),
        ]);
        effects.extend(self.run(queue));
        Ok(effects)
    }
    /// The host still owns WorkResource<decoded payload>; this notification cannot refund bytes.
    pub fn decoded(&mut self, ticket: Ticket) -> Vec<HostEffect> {
        let mut effects = self.poll();
        let id = self.state.broker.by_ticket(ticket).and_then(Slot::id);
        if let (Some(image), Some(id)) = (self.image_for(ticket), id) {
            if !matches!(self.image(image), Some(ImageState::Decoding {ticket:live,..}) if *live==ticket) {
                return effects;
            }
            effects.extend(self.run(VecDeque::from([Pending::Image(
                image,
                ImageEvent::Decoded {
                    ticket,
                    decoded: DecodedLease(id.0),
                },
            )])));
        }
        effects
    }
    pub fn close(&mut self) -> Vec<HostEffect> {
        let mut queue = VecDeque::new();
        for image in 0..4 {
            queue.push_back(Pending::Image(image, ImageEvent::Retire));
        }
        queue.push_back(Pending::Broker(BrokerEvent::Close));
        let effects = self.run(queue);
        self.poll_after(effects)
    }
    /// Acknowledge only after confirmed teardown (a post-drop fence or device loss).
    pub fn release_gpu(&mut self, acknowledgement: &GpuTeardown) -> Vec<HostEffect> {
        let id = acknowledgement.id();
        // #109: a misrouted acknowledgement is a host bug; say so instead of ignoring it.
        if !self.port.accepts(acknowledgement) {
            log::warn!("viewer: ignored a foreign GPU teardown ack for lease {id:?}");
            return vec![];
        }
        if !matches!(self.state.broker.by_id(id), Some(Slot::Abandoned(..))) {
            log::warn!("viewer: ignored a GPU teardown ack for non-abandoned lease {id:?}");
            return vec![];
        }
        self.run(VecDeque::from([Pending::Broker(BrokerEvent::Teardown(id))]))
    }
    fn invalidate_texture(&self, queue: &mut VecDeque<Pending>, id: LeaseId) {
        if let Some(ticket) = self.state.broker.by_id(id).and_then(Slot::ticket) {
            self.answer(
                queue,
                ticket,
                ImageEvent::DeviceLost {
                    generation: ticket.generation,
                    texture: id.0,
                },
            );
        }
    }
    fn publication_cause(&self, ticket: Ticket, coverage: Request, quality: Quality) -> CapacityCause {
        if let Some(image) = self.image_for(ticket)
            && let Some(ImageState::Uploading { ticket: live, work }) = self.image(image)
            && *live == ticket
            && super::transition::settles(work, coverage, quality == Quality::Complete)
        {
            return CapacityCause::Change;
        }
        CapacityCause::NonProgress
    }
    /// Woken by ownership transfer/drop, never polled by an idle timer.
    pub fn poll(&mut self) -> Vec<HostEffect> {
        self.poll_after(vec![])
    }
    fn poll_after(&mut self, mut effects: Vec<HostEffect>) -> Vec<HostEffect> {
        let notices: Vec<_> = self.notices.try_iter().take(2 * MAX_LEASES).collect();
        let completed: Vec<_> = notices
            .iter()
            .filter_map(|n| match n {
                Notice::Released(id) | Notice::Abandoned(id) | Notice::UploadAbandoned { id, .. } => Some(*id),
                Notice::Uploaded { .. } | Notice::Failed { .. } => None,
            })
            .collect();
        let mut queue = VecDeque::new();
        for notice in notices {
            match notice {
                Notice::Uploaded {
                    id,
                    ticket,
                    coverage,
                    quality,
                } => {
                    if completed.contains(&id) {
                        self.answer(
                            &mut queue,
                            ticket,
                            ImageEvent::Failed {
                                ticket,
                                failure: ImageFailure::Recoverable(RecoveryCause::Renderer),
                                diagnosed_at: 0,
                            },
                        );
                    } else {
                        if let Some(image) = self.image_for(ticket)
                            && let Some(ImageState::Uploading { work, .. }) = self.image(image)
                            && let RetainedView::Mounted(view) = &work.retained
                            && completed.iter().any(|completed| completed.0 == view.0)
                        {
                            queue.push_back(Pending::Image(
                                image,
                                ImageEvent::DeviceLost {
                                    generation: work.source.generation,
                                    texture: view.0,
                                },
                            ));
                        }
                        queue.push_back(Pending::Uploaded {
                            id,
                            ticket,
                            coverage,
                            quality,
                        });
                    }
                }
                Notice::UploadAbandoned { id, ticket } => {
                    queue.push_back(Pending::Broker(BrokerEvent::Abandoned(id)));
                    self.answer(
                        &mut queue,
                        ticket,
                        ImageEvent::Failed {
                            ticket,
                            failure: ImageFailure::Recoverable(RecoveryCause::Infrastructure),
                            diagnosed_at: 0,
                        },
                    );
                }
                Notice::Failed { id, ticket, failure } => {
                    let _ = broker_step(&mut self.state.broker, BrokerEvent::Retire(id));
                    queue.push_back(Pending::Broker(BrokerEvent::Released(id)));
                    self.answer(
                        &mut queue,
                        ticket,
                        ImageEvent::Failed {
                            ticket,
                            failure,
                            diagnosed_at: 0,
                        },
                    );
                }
                notice @ (Notice::Released(id) | Notice::Abandoned(id)) => {
                    // Capture the ticket before settlement can free the slot.
                    let ticket = self.state.broker.by_id(id).and_then(Slot::ticket);
                    let _ = broker_step(&mut self.state.broker, BrokerEvent::Retire(id));
                    match notice {
                        Notice::Released(..) => {
                            queue.push_back(Pending::Broker(BrokerEvent::Released(id)));
                            if let Some(ticket) = ticket {
                                self.answer(
                                    &mut queue,
                                    ticket,
                                    ImageEvent::DeviceLost {
                                        generation: ticket.generation,
                                        texture: id.0,
                                    },
                                );
                            }
                        }
                        Notice::Abandoned(..) => {
                            queue.push_back(Pending::Broker(BrokerEvent::Abandoned(id)));
                            if let Some(ticket) = ticket {
                                debug_assert!(!self.abandoned.iter().any(|(pending, _)| *pending == id));
                                debug_assert!(self.abandoned.len() < MAX_LEASES);
                                self.abandoned.push((id, ticket));
                            }
                        }
                        Notice::Uploaded { .. } | Notice::Failed { .. } | Notice::UploadAbandoned { .. } => {
                            unreachable!("retirement notice")
                        }
                    }
                }
            }
        }
        effects.extend(self.run(queue));
        effects.retain(|e| !matches!(e, HostEffect::RetireTexture(id) if completed.contains(id)));
        effects
    }
    fn observe_publication(&mut self, image: usize, before: u64, epoch: u64) {
        let work = match &mut self.state.images[image] {
            ImageState::Reserving { work, .. }
            | ImageState::Decoding { work, .. }
            | ImageState::Uploading { work, .. }
            | ImageState::Superseding { work, .. }
            | ImageState::Yielding { work, .. } => Some(work),
            ImageState::Recoverable {
                work,
                cause: RecoveryCause::RefinementPending,
            } => Some(work),
            ImageState::Dormant { .. }
            | ImageState::Visible { .. }
            | ImageState::Recoverable { .. }
            | ImageState::Unsupported { .. }
            | ImageState::Undecodable { .. }
            | ImageState::Exhausted { .. }
            | ImageState::Retired => None,
        };
        if let Some(work) = work
            && !work.capacity.accepts(before)
        {
            work.capacity.observe(epoch);
        }
    }
    fn run(&mut self, mut queue: VecDeque<Pending>) -> Vec<HostEffect> {
        let mut output = vec![];
        while let Some(pending) = queue.pop_front() {
            match pending {
                Pending::Uploaded {
                    id,
                    ticket,
                    coverage,
                    quality,
                } => {
                    let cause = self.publication_cause(ticket, coverage, quality);
                    if let Some(image) = self.image_for(ticket) {
                        let lease = TextureLease(id.0, coverage);
                        let result = match quality {
                            Quality::Complete => UploadState::Complete(lease),
                            Quality::Provisional => UploadState::Provisional(lease),
                        };
                        queue.push_front(Pending::Image(image, ImageEvent::Uploaded { ticket, result }));
                    }
                    queue.push_front(Pending::Broker(BrokerEvent::Uploaded(id, cause)));
                }
                Pending::Image(image, event) => {
                    let effects = deliver(&mut self.state.images[image], event, self.state.broker.epoch());
                    for effect in effects {
                        match effect {
                            ImageEffect::Reserve { ticket, plan } => {
                                match isolate(|| (self.estimate)(image, plan)).flatten() {
                                    Some(bytes) => {
                                        let role = if image == self.current {
                                            Role::Current
                                        } else {
                                            Role::Prefetch
                                        };
                                        let reserve = Pending::Broker(BrokerEvent::Reserve {
                                            ticket,
                                            plan,
                                            bytes,
                                            role,
                                        });
                                        if role == Role::Current {
                                            queue.push_front(reserve);
                                        } else {
                                            queue.push_back(reserve);
                                        }
                                    }
                                    None => queue.push_back(Pending::Image(
                                        image,
                                        ImageEvent::Failed {
                                            ticket,
                                            failure: ImageFailure::Recoverable(RecoveryCause::Infrastructure),
                                            diagnosed_at: self.state.broker.epoch(),
                                        },
                                    )),
                                }
                            }
                            ImageEffect::Decode {
                                ticket,
                                request,
                                plan,
                                lease,
                                source_generation: _,
                            } => {
                                if let Some(slot) = self.state.broker.by_id(LeaseId(lease.0)) {
                                    output.push(HostEffect::Decode {
                                        image,
                                        ticket,
                                        request,
                                        plan,
                                        permit: WorkPermit::new(
                                            ticket,
                                            LeaseId(lease.0),
                                            self.port.clone(),
                                            slot.bytes(),
                                        ),
                                    });
                                }
                            }
                            ImageEffect::Upload { ticket, decoded } => output.push(HostEffect::Upload {
                                image,
                                ticket,
                                id: LeaseId(decoded.0),
                            }),
                            ImageEffect::Retire(ticket) => {
                                if let Some(id) = self.state.broker.by_ticket(ticket).and_then(Slot::id) {
                                    queue.push_back(Pending::Broker(BrokerEvent::Retire(id)));
                                } else {
                                    queue.push_back(Pending::Image(image, ImageEvent::Released { ticket }));
                                }
                            }
                            ImageEffect::Release(Lease::Source(source)) => {
                                output.push(HostEffect::ReleaseSource(source));
                            }
                            ImageEffect::Release(
                                Lease::Media(MediaLease(id))
                                | Lease::Decoded(DecodedLease(id))
                                | Lease::Texture(TextureLease(id, ..)),
                            ) => queue.push_back(Pending::Broker(BrokerEvent::Retire(LeaseId(id)))),
                            ImageEffect::Rebuild => output.push(HostEffect::Rebuild(image)),
                            ImageEffect::ShowRecovery(cause) => output.push(HostEffect::Recovery { image, cause }),
                        }
                    }
                    let mounted = match &self.state.images[image] {
                        ImageState::Visible { view, .. } => Some(BrokerEvent::Reuse(LeaseId(view.0))),
                        ImageState::Recoverable {
                            work:
                                Work {
                                    retained: RetainedView::Mounted(view),
                                    request,
                                    ..
                                },
                            ..
                        } => Some(if view.1.covers(*request) {
                            BrokerEvent::Reuse(LeaseId(view.0))
                        } else {
                            BrokerEvent::Mounted(LeaseId(view.0))
                        }),
                        ImageState::Dormant { .. }
                        | ImageState::Reserving { .. }
                        | ImageState::Decoding { .. }
                        | ImageState::Uploading { .. }
                        | ImageState::Superseding { .. }
                        | ImageState::Yielding { .. }
                        | ImageState::Recoverable { .. }
                        | ImageState::Unsupported { .. }
                        | ImageState::Undecodable { .. }
                        | ImageState::Exhausted { .. }
                        | ImageState::Retired => None,
                    };
                    if let Some(event) = mounted
                        && image == self.current
                    {
                        queue.push_back(Pending::Broker(event));
                    }
                }
                Pending::Broker(event) => {
                    let teardown = if let BrokerEvent::Teardown(id) = event {
                        Some(id)
                    } else {
                        None
                    };
                    let origin = match event {
                        BrokerEvent::Uploaded(id, _)
                        | BrokerEvent::Mounted(id)
                        | BrokerEvent::Reuse(id)
                        | BrokerEvent::Released(id)
                        | BrokerEvent::Abandoned(id)
                        | BrokerEvent::Teardown(id) => self.state.broker.by_id(id).and_then(Slot::ticket),
                        BrokerEvent::Reserve { .. }
                        | BrokerEvent::Retire(..)
                        | BrokerEvent::Resize { .. }
                        | BrokerEvent::Close => None,
                    };
                    let before = self.state.broker.epoch();
                    let effects = broker_step(&mut self.state.broker, event);
                    if let Some(id) = teardown
                        && let Some(position) = self.abandoned.iter().position(|(pending, _)| *pending == id)
                    {
                        let (_, ticket) = self.abandoned.remove(position);
                        if let Some(image) = self.image_for(ticket) {
                            queue.push_front(Pending::Image(
                                image,
                                ImageEvent::DeviceLost {
                                    generation: ticket.generation,
                                    texture: id.0,
                                },
                            ));
                        }
                    }
                    for effect in effects {
                        match effect {
                            BrokerEffect::Granted(ticket, id) => self.answer(
                                &mut queue,
                                ticket,
                                ImageEvent::Granted {
                                    ticket,
                                    lease: MediaLease(id.0),
                                },
                            ),
                            BrokerEffect::Refused { ticket, reason, epoch } => {
                                let event = match reason {
                                    Refusal::Capacity => ImageEvent::ResourceLimited { ticket, epoch },
                                    Refusal::Invalid | Refusal::Exhausted | Refusal::Closed => ImageEvent::Failed {
                                        ticket,
                                        failure: ImageFailure::Recoverable(RecoveryCause::Infrastructure),
                                        diagnosed_at: epoch,
                                    },
                                };
                                self.answer(&mut queue, ticket, event);
                            }
                            BrokerEffect::RetireWork(ticket, id) => {
                                if let Some(image) = self.image_for(ticket)
                                    && let Some(ImageState::Decoding { work, .. } | ImageState::Uploading { work, .. }) =
                                        self.image(image)
                                {
                                    queue.push_front(Pending::Image(image, ImageEvent::Demand(work.request)));
                                    queue.push_front(Pending::Image(image, ImageEvent::Yield));
                                }
                                output.push(HostEffect::RetireWork(ticket, id));
                            }
                            BrokerEffect::RetireTexture(id) => {
                                self.invalidate_texture(&mut queue, id);
                                output.push(HostEffect::RetireTexture(id));
                            }
                            BrokerEffect::Abandoned(id) => {
                                output.push(HostEffect::AbandonedTexture(self.port.teardown(id)));
                            }
                            BrokerEffect::Released(ticket) => {
                                self.answer(&mut queue, ticket, ImageEvent::Released { ticket });
                            }
                            BrokerEffect::Capacity(epoch, cause) => {
                                let current = self.current;
                                let mut deferred = VecDeque::new();
                                let mut kept = VecDeque::new();
                                while let Some(pending) = queue.pop_front() {
                                    match pending {
                                        Pending::Broker(BrokerEvent::Reserve {
                                            role: Role::Prefetch, ..
                                        }) => deferred.push_back(pending),
                                        pending => kept.push_back(pending),
                                    }
                                }
                                queue = kept;
                                for image in std::iter::once(current).chain((0..4).filter(|i| *i != current)) {
                                    if before != epoch
                                        && (cause == CapacityCause::NonProgress
                                            || origin.is_some_and(|ticket| self.image_for(ticket) == Some(image)))
                                    {
                                        self.observe_publication(image, before, epoch);
                                    }
                                    queue.push_back(Pending::Image(image, ImageEvent::CapacityAvailable(epoch)));
                                }
                                queue.extend(deferred);
                            }
                        }
                    }
                }
            }
        }
        output
    }
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
