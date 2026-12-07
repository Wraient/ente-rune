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
            format: MediaFormat::Other,
        },
        request: Request::Fit(Extent {
            width: 800,
            height: 400,
        }),
        fallback: FallbackState::Primary,
        view: TextureLease(
            99,
            Request::Fit(Extent {
                width: 800,
                height: 400,
            }),
        ),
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
                retained: RetainedView::Mounted(TextureLease(
                    99,
                    Request::Fit(Extent {
                        width: 800,
                        height: 400
                    })
                )),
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
    assert!(matches!(
        state,
        ImageState::Reserving {
            work: Work {
                retained: RetainedView::Mounted(TextureLease(
                    99,
                    Request::Fit(Extent {
                        width: 800,
                        height: 400
                    })
                )),
                ..
            },
            ..
        }
    ));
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
            ImageEffect::Release(Lease::Texture(TextureLease(
                99,
                Request::Fit(Extent {
                    width: 800,
                    height: 400
                })
            ))),
            ImageEffect::Rebuild,
            ImageEffect::Release(Lease::Source(SourceLease {
                generation: 71,
                next_attempt: 2,
                format: MediaFormat::Other,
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
                diagnosed_at: 3,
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
    assert_eq!(
        work.retained,
        RetainedView::Mounted(TextureLease(
            99,
            Request::Fit(Extent {
                width: 800,
                height: 400
            })
        ))
    );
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
                diagnosed_at: 3,
                ticket,
                failure: ImageFailure::Unsupported(MediaFormat::Heif)
            }
        )
        .is_empty()
    );
    assert!(matches!(
        state,
        ImageState::Unsupported {
            retained: RetainedView::Mounted(TextureLease(
                99,
                Request::Fit(Extent {
                    width: 800,
                    height: 400
                })
            )),
            ..
        }
    ));
    for _ in 0..1000 {
        assert!(step(&mut state, ImageEvent::Retry).is_empty());
    }
    assert!(
        step(&mut state, ImageEvent::Retire).contains(&ImageEffect::Release(Lease::Texture(TextureLease(
            99,
            Request::Fit(Extent {
                width: 800,
                height: 400
            })
        ))))
    );
}
fn assert_plan_and_preview(state: &ImageState, expected: Ticket) {
    let ImageState::Decoding { ticket, work } = state else {
        panic!("live decode must remain")
    };
    assert_eq!(*ticket, expected);
    assert_eq!(
        work.plan,
        BoundedPlan {
            backend: Backend::Native,
            extent: extent()
        }
    );
    assert_eq!(
        work.retained,
        RetainedView::Mounted(TextureLease(
            99,
            Request::Fit(Extent {
                width: 800,
                height: 400
            })
        ))
    );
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
    assert_plan_and_preview(&state, ticket);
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
    assert_plan_and_preview(&state, ticket);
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

#[test]
fn attempt_exhaustion_preserves_preview_and_requires_a_new_generation() {
    let mut state = visible();
    let ImageState::Visible { source, .. } = &mut state else {
        panic!("fixture")
    };
    source.next_attempt = u64::MAX;
    assert_eq!(
        step(&mut state, ImageEvent::Demand(Request::Fit(extent()))),
        vec![ImageEffect::ShowRecovery(RecoveryCause::AttemptExhausted)]
    );
    assert!(
        matches!(&state, ImageState::Exhausted { work } if work.retained == RetainedView::Mounted(TextureLease(99, Request::Fit(Extent { width: 800, height: 400 }))))
    );
    assert!(step(&mut state, ImageEvent::Retry).is_empty());
    assert!(step(&mut state, ImageEvent::Demand(Request::Fit(extent()))).is_empty());
    assert!(
        step(&mut state, ImageEvent::Retire).contains(&ImageEffect::Release(Lease::Texture(TextureLease(
            99,
            Request::Fit(Extent {
                width: 800,
                height: 400
            })
        ))))
    );
}
#[test]
fn undecodable_tries_converter_before_terminal_diagnosis() {
    let (mut state, ticket) = decoding();
    let effects = step(
        &mut state,
        ImageEvent::Failed {
            diagnosed_at: 3,
            ticket,
            failure: ImageFailure::Undecodable,
        },
    );
    let [ImageEffect::Reserve { ticket, plan }] = effects.as_slice() else {
        panic!("must try converter")
    };
    assert_eq!(plan.backend, Backend::Converter);
    let ticket = *ticket;
    assert!(
        matches!(&state, ImageState::Reserving { work, .. } if work.retained == RetainedView::Mounted(TextureLease(99, Request::Fit(Extent { width: 800, height: 400 }))))
    );
    let effects = step(
        &mut state,
        ImageEvent::Failed {
            diagnosed_at: 3,
            ticket,
            failure: ImageFailure::Undecodable,
        },
    );
    assert_eq!(
        effects,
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
    assert!(matches!(state, ImageState::Undecodable { .. }));
}
#[test]
fn yield_unsupported_releases_preview_and_preserves_diagnosis() {
    let mut state = ImageState::Unsupported {
        source: SourceLease {
            generation: 71,
            next_attempt: 3,
            format: MediaFormat::Other,
        },
        retained: RetainedView::Mounted(TextureLease(
            99,
            Request::Fit(Extent {
                width: 800,
                height: 400,
            }),
        )),
        format: MediaFormat::Heif,
    };
    assert_eq!(
        step(&mut state, ImageEvent::Yield),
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
    assert!(matches!(
        state,
        ImageState::Unsupported {
            retained: RetainedView::Empty,
            format: MediaFormat::Heif,
            ..
        }
    ));
    assert!(step(&mut state, ImageEvent::Retry).is_empty());
}
#[test]
fn changed_demand_preserves_backend_history() {
    let fallback = FallbackState::Refining {
        backend: Backend::Converter,
        remaining: BackendChoices::Exhausted,
    };
    let mut state = visible();
    let ImageState::Visible { fallback: slot, .. } = &mut state else {
        panic!("fixture")
    };
    *slot = fallback;
    let effects = step(&mut state, ImageEvent::Demand(Request::Fit(extent())));
    assert!(matches!(effects.as_slice(), [ImageEffect::Reserve { plan, .. }]
            if plan.extent == extent() && plan.backend == Backend::Converter));
    assert!(matches!(&state, ImageState::Reserving { work, .. } if work.fallback == fallback));
}
#[test]
fn shrinking_demand_keeps_sufficient_visible_texture() {
    let mut state = visible();
    assert!(
        step(
            &mut state,
            ImageEvent::Demand(Request::Fit(Extent {
                width: 400,
                height: 200
            }))
        )
        .is_empty()
    );
    // #109: the texture stays, but the smaller Fit becomes the recorded intent.
    let ImageState::Visible { request, view, .. } = &state else {
        panic!("still visible: {state:?}")
    };
    assert_eq!(
        *request,
        Request::Fit(Extent {
            width: 400,
            height: 200
        })
    );
    assert_eq!(view.id().0, 99);
}
#[test]
fn device_loss_is_lease_tagged_and_reserves_the_current_request() {
    let mut state = visible();
    for (generation, texture) in [(70, 99), (71, 98)] {
        assert!(step(&mut state, ImageEvent::DeviceLost { generation, texture }).is_empty());
        assert_eq!(state, visible());
    }
    let effects = step(
        &mut state,
        ImageEvent::DeviceLost {
            generation: 71,
            texture: 99,
        },
    );
    assert!(
        matches!(effects.as_slice(), [ImageEffect::Release(Lease::Texture(TextureLease(99, Request::Fit(Extent { width: 800, height: 400 })))),
        ImageEffect::Rebuild, ImageEffect::Reserve { plan, .. }] if plan.extent == Extent { width: 800, height: 400 })
    );
    assert!(matches!(
        state,
        ImageState::Reserving {
            work: Work {
                retained: RetainedView::Empty,
                ..
            },
            ..
        }
    ));
}
#[test]
fn retire_each_live_phase_releases_controller_ownership() {
    for stage in 0..3 {
        let (mut state, ticket) = decoding();
        if stage == 0 {
            step(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 1 });
        } else if stage == 2 {
            step(
                &mut state,
                ImageEvent::Decoded {
                    ticket,
                    decoded: DecodedLease(2),
                },
            );
        }
        let effects = step(&mut state, ImageEvent::Retire);
        assert!(matches!(effects.first(), Some(ImageEffect::Retire(..))));
        assert!(effects.contains(&ImageEffect::Release(Lease::Texture(TextureLease(
            99,
            Request::Fit(Extent {
                width: 800,
                height: 400
            })
        )))));
        assert!(matches!(effects.last(), Some(ImageEffect::Release(Lease::Source(..)))));
        assert_eq!(state, ImageState::Retired);
        // Source release is the controller ref only; the runner's worker ref is held until exit.
    }
}
#[test]
fn region_intent_separates_source_rectangle_from_output_extent() {
    let request = Request::Region {
        extent: extent(),
        level: 2,
        rect: [4096, 2048, 2048, 1024],
    };
    assert_eq!(request.extent(), extent());
    assert!(request.covers(Request::Region {
        extent: Extent {
            width: 512,
            height: 256
        },
        level: 2,
        rect: [4096, 2048, 2048, 1024]
    }));
    assert!(!request.covers(Request::Region {
        extent: extent(),
        level: 2,
        rect: [8192, 2048, 2048, 1024]
    }));
    assert!(!request.covers(Request::Fit(extent())));
}
#[test]
fn checkpoint_index_builds_after_fit_and_routes_ready_region_work() {
    use super::index::*;
    let ticket = Ticket {
        generation: 71,
        attempt: 8,
    };
    let mut state = IndexState::Empty { ticket };
    assert_eq!(
        index::step(&mut state, IndexEvent::FitPresented),
        vec![IndexEffect::BuildIndex(ticket)]
    );
    let stale = Ticket {
        generation: 70,
        ..ticket
    };
    assert_eq!(
        index::step(
            &mut state,
            IndexEvent::Indexed {
                ticket: stale,
                index: IndexLease(4)
            }
        ),
        vec![IndexEffect::Release(IndexLease(4))]
    );
    assert_eq!(state, IndexState::Building { ticket });
    assert!(
        index::step(
            &mut state,
            IndexEvent::Indexed {
                ticket,
                index: IndexLease(5)
            }
        )
        .is_empty()
    );
    let request = Request::Region {
        extent: extent(),
        level: 0,
        rect: [0, 0, 512, 512],
    };
    assert_eq!(
        index::step(&mut state, IndexEvent::TileDemand { ticket, request }),
        vec![IndexEffect::DecodeFromCheckpoint {
            ticket,
            request,
            index_id: 5
        }]
    );
    assert_eq!(
        index::step(&mut state, IndexEvent::Retire),
        vec![IndexEffect::Release(IndexLease(5))]
    );
}

#[test]
#[ignore = "runner/index slice: admitted background build, row-band coalescing and loss outside Visible"]
fn checkpoint_parent_holds_pending_tiles_and_invalidates_retained_device_leases() {
    panic!("not yet implemented: runner/index slice")
}

#[test]
fn changed_demand_after_actual_refusal_and_floor_uses_new_extent() {
    for at_floor in [false, true] {
        let (mut state, mut ticket) = decoding();
        for _ in 0..11 {
            step(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 });
            match &state {
                ImageState::Reserving { ticket: next, .. } if at_floor => ticket = *next,
                ImageState::Reserving { .. } | ImageState::Recoverable { .. } => break,
                _ => panic!("unexpected refusal result"),
            }
        }
        if at_floor {
            assert!(
                matches!(&state, ImageState::Recoverable { work, cause: RecoveryCause::Capacity }
                if work.plan.extent == Extent { width: 1, height: 1 } && work.capacity == CapacityEpoch::Observed(3))
            );
        } else {
            assert!(matches!(&state, ImageState::Reserving { work, .. }
                if work.plan.extent == Extent { width: 512, height: 256 }));
        }
        let request = Request::Fit(Extent {
            width: 200,
            height: 150,
        });
        let mut effects = step(&mut state, ImageEvent::Demand(request));
        if let ImageState::Superseding { retiring, .. } = &state {
            let ticket = *retiring;
            assert_eq!(effects, vec![ImageEffect::Retire(ticket)]);
            effects = step(&mut state, ImageEvent::Released { ticket });
        }
        assert!(matches!(effects.as_slice(), [ImageEffect::Reserve { plan, .. }] if plan.extent == request.extent()));
        assert!(matches!(&state, ImageState::Reserving { work, .. }
            if work.retained == RetainedView::Mounted(TextureLease(99, Request::Fit(Extent { width: 800, height: 400 }))) && work.plan.backend == Backend::Native));
        for _ in 0..1000 {
            assert!(step(&mut state, ImageEvent::Demand(request)).is_empty());
        }
    }
}

#[path = "completion_tests.rs"]
mod completion;

#[path = "recovery_tests.rs"]
mod recovery;

#[path = "wiring_tests.rs"]
mod wiring;

#[path = "coverage_tests.rs"]
mod coverage;

#[path = "review_tests.rs"]
mod review;
