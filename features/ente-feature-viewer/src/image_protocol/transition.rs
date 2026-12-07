use super::*;

fn work(source: SourceLease, request: Request, fallback: FallbackState, retained: RetainedView) -> Work {
    let plan = match fallback {
        FallbackState::Primary => BoundedPlan {
            backend: Backend::Native,
            extent: request.extent(),
        },
        FallbackState::Refining { backend, .. } => BoundedPlan {
            backend,
            extent: request.extent(),
        },
    };
    Work {
        source,
        request,
        fallback,
        retained,
        plan,
        capacity: CapacityEpoch::Unseen,
    }
}
fn compatible(request: Request, coverage: Request) -> bool {
    match (request, coverage) {
        (Request::Fit(..), Request::Fit(..)) => true,
        (Request::Region { rect: r, level: a, .. }, Request::Region { rect: q, level: b, .. }) => r == q && a == b,
        (Request::Fit(..), Request::Region { .. }) | (Request::Region { .. }, Request::Fit(..)) => false,
    }
}
fn sharper(old: Request, incoming: Request) -> bool {
    old.covers(incoming) && !incoming.covers(old)
}
pub(super) fn settles(work: &Work, coverage: Request, complete: bool) -> bool {
    complete
        && compatible(work.request, coverage)
        && work.plan.extent == work.request.extent()
        && (matches!((work.request, coverage), (Request::Fit(..), Request::Fit(..))) || coverage.covers(work.request))
        && match &work.retained {
            RetainedView::Empty => true,
            RetainedView::Mounted(old) => !sharper(old.1, coverage),
        }
}
fn replan(mut work: Work) -> Work {
    work.plan.extent = work.request.extent();
    work
}
fn clear_view(source: u64, view: &mut RetainedView, generation: u64, texture: u64) -> Vec<ImageEffect> {
    match view {
        RetainedView::Mounted(lease) if source == generation && lease.0 == texture => {
            release(std::mem::replace(view, RetainedView::Empty))
        }
        RetainedView::Empty | RetainedView::Mounted(..) => vec![],
    }
}
fn clear_retained(state: &mut ImageState, generation: u64, texture: u64) -> Vec<ImageEffect> {
    use ImageState as S;
    match state {
        S::Reserving { work, .. }
        | S::Decoding { work, .. }
        | S::Uploading { work, .. }
        | S::Superseding { work, .. }
        | S::Yielding { work, .. }
        | S::Recoverable { work, .. }
        | S::Exhausted { work } => clear_view(work.source.generation, &mut work.retained, generation, texture),
        S::Unsupported { source, retained, .. } => clear_view(source.generation, retained, generation, texture),
        S::Dormant { .. } | S::Visible { .. } | S::Undecodable { .. } | S::Retired => vec![],
    }
}
fn reserve(mut work: Work) -> (ImageState, Vec<ImageEffect>) {
    let ticket = Ticket {
        generation: work.source.generation,
        attempt: work.source.next_attempt,
    };
    work.source.next_attempt = match work.source.next_attempt.checked_add(1) {
        Some(next) => next,
        None => {
            return (
                ImageState::Exhausted { work },
                vec![ImageEffect::ShowRecovery(RecoveryCause::AttemptExhausted)],
            );
        }
    };
    let effect = ImageEffect::Reserve {
        ticket,
        plan: work.plan,
    };
    (ImageState::Reserving { ticket, work }, vec![effect])
}
fn release(view: RetainedView) -> Vec<ImageEffect> {
    match view {
        RetainedView::Empty => vec![],
        RetainedView::Mounted(texture) => vec![ImageEffect::Release(Lease::Texture(texture)), ImageEffect::Rebuild],
    }
}
// Electron 82415ed: web/packages/gallery/services/convert-core.ts:29-51
// continues from desktop conversion failure to native HEIC or heicToJPEG.
fn choices(fallback: FallbackState, format: MediaFormat) -> BackendChoices {
    match fallback {
        FallbackState::Primary => match format {
            MediaFormat::Heif => BackendChoices::Then(Backend::Converter, Backend::Heif),
            MediaFormat::Raw | MediaFormat::Avif | MediaFormat::Other => BackendChoices::Next(Backend::Converter),
        },
        FallbackState::Refining { remaining, .. } => remaining,
    }
}
fn unsupported(mut work: Work, format: MediaFormat) -> (ImageState, Vec<ImageEffect>) {
    match choices(work.fallback, work.source.format) {
        BackendChoices::Next(backend) | BackendChoices::Then(backend, ..) => {
            let remaining = match choices(work.fallback, work.source.format) {
                BackendChoices::Then(.., last) => BackendChoices::Next(last),
                BackendChoices::Next(..) | BackendChoices::Exhausted => BackendChoices::Exhausted,
            };
            work.plan.backend = backend;
            work.fallback = FallbackState::Refining { backend, remaining };
            reserve(work)
        }
        BackendChoices::Exhausted => (
            ImageState::Unsupported {
                source: work.source,
                retained: work.retained,
                format,
            },
            vec![],
        ),
    }
}
fn limited(mut work: Work, epoch: u64) -> (ImageState, Vec<ImageEffect>) {
    work.capacity.observe(epoch);
    let Extent { width, height } = work.plan.extent;
    if width <= 1 && height <= 1 {
        let cause = RecoveryCause::Capacity;
        return (
            ImageState::Recoverable { work, cause },
            vec![ImageEffect::ShowRecovery(cause)],
        );
    }
    work.plan.extent = Extent {
        width: width.div_ceil(2),
        height: height.div_ceil(2),
    };
    reserve(work)
}
fn failed(work: Work, failure: ImageFailure) -> (ImageState, Vec<ImageEffect>) {
    match failure {
        ImageFailure::Unsupported(format) => unsupported(work, format),
        ImageFailure::Undecodable => match choices(work.fallback, work.source.format) {
            BackendChoices::Next(..) | BackendChoices::Then(..) => unsupported(work, MediaFormat::Other),
            BackendChoices::Exhausted => (ImageState::Undecodable { source: work.source }, release(work.retained)),
        },
        ImageFailure::Recoverable(cause) => (
            ImageState::Recoverable { work, cause },
            vec![ImageEffect::ShowRecovery(cause)],
        ),
    }
}
fn retire(state: ImageState) -> Vec<ImageEffect> {
    use ImageState as S;
    let (source, retained, mut effects) = match state {
        S::Dormant { source, .. } | S::Undecodable { source } => (source, RetainedView::Empty, vec![]),
        S::Unsupported { source, retained, .. } => (source, retained, vec![]),
        S::Visible { source, view, .. } => (source, RetainedView::Mounted(view), vec![]),
        S::Reserving { ticket, work } | S::Decoding { ticket, work } | S::Uploading { ticket, work } => {
            (work.source, work.retained, vec![ImageEffect::Retire(ticket)])
        }
        S::Superseding { work, .. }
        | S::Yielding { work, .. }
        | S::Recoverable { work, .. }
        | S::Exhausted { work } => (work.source, work.retained, vec![]),
        S::Retired => return vec![],
    };
    effects.extend(release(retained));
    effects.push(ImageEffect::Release(Lease::Source(source)));
    effects
}

/// Pure protocol transitions. Unhandled pairs are deliberate skeleton no-ops; ignored
/// acceptance tests name work requiring the future planner/broker/renderer.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn step(state: &mut ImageState, event: ImageEvent) -> Vec<ImageEffect> {
    use ImageEvent as E;
    use ImageState as S;
    let current = std::mem::replace(state, S::Retired);
    let (next, effects) = match (current, event) {
        (S::Recoverable { mut work, cause }, E::DeviceLost { generation, texture }) => {
            let mut effects = clear_view(work.source.generation, &mut work.retained, generation, texture);
            if effects.is_empty() {
                (S::Recoverable { work, cause }, effects)
            } else {
                let (next, reserve) = reserve(replan(work));
                effects.extend(reserve);
                (next, effects)
            }
        }
        (
            mut state @ (S::Reserving { .. }
            | S::Decoding { .. }
            | S::Uploading { .. }
            | S::Superseding { .. }
            | S::Yielding { .. }
            | S::Exhausted { .. }
            | S::Unsupported { .. }),
            E::DeviceLost { generation, texture },
        ) => {
            let effects = clear_retained(&mut state, generation, texture);
            (state, effects)
        }

        (
            S::Visible {
                source,
                request,
                fallback,
                view,
            },
            E::DeviceLost { generation, texture },
        ) if source.generation == generation && view.0 == texture => {
            let mut effects = release(RetainedView::Mounted(view));
            let (next, reserve) = reserve(work(source, request, fallback, RetainedView::Empty));
            effects.extend(reserve);
            (next, effects)
        }
        (
            S::Unsupported {
                source,
                retained,
                format,
            },
            E::Yield,
        ) => (
            S::Unsupported {
                source,
                retained: RetainedView::Empty,
                format,
            },
            release(retained),
        ),
        (S::Exhausted { mut work }, E::Yield) => {
            let effects = release(std::mem::replace(&mut work.retained, RetainedView::Empty));
            (S::Exhausted { work }, effects)
        }
        (S::Dormant { source, fallback }, E::Demand(request)) => {
            reserve(work(source, request, fallback, RetainedView::Empty))
        }
        (
            S::Visible {
                source,
                request: old,
                fallback,
                view,
            },
            E::Demand(request),
        ) if !old.covers(request) && !view.1.covers(request) => {
            reserve(work(source, request, fallback, RetainedView::Mounted(view)))
        }
        // #109 (runner.rs:152): a resize the mounted texture still covers records the new Fit
        // intent, so recovery after losing that texture replans this request, not an old one.
        (
            S::Visible {
                source, fallback, view, ..
            },
            E::Demand(request),
        ) => (
            S::Visible {
                source,
                request,
                fallback,
                view,
            },
            vec![],
        ),
        (
            S::Reserving { ticket, work } | S::Decoding { ticket, work } | S::Uploading { ticket, work },
            E::Demand(request),
        ) if work.request != request => (
            S::Superseding {
                retiring: ticket,
                next: request,
                work,
            },
            vec![ImageEffect::Retire(ticket)],
        ),
        (S::Superseding { retiring, work, .. } | S::Yielding { retiring, work }, E::Demand(next)) => {
            (S::Superseding { retiring, next, work }, vec![])
        }
        (S::Recoverable { work: old, .. }, E::Demand(request)) if old.request != request => {
            reserve(work(old.source, request, old.fallback, old.retained))
        }
        (S::Recoverable { work: old, .. }, E::Retry) => reserve(replan(old)),
        (S::Reserving { ticket: live, work }, E::Granted { ticket, lease }) if live == ticket => {
            let effect = ImageEffect::Decode {
                ticket,
                source_generation: work.source.generation,
                request: work.request,
                plan: work.plan,
                lease,
            };
            (S::Decoding { ticket, work }, vec![effect])
        }
        (
            s @ (S::Dormant { .. }
            | S::Reserving { .. }
            | S::Decoding { .. }
            | S::Uploading { .. }
            | S::Visible { .. }
            | S::Superseding { .. }
            | S::Yielding { .. }
            | S::Recoverable { .. }
            | S::Unsupported { .. }
            | S::Exhausted { .. }
            | S::Undecodable { .. }
            | S::Retired),
            E::Granted { lease, .. },
        ) => (s, vec![ImageEffect::Release(Lease::Media(lease))]),
        (S::Decoding { ticket: live, work }, E::Decoded { ticket, decoded }) if live == ticket => (
            S::Uploading { ticket, work },
            vec![ImageEffect::Upload { ticket, decoded }],
        ),
        (
            s @ (S::Dormant { .. }
            | S::Reserving { .. }
            | S::Decoding { .. }
            | S::Uploading { .. }
            | S::Visible { .. }
            | S::Superseding { .. }
            | S::Yielding { .. }
            | S::Recoverable { .. }
            | S::Unsupported { .. }
            | S::Exhausted { .. }
            | S::Undecodable { .. }
            | S::Retired),
            E::Decoded { decoded, .. },
        ) => (s, vec![ImageEffect::Release(Lease::Decoded(decoded))]),
        (S::Uploading { ticket: live, work }, E::Uploaded { ticket, result }) if live == ticket => {
            let complete = matches!(result, UploadState::Complete(..));
            let incoming = match result {
                UploadState::Complete(view) | UploadState::Provisional(view) => view,
            };
            if !compatible(work.request, incoming.1) {
                (
                    S::Recoverable {
                        work,
                        cause: RecoveryCause::Renderer,
                    },
                    vec![
                        ImageEffect::Release(Lease::Texture(incoming)),
                        ImageEffect::Rebuild,
                        ImageEffect::ShowRecovery(RecoveryCause::Renderer),
                    ],
                )
            } else {
                let complete = settles(&work, incoming.1, complete);
                // Coverage belongs to the uploaded bundle, not the requested decode plan.
                // Do not publish a reduced result over a sharper retained preview.
                let (retained, effects, complete) = match work.retained {
                    RetainedView::Mounted(old) if sharper(old.1, incoming.1) => (
                        RetainedView::Mounted(old),
                        vec![ImageEffect::Release(Lease::Texture(incoming))],
                        false,
                    ),
                    old @ (RetainedView::Empty | RetainedView::Mounted(..)) => {
                        let mut effects = match old {
                            RetainedView::Empty => vec![],
                            RetainedView::Mounted(old) => vec![ImageEffect::Release(Lease::Texture(old))],
                        };
                        effects.push(ImageEffect::Rebuild);
                        (RetainedView::Mounted(incoming), effects, complete)
                    }
                };
                let next = match retained {
                    RetainedView::Mounted(view) if complete => S::Visible {
                        source: work.source,
                        request: work.request,
                        fallback: work.fallback,
                        view,
                    },
                    retained @ (RetainedView::Empty | RetainedView::Mounted(..)) => S::Recoverable {
                        work: Work { retained, ..work },
                        cause: RecoveryCause::RefinementPending,
                    },
                };
                (next, effects)
            }
        }
        (
            s @ (S::Dormant { .. }
            | S::Reserving { .. }
            | S::Decoding { .. }
            | S::Uploading { .. }
            | S::Visible { .. }
            | S::Superseding { .. }
            | S::Yielding { .. }
            | S::Recoverable { .. }
            | S::Unsupported { .. }
            | S::Exhausted { .. }
            | S::Undecodable { .. }
            | S::Retired),
            E::Uploaded { result, .. },
        ) => {
            let texture = match result {
                UploadState::Complete(view) | UploadState::Provisional(view) => view,
            };
            (s, vec![ImageEffect::Release(Lease::Texture(texture))])
        }
        (
            S::Reserving { ticket: live, work }
            | S::Decoding { ticket: live, work }
            | S::Uploading { ticket: live, work },
            E::ResourceLimited { ticket, epoch },
        ) if live == ticket => limited(work, epoch),
        (
            S::Reserving { ticket: live, work } | S::Decoding { ticket: live, work },
            E::Failed { ticket, failure, .. },
        ) if live == ticket => failed(work, failure),
        (S::Uploading { ticket: live, work }, E::Failed { ticket, failure, .. }) if live == ticket => {
            let failure = match failure {
                ImageFailure::Undecodable => ImageFailure::Recoverable(RecoveryCause::Renderer),
                ImageFailure::Unsupported(format) => ImageFailure::Unsupported(format),
                ImageFailure::Recoverable(cause) => ImageFailure::Recoverable(cause),
            };
            failed(work, failure)
        }
        (
            S::Superseding {
                retiring,
                next,
                work: old,
            },
            E::Released { ticket },
        ) if retiring == ticket => reserve(work(old.source, next, old.fallback, old.retained)),
        (S::Yielding { retiring, work }, E::Released { ticket }) if retiring == ticket => (
            S::Dormant {
                source: work.source,
                fallback: work.fallback,
            },
            release(work.retained),
        ),
        (
            S::Recoverable {
                mut work,
                cause: RecoveryCause::Capacity | RecoveryCause::RefinementPending,
            },
            E::CapacityAvailable(epoch),
        ) if work.capacity.accepts(epoch) => {
            work.capacity.observe(epoch);
            reserve(replan(work))
        }
        (S::Reserving { ticket, work } | S::Decoding { ticket, work } | S::Uploading { ticket, work }, E::Yield) => (
            S::Yielding { retiring: ticket, work },
            vec![ImageEffect::Retire(ticket)],
        ),
        (S::Superseding { retiring, work, .. }, E::Yield) => (S::Yielding { retiring, work }, vec![]),
        (
            S::Visible {
                source, fallback, view, ..
            },
            E::Yield,
        ) => (S::Dormant { source, fallback }, release(RetainedView::Mounted(view))),
        (S::Recoverable { work, .. }, E::Yield) => (
            S::Dormant {
                source: work.source,
                fallback: work.fallback,
            },
            release(work.retained),
        ),
        (
            s @ (S::Dormant { .. }
            | S::Reserving { .. }
            | S::Decoding { .. }
            | S::Uploading { .. }
            | S::Visible { .. }
            | S::Superseding { .. }
            | S::Yielding { .. }
            | S::Recoverable { .. }
            | S::Unsupported { .. }
            | S::Exhausted { .. }
            | S::Undecodable { .. }
            | S::Retired),
            E::Retire,
        ) => (S::Retired, retire(s)),
        (
            s @ (S::Dormant { .. }
            | S::Reserving { .. }
            | S::Decoding { .. }
            | S::Uploading { .. }
            | S::Visible { .. }
            | S::Superseding { .. }
            | S::Yielding { .. }
            | S::Recoverable { .. }
            | S::Unsupported { .. }
            | S::Exhausted { .. }
            | S::Undecodable { .. }
            | S::Retired),
            E::Demand(..)
            | E::Retry
            | E::ResourceLimited { .. }
            | E::Failed { .. }
            | E::Released { .. }
            | E::CapacityAvailable(..)
            | E::DeviceLost { .. }
            | E::Yield,
        ) => (s, vec![]),
    };
    *state = next;
    effects
}
