//! Offline protocol fixtures; no engine, allocator, decoder or renderer is wired.
use super::*;

fn extent() -> Extent {
    Extent {
        width: 1024,
        height: 512,
    }
}
fn visible() -> ImageState {
    ImageState::Visible {
        source: SourceLease {
            generation: 71,
            next_attempt: 1,
        },
        request: Request::Fit(Extent {
            width: 800,
            height: 400,
        }),
        fallback: FallbackState::Primary,
        view: TextureLease(99),
    }
}
fn decoding() -> (ImageState, Ticket) {
    let mut state = visible();
    let effects = step(&mut state, ImageEvent::Demand(Request::Fit(extent())));
    let [ImageEffect::Reserve { ticket, plan }] = effects.as_slice() else {
        panic!("must reserve")
    };
    assert_eq!(
        *plan,
        BoundedPlan {
            backend: Backend::Native,
            extent: extent()
        }
    );
    let ticket = *ticket;
    assert_eq!(
        step(
            &mut state,
            ImageEvent::Granted {
                ticket,
                lease: MediaLease(10)
            }
        ),
        vec![ImageEffect::Decode {
            ticket,
            source_generation: 71,
            request: Request::Fit(extent()),
            plan: BoundedPlan {
                backend: Backend::Native,
                extent: extent()
            },
            lease: MediaLease(10)
        }]
    );
    (state, ticket)
}
#[test]
fn decode_refusal_issues_a_reduced_reservation() {
    let (mut state, ticket) = decoding();
    let effects = step(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 });
    assert_eq!(
        effects,
        vec![ImageEffect::Reserve {
            ticket: Ticket {
                generation: 71,
                attempt: 2
            },
            plan: BoundedPlan {
                backend: Backend::Native,
                extent: Extent {
                    width: 512,
                    height: 256
                }
            },
        }]
    );
    assert!(matches!(
        state,
        ImageState::Reserving {
            work: Work {
                retained: RetainedView::Mounted(TextureLease(99)),
                ..
            },
            ..
        }
    ));
}
#[test]
fn upload_refusal_issues_a_reduced_reservation() {
    let (mut state, ticket) = decoding();
    assert_eq!(
        step(
            &mut state,
            ImageEvent::Decoded {
                ticket,
                decoded: DecodedLease(11)
            }
        ),
        vec![ImageEffect::Upload {
            ticket,
            decoded: DecodedLease(11)
        }]
    );
    assert_eq!(
        step(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 }),
        vec![ImageEffect::Reserve {
            ticket: Ticket {
                generation: 71,
                attempt: 2
            },
            plan: BoundedPlan {
                backend: Backend::Native,
                extent: Extent {
                    width: 512,
                    height: 256
                }
            }
        }]
    );
}
#[test]
fn superseding_retire_releases_preview_without_waiting_for_worker() {
    let (mut state, ticket) = decoding();
    assert_eq!(
        step(
            &mut state,
            ImageEvent::Demand(Request::Fit(Extent {
                width: 200,
                height: 100
            }))
        ),
        vec![ImageEffect::Retire(ticket)]
    );
    assert!(matches!(state, ImageState::Superseding { .. }));
    assert_eq!(
        step(&mut state, ImageEvent::Retire),
        vec![
            ImageEffect::Release(Lease::Texture(TextureLease(99))),
            ImageEffect::Rebuild,
            ImageEffect::Release(Lease::Source(SourceLease {
                generation: 71,
                next_attempt: 2
            })),
        ]
    );
    assert_eq!(state, ImageState::Retired);
    for _ in 0..1000 {
        assert!(step(&mut state, ImageEvent::Released { ticket }).is_empty());
    }
}
#[test]
fn unsupported_backend_preserves_preview_and_tries_converter_before_terminal() {
    let (mut state, ticket) = decoding();
    let effects = step(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 });
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("must reserve")
    };
    let ticket = *ticket;
    step(
        &mut state,
        ImageEvent::Granted {
            ticket,
            lease: MediaLease(12),
        },
    );
    assert_eq!(
        step(
            &mut state,
            ImageEvent::Failed {
                ticket,
                failure: ImageFailure::Unsupported(MediaFormat::Heif)
            }
        ),
        vec![ImageEffect::Reserve {
            ticket: Ticket {
                generation: 71,
                attempt: 3
            },
            plan: BoundedPlan {
                backend: Backend::Converter,
                extent: Extent {
                    width: 512,
                    height: 256
                }
            }
        }]
    );
    let ImageState::Reserving { ticket, work } = &state else {
        panic!("must try fallback")
    };
    assert_eq!(work.retained, RetainedView::Mounted(TextureLease(99)));
    let ticket = *ticket;
    step(
        &mut state,
        ImageEvent::Granted {
            ticket,
            lease: MediaLease(13),
        },
    );
    assert!(
        step(
            &mut state,
            ImageEvent::Failed {
                ticket,
                failure: ImageFailure::Unsupported(MediaFormat::Heif)
            }
        )
        .is_empty()
    );
    assert!(matches!(
        state,
        ImageState::Unsupported {
            retained: RetainedView::Mounted(TextureLease(99)),
            ..
        }
    ));
    for _ in 0..1000 {
        assert!(step(&mut state, ImageEvent::Retry).is_empty());
    }
    assert!(step(&mut state, ImageEvent::Retire).contains(&ImageEffect::Release(Lease::Texture(TextureLease(99)))));
}
#[test]
fn wrong_ticket_cannot_reduce_current_plan_or_consume_its_preview() {
    let (mut state, ticket) = decoding();
    let wrong = Ticket {
        attempt: ticket.attempt + 1,
        ..ticket
    };
    assert!(
        step(
            &mut state,
            ImageEvent::ResourceLimited {
                ticket: wrong,
                epoch: 3
            }
        )
        .is_empty()
    );
    assert_eq!(
        step(
            &mut state,
            ImageEvent::Granted {
                ticket: wrong,
                lease: MediaLease(80)
            }
        ),
        vec![ImageEffect::Release(Lease::Media(MediaLease(80)))]
    );
    assert!(matches!(state, ImageState::Decoding { ticket: live, .. } if live == ticket));
}
#[test]
#[ignore = "viewer decoder/runner slice: bounded pixels and original-detail handoff"]
fn huge_panorama_fit_then_original_detail_stays_within_leases() {
    panic!("not yet implemented: viewer decoder/runner slice")
}
#[test]
#[ignore = "progressive JPEG and PNG slice: bounded pass accumulation"]
fn dc_fit_and_adam7_pass_accumulation_stay_bounded() {
    panic!("not yet implemented: progressive JPEG and PNG slice")
}
#[test]
#[ignore = "viewer renderer slice: refinement planning and upload acknowledgement"]
fn provisional_upload_refines_without_more_user_input() {
    panic!("not yet implemented: viewer renderer slice")
}
#[test]
#[ignore = "broker/renderer slice: CPU ownership through GPU retirement"]
fn upload_ack_drops_cpu_pixels_and_retains_only_gpu_lease() {
    panic!("not yet implemented: broker/renderer slice")
}
#[test]
#[ignore = "prefetch slice: mixed-media candidate routing"]
fn direction_reversal_and_mixed_media_keep_photoswipe_window() {
    panic!("not yet implemented: prefetch slice")
}
#[test]
#[ignore = "broker slice: retired bytes across engine generations"]
fn broker_holds_retired_bytes_until_actual_release() {
    panic!("not yet implemented: broker slice")
}
