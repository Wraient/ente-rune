//! Offline retained-coverage and checkpoint identity regression journeys.
use super::*;

fn tex(id: u64, w: u32, h: u32) -> TextureLease {
    TextureLease(id, Request::Fit(Extent { width: w, height: h }))
}
fn reduced_reserving_via_deliver() -> (ImageState, Ticket) {
    let (mut state, ticket) = decoding();
    let effects = deliver(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 }, 3);
    let [ImageEffect::Reserve { ticket, plan }] = effects.as_slice() else {
        panic!("reduced {effects:?}")
    };
    assert_eq!(
        plan.extent,
        Extent {
            width: 512,
            height: 256
        }
    );
    (state, *ticket)
}

// Capacity freed during progress must be replayed by the upload snapshot.
#[test]
fn capacity_freed_during_decode_is_replayed_after_upload() {
    let (mut state, ticket) = reduced_reserving_via_deliver();
    deliver(
        &mut state,
        ImageEvent::Granted {
            ticket,
            lease: MediaLease(8),
        },
        3,
    );
    assert!(notify_capacity(&mut state, 5).is_empty(), "ignored while Decoding");
    deliver(
        &mut state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(9),
        },
        5,
    );
    let effects = deliver(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Provisional(tex(100, 512, 256)),
        },
        5,
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, ImageEffect::Reserve { plan, .. } if plan.extent == extent())),
        "lost wakeup: {effects:?} state {state:?}"
    );
}
// same, capacity freed while Reserving and the grant arrives under the newer snapshot.
#[test]
fn capacity_freed_during_reserve_is_replayed_after_upload() {
    let (mut state, ticket) = reduced_reserving_via_deliver();
    assert!(notify_capacity(&mut state, 5).is_empty());
    deliver(
        &mut state,
        ImageEvent::Granted {
            ticket,
            lease: MediaLease(8),
        },
        5,
    );
    deliver(
        &mut state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(9),
        },
        5,
    );
    let effects = deliver(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Provisional(tex(100, 512, 256)),
        },
        5,
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, ImageEffect::Reserve { plan, .. } if plan.extent == extent())),
        "lost wakeup: {effects:?} state {state:?}"
    );
}
// sharper retained preview survives a changed shrinking demand and becomes the Visible view.
#[test]
fn sharper_retained_survives_shrunk_completion_without_leak() {
    let (mut state, ticket) = decoding();
    let _ = step(
        &mut state,
        ImageEvent::Failed {
            diagnosed_at: 3,
            ticket,
            failure: ImageFailure::Recoverable(RecoveryCause::Capacity),
        },
    );
    let small = Request::Fit(Extent {
        width: 600,
        height: 300,
    });
    let effects = step(&mut state, ImageEvent::Demand(small));
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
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
    let effects = step(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Complete(tex(100, 600, 300)),
        },
    );
    assert_eq!(effects, vec![ImageEffect::Release(Lease::Texture(tex(100, 600, 300)))]);
    assert!(
        matches!(&state, ImageState::Recoverable { work, cause: RecoveryCause::RefinementPending } if work.retained == RetainedView::Mounted(tex(99, 800, 400))),
        "{state:?}"
    );
    assert_eq!(
        step(&mut state, ImageEvent::Retire),
        vec![
            ImageEffect::Release(Lease::Texture(tex(99, 800, 400))),
            ImageEffect::Rebuild,
            ImageEffect::Release(Lease::Source(SourceLease {
                generation: 71,
                next_attempt: 3,
                format: MediaFormat::Other
            }))
        ]
    );
}
// equal-density result replaces (releases) the old texture: no two-texture steady state.
#[test]
fn equal_density_replaces_old() {
    let (mut state, ticket) = decoding();
    step(
        &mut state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(9),
        },
    );
    let effects = step(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Provisional(tex(100, 800, 400)),
        },
    );
    assert_eq!(
        effects,
        vec![
            ImageEffect::Release(Lease::Texture(tex(99, 800, 400))),
            ImageEffect::Rebuild
        ]
    );
}
// Complete at the full plan can be source-limited; it must settle instead of replaying forever.
#[test]
fn complete_at_full_plan_settles_at_actual_source_coverage() {
    let (mut state, ticket) = decoding();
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
            result: UploadState::Complete(tex(100, 1000, 500)),
        },
    );
    assert!(
        matches!(
            &state,
            ImageState::Visible { view, .. } if view == &tex(100, 1000, 500)
        ),
        "{state:?}"
    );
}
// index stale/foreign identities are silent in every state.
#[test]
fn index_identities() {
    use index::*;
    let t1 = Ticket {
        generation: 71,
        attempt: 1,
    };
    let t2 = Ticket {
        generation: 71,
        attempt: 2,
    };
    let foreign = Ticket {
        generation: 72,
        attempt: 9,
    };
    let mut s = IndexState::Recoverable {
        ticket: t1,
        cause: RecoveryCause::Infrastructure,
    };
    assert!(index::step(&mut s, IndexEvent::Retry { ticket: foreign }).is_empty());
    assert!(
        index::step(
            &mut s,
            IndexEvent::Retry {
                ticket: Ticket { attempt: 0, ..t1 }
            }
        )
        .is_empty()
    );
    assert_eq!(
        index::step(&mut s, IndexEvent::Retry { ticket: t2 }),
        vec![IndexEffect::BuildIndex(t2)]
    );
    // Retry while Building is silent.
    assert!(
        index::step(
            &mut s,
            IndexEvent::Retry {
                ticket: Ticket { attempt: 3, ..t1 }
            }
        )
        .is_empty()
    );
    assert_eq!(s, IndexState::Building { ticket: t2 });
    assert!(
        index::step(
            &mut s,
            IndexEvent::Failed {
                ticket: foreign,
                cause: RecoveryCause::Capacity
            }
        )
        .is_empty()
    );
    assert_eq!(
        index::step(
            &mut s,
            IndexEvent::Failed {
                ticket: t2,
                cause: RecoveryCause::Capacity
            }
        ),
        vec![IndexEffect::ShowRecovery(RecoveryCause::Capacity)]
    );
    assert!(
        index::step(
            &mut s,
            IndexEvent::Failed {
                ticket: t2,
                cause: RecoveryCause::Capacity
            }
        )
        .is_empty()
    );
    assert!(index::step(&mut s, IndexEvent::Retire).is_empty());
    assert_eq!(s, IndexState::Retired);
}

#[test]
fn complete_region_upload_must_match_the_requested_region_and_level() {
    let request = Request::Region {
        extent: extent(),
        level: 1,
        rect: [100, 200, 1024, 512],
    };
    for coverage in [
        Request::Region {
            extent: extent(),
            level: 1,
            rect: [2000, 200, 1024, 512],
        },
        Request::Region {
            extent: extent(),
            level: 2,
            rect: [100, 200, 1024, 512],
        },
        Request::Region {
            extent: Extent {
                width: 512,
                height: 512,
            },
            level: 1,
            rect: [100, 200, 1024, 512],
        },
        Request::Region {
            extent: Extent {
                width: 1024,
                height: 256,
            },
            level: 1,
            rect: [100, 200, 1024, 512],
        },
        Request::Fit(extent()),
        request,
    ] {
        let mut state = visible();
        let effects = step(&mut state, ImageEvent::Demand(request));
        let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
            panic!("reserve region")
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
                result: UploadState::Complete(TextureLease(100, coverage)),
            },
        );
        if coverage == request {
            assert!(matches!(state, ImageState::Visible { view: TextureLease(100, actual), .. } if actual == request));
        } else if matches!(
            coverage,
            Request::Region {
                level: 1,
                rect: [100, 200, 1024, 512],
                ..
            }
        ) {
            assert!(
                matches!(state, ImageState::Recoverable {
                work: Work { retained: RetainedView::Mounted(TextureLease(100, actual)), .. },
                cause: RecoveryCause::RefinementPending,
            } if actual == coverage),
                "{state:?}"
            );
        } else {
            assert!(
                matches!(
                    state,
                    ImageState::Recoverable {
                        work: Work {
                            retained: RetainedView::Mounted(TextureLease(99, _)),
                            ..
                        },
                        cause: RecoveryCause::Renderer,
                    }
                ),
                "incompatible source footprint must preserve the old preview: {state:?}"
            );
        }
    }
}
