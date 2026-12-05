//! Offline recovery and broker-delivery contracts, not renderer integration.
use super::*;

pub(super) fn half_uploading() -> (ImageState, Ticket) {
    let (mut state, ticket) = decoding();
    let effects = step(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 });
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("reduced reservation")
    };
    let ticket = *ticket;
    step(
        &mut state,
        ImageEvent::Granted {
            ticket,
            lease: MediaLease(8),
        },
    );
    step(
        &mut state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(9),
        },
    );
    (state, ticket)
}
#[test]
fn refinement_wakes_on_new_capacity_and_finishes_at_requested_density() {
    let (mut state, ticket) = half_uploading();
    step(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Complete(TextureLease(
                100,
                Request::Fit(Extent {
                    width: 1024,
                    height: 512,
                }),
            )),
        },
    );
    assert!(
        matches!(&state, ImageState::Recoverable { work, cause: RecoveryCause::RefinementPending }
        if work.capacity == CapacityEpoch::Observed(3))
    );
    for _ in 0..1000 {
        assert!(step(&mut state, ImageEvent::CapacityAvailable(3)).is_empty());
    }
    let effects = step(&mut state, ImageEvent::CapacityAvailable(99));
    let [ImageEffect::Reserve { ticket, plan }] = effects.as_slice() else {
        panic!("full refinement")
    };
    assert_eq!(plan.extent, extent());
    let ticket = *ticket;
    assert!(matches!(&state, ImageState::Reserving { work, .. }
        if work.retained == RetainedView::Mounted(TextureLease(100, Request::Fit(Extent { width: 1024, height: 512 })))));
    step(
        &mut state,
        ImageEvent::Granted {
            ticket,
            lease: MediaLease(10),
        },
    );
    step(
        &mut state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(11),
        },
    );
    assert_eq!(
        step(
            &mut state,
            ImageEvent::Uploaded {
                ticket,
                result: UploadState::Complete(TextureLease(
                    101,
                    Request::Fit(Extent {
                        width: 1024,
                        height: 512
                    })
                ))
            }
        ),
        vec![
            ImageEffect::Release(Lease::Texture(TextureLease(
                100,
                Request::Fit(Extent {
                    width: 1024,
                    height: 512
                })
            ))),
            ImageEffect::Rebuild
        ]
    );
    assert!(
        matches!(state, ImageState::Visible { view: TextureLease(101, Request::Fit(Extent { width: 1024, height: 512 })), request: Request::Fit(size), .. } if size == extent())
    );
}
#[test]
fn device_loss_invalidates_every_retained_view_without_superseding_live_work() {
    for phase in 0..9 {
        let (state, ticket) = decoding();
        let ImageState::Decoding { work, .. } = state else {
            panic!("fixture")
        };
        let mut state = match phase {
            0 => ImageState::Reserving { ticket, work },
            1 => ImageState::Decoding { ticket, work },
            2 => ImageState::Uploading { ticket, work },
            3 => ImageState::Superseding {
                retiring: ticket,
                next: Request::Fit(extent()),
                work,
            },
            4 => ImageState::Yielding { retiring: ticket, work },
            5 => ImageState::Recoverable {
                work,
                cause: RecoveryCause::RefinementPending,
            },
            6 => ImageState::Recoverable {
                work,
                cause: RecoveryCause::Renderer,
            },
            7 => ImageState::Unsupported {
                source: work.source,
                retained: work.retained,
                format: MediaFormat::Heif,
            },
            8 => ImageState::Exhausted { work },
            _ => panic!("unknown fixture"),
        };
        let before = format!("{state:?}");
        for (generation, texture) in [(70, 99), (71, 98)] {
            assert!(step(&mut state, ImageEvent::DeviceLost { generation, texture }).is_empty());
            assert_eq!(format!("{state:?}"), before);
        }
        let effects = step(
            &mut state,
            ImageEvent::DeviceLost {
                generation: 71,
                texture: 99,
            },
        );
        assert_eq!(
            &effects[..2],
            &[
                ImageEffect::Release(Lease::Texture(TextureLease(
                    99,
                    Request::Fit(Extent {
                        width: 800,
                        height: 400
                    })
                ))),
                ImageEffect::Rebuild
            ]
        );
        assert_eq!(effects.len(), if matches!(phase, 5 | 6) { 3 } else { 2 });
        match &state {
            ImageState::Reserving { work, .. }
            | ImageState::Decoding { work, .. }
            | ImageState::Uploading { work, .. }
            | ImageState::Superseding { work, .. }
            | ImageState::Yielding { work, .. }
            | ImageState::Exhausted { work } => assert_eq!(work.retained, RetainedView::Empty),
            ImageState::Unsupported { retained, .. } => assert_eq!(*retained, RetainedView::Empty),
            _ => panic!("wrong post-state"),
        }
        for _ in 0..1000 {
            assert!(
                step(
                    &mut state,
                    ImageEvent::DeviceLost {
                        generation: 71,
                        texture: 99
                    }
                )
                .is_empty()
            );
        }
        if phase == 3 {
            assert!(matches!(state, ImageState::Superseding { retiring, .. } if retiring == ticket));
        }
    }
}
#[test]
fn stale_generation_tile_demand_never_starts_checkpoint_decode() {
    use index::*;
    let ticket = Ticket {
        generation: 71,
        attempt: 1,
    };
    let mut state = IndexState::Ready {
        ticket,
        index: IndexLease(8),
    };
    let request = Request::Region {
        extent: extent(),
        level: 0,
        rect: [0, 0, 512, 512],
    };
    let stale = Ticket {
        generation: 70,
        attempt: 9,
    };
    for _ in 0..1000 {
        assert!(index::step(&mut state, IndexEvent::TileDemand { ticket: stale, request }).is_empty());
        assert_eq!(
            state,
            IndexState::Ready {
                ticket,
                index: IndexLease(8)
            }
        );
    }
    let demand = Ticket { attempt: 9, ..ticket };
    assert_eq!(
        index::step(
            &mut state,
            IndexEvent::TileDemand {
                ticket: demand,
                request
            }
        ),
        vec![IndexEffect::DecodeFromCheckpoint {
            ticket: demand,
            request,
            index_id: 8
        }]
    );
}
#[test]
fn undecodable_during_upload_is_recoverable_renderer_failure() {
    let (mut state, ticket) = decoding();
    step(
        &mut state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(8),
        },
    );
    assert_eq!(
        step(
            &mut state,
            ImageEvent::Failed {
                diagnosed_at: 3,
                ticket,
                failure: ImageFailure::Undecodable
            }
        ),
        vec![ImageEffect::ShowRecovery(RecoveryCause::Renderer)]
    );
    assert!(
        matches!(state, ImageState::Recoverable { work, cause: RecoveryCause::Renderer }
        if work.retained == RetainedView::Mounted(TextureLease(99, Request::Fit(Extent { width: 800, height: 400 }))))
    );
}
#[test]
fn broker_delivery_orders_refusal_and_replays_capacity_after_upload() {
    let (mut state, mut ticket) = decoding();
    for _ in 0..10 {
        let effects = step(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 });
        let [ImageEffect::Reserve { ticket: next, .. }] = effects.as_slice() else {
            panic!("floor reservation")
        };
        ticket = *next;
    }
    // The image alone ignores this early notification; the broker's answer batch must replay it.
    assert!(step(&mut state, ImageEvent::CapacityAvailable(4)).is_empty());
    let effects = deliver(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 }, 4);
    assert!(
        matches!(effects.as_slice(), [ImageEffect::ShowRecovery(RecoveryCause::Capacity),
        ImageEffect::Reserve { plan, .. }] if plan.extent == extent())
    );
    let (mut state, ticket) = half_uploading();
    let effects = deliver(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Complete(TextureLease(
                100,
                Request::Fit(Extent {
                    width: 1024,
                    height: 512,
                }),
            )),
        },
        99,
    );
    assert!(
        matches!(effects.as_slice(), [ImageEffect::Release(Lease::Texture(TextureLease(99, Request::Fit(Extent { width: 800, height: 400 })))),
        ImageEffect::Rebuild, ImageEffect::Reserve { plan, .. }] if plan.extent == extent())
    );
}
#[test]
fn retry_preserves_the_selected_heif_backend() {
    let (mut state, _) = decoding();
    let ImageState::Decoding { work, .. } = &mut state else {
        panic!("fixture")
    };
    work.source.format = MediaFormat::Heif;
    for _ in 0..2 {
        let current = match &state {
            ImageState::Decoding { ticket, .. } => *ticket,
            _ => panic!("decode"),
        };
        let effects = step(
            &mut state,
            ImageEvent::Failed {
                diagnosed_at: 3,
                ticket: current,
                failure: ImageFailure::Undecodable,
            },
        );
        let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
            panic!("fallback")
        };
        let ticket = *ticket;
        step(
            &mut state,
            ImageEvent::Granted {
                ticket,
                lease: MediaLease(7),
            },
        );
    }
    let ImageState::Decoding { ticket, .. } = &state else {
        panic!("heif")
    };
    let ticket = *ticket;
    step(
        &mut state,
        ImageEvent::Failed {
            diagnosed_at: 3,
            ticket,
            failure: ImageFailure::Recoverable(RecoveryCause::Infrastructure),
        },
    );
    assert!(
        matches!(step(&mut state, ImageEvent::Retry).as_slice(), [ImageEffect::Reserve { plan, .. }]
        if plan.backend == Backend::Heif && plan.extent == extent())
    );
}
