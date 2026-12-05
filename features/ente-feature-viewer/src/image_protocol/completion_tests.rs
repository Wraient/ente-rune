//! Offline success/recovery protocol journeys; no allocator or renderer.
use super::*;

fn floor_recovery() -> ImageState {
    let (mut state, mut ticket) = decoding();
    for _ in 0..11 {
        step(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 });
        if let ImageState::Reserving { ticket: next, .. } = &state {
            ticket = *next;
        }
    }
    assert!(
        matches!(&state, ImageState::Recoverable { work, cause: RecoveryCause::Capacity }
        if work.plan.extent == Extent { width: 1, height: 1 } && work.capacity == CapacityEpoch::Observed(3))
    );
    state
}
#[test]
fn new_capacity_epoch_restores_full_requested_extent_after_floor() {
    let mut state = floor_recovery();
    for _ in 0..1000 {
        assert!(step(&mut state, ImageEvent::CapacityAvailable(3)).is_empty());
    }
    let effects = step(&mut state, ImageEvent::CapacityAvailable(4));
    assert!(matches!(effects.as_slice(), [ImageEffect::Reserve { plan, .. }] if plan.extent == extent()));
    assert!(matches!(state, ImageState::Reserving { work, .. }
        if work.plan.extent == extent() && work.retained == RetainedView::Mounted(TextureLease(99, Request::Fit(Extent { width: 800, height: 400 })))));
}
#[test]
fn dormant_decode_upload_complete_reaches_visible() {
    let mut state = ImageState::Dormant {
        source: SourceLease {
            generation: 71,
            next_attempt: 1,
            format: MediaFormat::Other,
        },
        fallback: FallbackState::Primary,
    };
    let effects = step(&mut state, ImageEvent::Demand(Request::Fit(extent())));
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("must reserve")
    };
    let ticket = *ticket;
    assert!(matches!(
        step(
            &mut state,
            ImageEvent::Granted {
                ticket,
                lease: MediaLease(7)
            }
        )
        .as_slice(),
        [ImageEffect::Decode { .. }]
    ));
    assert_eq!(
        step(
            &mut state,
            ImageEvent::Decoded {
                ticket,
                decoded: DecodedLease(8)
            }
        ),
        vec![ImageEffect::Upload {
            ticket,
            decoded: DecodedLease(8)
        }]
    );
    assert_eq!(
        step(
            &mut state,
            ImageEvent::Uploaded {
                ticket,
                result: UploadState::Complete(TextureLease(
                    100,
                    Request::Fit(Extent {
                        width: 1024,
                        height: 512
                    })
                ))
            }
        ),
        vec![ImageEffect::Rebuild]
    );
    assert!(
        matches!(state, ImageState::Visible { request: Request::Fit(size), view: TextureLease(100, Request::Fit(Extent { width: 1024, height: 512 })), .. } if size == extent())
    );
}
#[test]
fn replacement_upload_retires_old_view_and_keeps_provisional_texture() {
    for provisional in [false, true] {
        let (mut state, ticket) = decoding();
        step(
            &mut state,
            ImageEvent::Decoded {
                ticket,
                decoded: DecodedLease(8),
            },
        );
        let result = if provisional {
            UploadState::Provisional(TextureLease(
                100,
                Request::Fit(Extent {
                    width: 1024,
                    height: 512,
                }),
            ))
        } else {
            UploadState::Complete(TextureLease(
                100,
                Request::Fit(Extent {
                    width: 1024,
                    height: 512,
                }),
            ))
        };
        assert_eq!(
            step(&mut state, ImageEvent::Uploaded { ticket, result }),
            vec![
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
        if provisional {
            assert!(
                matches!(&state, ImageState::Recoverable { work, cause: RecoveryCause::RefinementPending }
                if work.retained == RetainedView::Mounted(TextureLease(100, Request::Fit(Extent { width: 1024, height: 512 }))))
            );
        } else {
            assert!(matches!(
                state,
                ImageState::Visible {
                    view: TextureLease(
                        100,
                        Request::Fit(Extent {
                            width: 1024,
                            height: 512
                        })
                    ),
                    ..
                }
            ));
        }
        assert!(
            step(&mut state, ImageEvent::Retire).contains(&ImageEffect::Release(Lease::Texture(TextureLease(
                100,
                Request::Fit(Extent {
                    width: 1024,
                    height: 512
                })
            ))))
        );
    }
}
#[test]
fn incomplete_density_cannot_become_visible_as_a_complete_fit() {
    let (mut state, ticket) = decoding();
    let effects = step(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 });
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("reduced")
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
        matches!(state, ImageState::Recoverable { work, cause: RecoveryCause::RefinementPending }
        if work.retained == RetainedView::Mounted(TextureLease(100, Request::Fit(Extent { width: 1024, height: 512 }))))
    );
}
#[test]
fn superseding_waits_for_matching_worker_release() {
    let (mut state, ticket) = decoding();
    let request = Request::Fit(Extent {
        width: 200,
        height: 150,
    });
    assert_eq!(
        step(&mut state, ImageEvent::Demand(request)),
        vec![ImageEffect::Retire(ticket)]
    );
    let stale = Ticket {
        attempt: ticket.attempt + 1,
        ..ticket
    };
    for _ in 0..1000 {
        assert!(step(&mut state, ImageEvent::Released { ticket: stale }).is_empty());
        assert!(matches!(&state, ImageState::Superseding { retiring, work, next }
            if *retiring == ticket && *next == request && work.retained == RetainedView::Mounted(TextureLease(99, Request::Fit(Extent { width: 800, height: 400 })))));
    }
    assert!(matches!(step(&mut state, ImageEvent::Released { ticket }).as_slice(),
        [ImageEffect::Reserve { plan, .. }] if plan.extent == request.extent()));
}
#[test]
fn heif_exhausts_native_converter_and_third_backend_in_order() {
    let mut state = ImageState::Dormant {
        source: SourceLease {
            generation: 71,
            next_attempt: 1,
            format: MediaFormat::Heif,
        },
        fallback: FallbackState::Primary,
    };
    let mut effects = step(&mut state, ImageEvent::Demand(Request::Fit(extent())));
    for backend in [Backend::Native, Backend::Converter, Backend::Heif] {
        let [ImageEffect::Reserve { ticket, plan }] = effects.as_slice() else {
            panic!("next backend")
        };
        let ticket = *ticket;
        assert_eq!(plan.backend, backend);
        assert!(
            matches!(step(&mut state, ImageEvent::Granted { ticket, lease: MediaLease(7) }).as_slice(),
            [ImageEffect::Decode { plan, .. }] if plan.backend == backend)
        );
        effects = step(
            &mut state,
            ImageEvent::Failed {
                diagnosed_at: 3,
                ticket,
                failure: ImageFailure::Undecodable,
            },
        );
    }
    assert!(effects.is_empty());
    assert!(matches!(state, ImageState::Undecodable { .. }));
}

#[test]
fn stale_upload_releases_only_the_incoming_texture() {
    let (mut state, ticket) = decoding();
    step(
        &mut state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(8),
        },
    );
    let wrong = Ticket {
        attempt: ticket.attempt + 1,
        ..ticket
    };
    assert_eq!(
        step(
            &mut state,
            ImageEvent::Uploaded {
                ticket: wrong,
                result: UploadState::Complete(TextureLease(
                    77,
                    Request::Fit(Extent {
                        width: 1024,
                        height: 512
                    })
                ))
            }
        ),
        vec![ImageEffect::Release(Lease::Texture(TextureLease(
            77,
            Request::Fit(Extent {
                width: 1024,
                height: 512
            })
        )))]
    );
    assert!(matches!(state, ImageState::Uploading { ticket: live, work }
        if live == ticket && work.retained == RetainedView::Mounted(TextureLease(99, Request::Fit(Extent { width: 800, height: 400 })))));
}
