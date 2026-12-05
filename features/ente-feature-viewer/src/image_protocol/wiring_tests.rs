//! Offline wiring prerequisites; no live decoder or GPU.
use super::*;

fn upload(state: &mut ImageState, ticket: Ticket) {
    step(
        state,
        ImageEvent::Granted {
            ticket,
            lease: MediaLease(8),
        },
    );
    step(
        state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(9),
        },
    );
}
fn preview(id: u64, width: u32, height: u32) -> TextureLease {
    TextureLease(id, Request::Fit(Extent { width, height }))
}
#[test]
fn reduced_upload_keeps_sharper_preview_until_full_density_arrives() {
    let (mut state, ticket) = decoding();
    let effects = step(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 });
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("reduced reservation")
    };
    let ticket = *ticket;
    upload(&mut state, ticket);
    assert_eq!(
        deliver(
            &mut state,
            ImageEvent::Uploaded {
                ticket,
                result: UploadState::Complete(preview(100, 512, 256))
            },
            3
        ),
        vec![ImageEffect::Release(Lease::Texture(preview(100, 512, 256)))]
    );
    assert!(
        matches!(&state, ImageState::Recoverable { work, cause: RecoveryCause::RefinementPending }
        if work.retained == RetainedView::Mounted(preview(99, 800, 400)))
    );
    for _ in 0..1000 {
        assert!(notify_capacity(&mut state, 3).is_empty());
    }
    let effects = notify_capacity(&mut state, 4);
    let [ImageEffect::Reserve { ticket, plan }] = effects.as_slice() else {
        panic!("refine")
    };
    assert_eq!(plan.extent, extent());
    let ticket = *ticket;
    upload(&mut state, ticket);
    assert_eq!(
        deliver(
            &mut state,
            ImageEvent::Uploaded {
                ticket,
                result: UploadState::Complete(preview(101, 1024, 512))
            },
            4
        ),
        vec![
            ImageEffect::Release(Lease::Texture(preview(99, 800, 400))),
            ImageEffect::Rebuild
        ]
    );
    assert!(matches!(state, ImageState::Visible { view, .. } if view == preview(101, 1024, 512)));
}
#[test]
fn failed_index_recovers_only_on_fresh_retry_and_resumes_tiles() {
    use index::*;
    let ticket = Ticket {
        generation: 71,
        attempt: 1,
    };
    let mut state = IndexState::Empty { ticket };
    assert_eq!(
        index::step(&mut state, IndexEvent::FitPresented),
        vec![IndexEffect::BuildIndex(ticket)]
    );
    assert_eq!(
        index::step(
            &mut state,
            IndexEvent::Failed {
                ticket,
                cause: RecoveryCause::Infrastructure
            }
        ),
        vec![IndexEffect::ShowRecovery(RecoveryCause::Infrastructure)]
    );
    assert_eq!(
        state,
        IndexState::Recoverable {
            ticket,
            cause: RecoveryCause::Infrastructure
        }
    );
    assert_eq!(
        index::step(
            &mut state,
            IndexEvent::Indexed {
                ticket,
                index: IndexLease(7)
            }
        ),
        vec![IndexEffect::Release(IndexLease(7))]
    );
    assert_eq!(
        state,
        IndexState::Recoverable {
            ticket,
            cause: RecoveryCause::Infrastructure
        }
    );
    let next = Ticket { attempt: 2, ..ticket };
    for _ in 0..1000 {
        assert!(index::step(&mut state, IndexEvent::FitPresented).is_empty());
        assert!(index::step(&mut state, IndexEvent::Retry { ticket }).is_empty());
    }
    assert_eq!(
        index::step(&mut state, IndexEvent::Retry { ticket: next }),
        vec![IndexEffect::BuildIndex(next)]
    );
    assert!(
        index::step(
            &mut state,
            IndexEvent::Failed {
                ticket,
                cause: RecoveryCause::Infrastructure
            }
        )
        .is_empty()
    );
    assert_eq!(
        index::step(
            &mut state,
            IndexEvent::Indexed {
                ticket,
                index: IndexLease(8)
            }
        ),
        vec![IndexEffect::Release(IndexLease(8))]
    );
    assert_eq!(state, IndexState::Building { ticket: next });
    index::step(
        &mut state,
        IndexEvent::Indexed {
            ticket: next,
            index: IndexLease(9),
        },
    );
    let request = Request::Region {
        extent: extent(),
        level: 0,
        rect: [0, 0, 1024, 512],
    };
    assert_eq!(
        index::step(&mut state, IndexEvent::TileDemand { ticket: next, request }),
        vec![IndexEffect::DecodeFromCheckpoint {
            ticket: next,
            request,
            index_id: 9
        }]
    );
    assert_eq!(
        index::step(&mut state, IndexEvent::Retire),
        vec![IndexEffect::Release(IndexLease(9))]
    );
}
#[test]
fn same_epoch_provisional_upload_cannot_restart_refinement() {
    let (mut state, ticket) = recovery::half_uploading();
    deliver(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Provisional(preview(100, 512, 256)),
        },
        3,
    );
    let effects = notify_capacity(&mut state, 4);
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("new epoch")
    };
    let ticket = *ticket;
    // Raw transitions deliberately isolate the epoch recorded by the wake itself (mutation L).
    upload(&mut state, ticket);
    let effects = deliver(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Provisional(preview(101, 1024, 512)),
        },
        4,
    );
    assert!(!effects.iter().any(|e| matches!(e, ImageEffect::Reserve { .. })));
    assert!(matches!(&state, ImageState::Recoverable { work, .. } if work.capacity == CapacityEpoch::Observed(4)));
    for _ in 0..1000 {
        assert!(notify_capacity(&mut state, 4).is_empty());
    }
}
#[test]
fn device_loss_replans_half_size_pending_refinement_to_full_extent() {
    let (mut state, ticket) = recovery::half_uploading();
    step(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Provisional(preview(100, 512, 256)),
        },
    );
    let effects = step(
        &mut state,
        ImageEvent::DeviceLost {
            generation: 71,
            texture: 99,
        },
    );
    assert!(matches!(effects.as_slice(), [ImageEffect::Release(Lease::Texture(_)),
        ImageEffect::Rebuild, ImageEffect::Reserve { plan, .. }] if plan.extent == extent()));
    assert!(matches!(&state, ImageState::Reserving { work, .. }
        if work.plan.extent == extent() && work.retained == RetainedView::Empty));
}
#[test]
fn admission_epoch_prevents_redundant_capacity_failure_retry() {
    // Provisional output at the unchanged admission epoch must settle, too.
    let mut initial = visible();
    let effects = deliver(&mut initial, ImageEvent::Demand(Request::Fit(extent())), 9);
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("initial admission")
    };
    let ticket = *ticket;
    upload(&mut initial, ticket);
    assert!(
        !deliver(
            &mut initial,
            ImageEvent::Uploaded {
                ticket,
                result: UploadState::Provisional(preview(100, 1024, 512))
            },
            9
        )
        .iter()
        .any(|effect| matches!(effect, ImageEffect::Reserve { .. }))
    );
    let mut state = visible();
    let effects = deliver(&mut state, ImageEvent::Demand(Request::Fit(extent())), 9);
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("admission")
    };
    let ticket = *ticket;
    assert_eq!(
        deliver(
            &mut state,
            ImageEvent::Failed {
                diagnosed_at: 3,
                ticket,
                failure: ImageFailure::Recoverable(RecoveryCause::Capacity)
            },
            9
        ),
        vec![ImageEffect::ShowRecovery(RecoveryCause::Capacity)]
    );
    for _ in 0..1000 {
        assert!(notify_capacity(&mut state, 9).is_empty());
    }
    assert!(matches!(
        notify_capacity(&mut state, 10).as_slice(),
        [ImageEffect::Reserve { .. }]
    ));
}
#[test]
fn older_refusal_cannot_roll_back_admission_epoch() {
    let mut state = visible();
    let effects = deliver(&mut state, ImageEvent::Demand(Request::Fit(extent())), 9);
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("admission")
    };
    let ticket = *ticket;
    let effects = deliver(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 5 }, 9);
    assert!(matches!(effects.as_slice(), [ImageEffect::Reserve { plan, .. }]
        if plan.extent == Extent { width: 512, height: 256 }));
    assert!(matches!(&state, ImageState::Reserving { work, .. } if work.capacity == CapacityEpoch::Observed(9)));
}

#[test]
fn decode_progress_preserves_new_capacity_for_provisional_upload_replay() {
    let mut state = visible();
    let effects = deliver(&mut state, ImageEvent::Demand(Request::Fit(extent())), 3);
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("admission")
    };
    let ticket = *ticket;
    deliver(
        &mut state,
        ImageEvent::Granted {
            ticket,
            lease: MediaLease(8),
        },
        4,
    );
    deliver(
        &mut state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(9),
        },
        4,
    );
    assert!(
        deliver(
            &mut state,
            ImageEvent::Failed {
                diagnosed_at: 4,
                ticket: Ticket {
                    attempt: ticket.attempt + 1,
                    ..ticket
                },
                failure: ImageFailure::Recoverable(RecoveryCause::Capacity),
            },
            4
        )
        .is_empty()
    );
    let effects = deliver(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Provisional(preview(100, 1024, 512)),
        },
        4,
    );
    assert!(matches!(effects.as_slice(), [ImageEffect::Release(Lease::Texture(_)),
        ImageEffect::Rebuild, ImageEffect::Reserve { plan, .. }] if plan.extent == extent()));
}
#[test]
fn stale_answer_releases_its_lease_without_consuming_recovery_wakeup() {
    let (mut state, ticket) = recovery::half_uploading();
    step(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Provisional(preview(100, 512, 256)),
        },
    );
    let stale = Ticket {
        attempt: ticket.attempt - 1,
        ..ticket
    };
    let effects = deliver(
        &mut state,
        ImageEvent::Granted {
            ticket: stale,
            lease: MediaLease(88),
        },
        4,
    );
    assert!(
        matches!(effects.as_slice(), [ImageEffect::Release(Lease::Media(MediaLease(88))),
        ImageEffect::Reserve { plan, .. }] if plan.extent == extent())
    );
    assert!(matches!(&state, ImageState::Reserving { work, .. } if work.capacity == CapacityEpoch::Observed(4)));
}

#[test]
fn matching_capacity_diagnosis_consumes_current_epoch_before_replay() {
    let mut state = visible();
    let effects = deliver(&mut state, ImageEvent::Demand(Request::Fit(extent())), 3);
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("admission")
    };
    let ticket = *ticket;
    assert_eq!(
        deliver(
            &mut state,
            ImageEvent::Failed {
                diagnosed_at: 4,
                ticket,
                failure: ImageFailure::Recoverable(RecoveryCause::Capacity)
            },
            4
        ),
        vec![ImageEffect::ShowRecovery(RecoveryCause::Capacity)]
    );
    assert!(matches!(&state, ImageState::Recoverable { work, .. }
        if work.capacity == CapacityEpoch::Observed(4)));
    for _ in 0..1000 {
        assert!(notify_capacity(&mut state, 4).is_empty());
    }
    assert!(matches!(
        notify_capacity(&mut state, 5).as_slice(),
        [ImageEffect::Reserve { .. }]
    ));
}
