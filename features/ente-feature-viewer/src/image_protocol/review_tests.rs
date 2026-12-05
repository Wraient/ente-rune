//! Offline review regressions: publication epochs and upload provenance.
use super::*;

fn reduced_decoding() -> (ImageState, Ticket) {
    let (mut state, ticket) = decoding();
    let effects = deliver(&mut state, ImageEvent::ResourceLimited { ticket, epoch: 3 }, 3);
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("reduced")
    };
    let ticket = *ticket;
    deliver(
        &mut state,
        ImageEvent::Granted {
            ticket,
            lease: MediaLease(8),
        },
        3,
    );
    (state, ticket)
}
fn finish(state: &mut ImageState, ticket: Ticket, result: UploadState, epoch: u64) -> Vec<ImageEffect> {
    deliver(
        state,
        ImageEvent::Granted {
            ticket,
            lease: MediaLease(8),
        },
        epoch,
    );
    deliver(
        state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(9),
        },
        epoch,
    );
    deliver(state, ImageEvent::Uploaded { ticket, result }, epoch)
}
fn texture(id: u64, width: u32, height: u32) -> TextureLease {
    TextureLease(id, Request::Fit(Extent { width, height }))
}
#[test]
fn content_fallback_preserves_capacity_increase_for_refinement() {
    for failure in [ImageFailure::Undecodable, ImageFailure::Unsupported(MediaFormat::Other)] {
        let (mut state, ticket) = reduced_decoding();
        assert!(notify_capacity(&mut state, 5).is_empty());
        let effects = deliver(
            &mut state,
            ImageEvent::Failed {
                ticket,
                failure,
                diagnosed_at: 5,
            },
            5,
        );
        let [ImageEffect::Reserve { ticket, plan }] = effects.as_slice() else {
            panic!("fallback")
        };
        assert_eq!(plan.backend, Backend::Converter);
        assert_eq!(
            plan.extent,
            Extent {
                width: 512,
                height: 256
            }
        );
        let ticket = *ticket;
        let effects = finish(&mut state, ticket, UploadState::Complete(texture(100, 512, 256)), 5);
        assert!(matches!(effects.as_slice(), [ImageEffect::Release(Lease::Texture(_)),
            ImageEffect::Reserve { plan, .. }] if plan.extent == extent()));
    }
}
#[test]
fn dropped_complete_cannot_certify_retained_provisional_coverage() {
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
        3,
    );
    deliver(
        &mut state,
        ImageEvent::Decoded {
            ticket,
            decoded: DecodedLease(9),
        },
        3,
    );
    deliver(
        &mut state,
        ImageEvent::Uploaded {
            ticket,
            result: UploadState::Provisional(texture(100, 1024, 512)),
        },
        3,
    );
    let effects = notify_capacity(&mut state, 4);
    let [ImageEffect::Reserve { ticket, .. }] = effects.as_slice() else {
        panic!("refine")
    };
    let ticket = *ticket;
    assert_eq!(
        finish(&mut state, ticket, UploadState::Complete(texture(101, 512, 256)), 4),
        vec![ImageEffect::Release(Lease::Texture(texture(101, 512, 256)))]
    );
    assert!(
        matches!(&state, ImageState::Recoverable { work, cause: RecoveryCause::RefinementPending }
        if work.retained == RetainedView::Mounted(texture(100, 1024, 512)))
    );
    for _ in 0..1000 {
        assert!(notify_capacity(&mut state, 4).is_empty());
    }
    assert!(
        matches!(notify_capacity(&mut state, 5).as_slice(), [ImageEffect::Reserve { plan, .. }] if plan.extent == extent())
    );
}
#[test]
fn capacity_released_after_diagnosis_is_replayed_at_publication() {
    let (mut state, ticket) = reduced_decoding();
    let effects = deliver(
        &mut state,
        ImageEvent::Failed {
            ticket,
            failure: ImageFailure::Recoverable(RecoveryCause::Capacity),
            diagnosed_at: 3,
        },
        5,
    );
    assert!(
        matches!(effects.as_slice(), [ImageEffect::ShowRecovery(RecoveryCause::Capacity),
        ImageEffect::Reserve { plan, .. }] if plan.extent == extent())
    );
    assert!(matches!(&state, ImageState::Reserving { work, .. } if work.capacity == CapacityEpoch::Observed(5)));
}
