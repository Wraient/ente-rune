//! Real zune JPEG decoding, simulated renderer completion (no GPU/service claims).
use super::*;
use crate::image_protocol::leases::{GpuResource, wake_after_schedule};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
fn extent() -> Extent {
    Extent { width: 32, height: 16 }
}
fn estimate(_: usize, plan: BoundedPlan) -> Option<Bytes> {
    let n = u64::from(plan.extent.width) * u64::from(plan.extent.height) * 4;
    Some(Bytes {
        cpu: 2 * n + 32768,
        gpu: n,
    })
}
fn runner() -> MediaRunner {
    runner_with_wake(Arc::new(|| {}))
}
fn runner_with_wake(wake: ente_media::Wake) -> MediaRunner {
    MediaRunner::new(
        std::array::from_fn(|i| SourceLease {
            generation: i as u64 + 1,
            next_attempt: 1,
            format: MediaFormat::Other,
        }),
        0,
        extent(),
        32768,
        estimate as fn(usize, BoundedPlan) -> Option<Bytes>,
        wake,
    )
    .unwrap()
}
fn permit(effects: Vec<HostEffect>) -> (Ticket, WorkPermit) {
    effects
        .into_iter()
        .find_map(|e| match e {
            HostEffect::Decode { ticket, permit, .. } => Some((ticket, permit)),
            _ => None,
        })
        .expect("decode issued")
}
struct Probe<T> {
    value: T,
    drops: Arc<AtomicUsize>,
}
impl<T> Drop for Probe<T> {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}
fn acknowledgement(effects: &[HostEffect], id: LeaseId) -> &GpuTeardown {
    effects
        .iter()
        .find_map(|effect| match effect {
            HostEffect::AbandonedTexture(ack) if ack.id() == id => Some(ack),
            _ => None,
        })
        .expect("abandonment acknowledgement")
}

#[test]
fn real_jpeg_travels_from_dormant_to_gpu_only_visible_then_acknowledged_close() {
    let mut r = runner();
    let (ticket, permit) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    assert_eq!(permit.limits(), Bytes { cpu: 36864, gpu: 2048 });
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/protocol.jpg");
    let rgba = ente_media::full::decode_full(&ente_media::full::FullSource::Path(path), 1024 * 1024).unwrap();
    assert_eq!((rgba.width, rgba.height, rgba.pixels.len()), (32, 16, 2048));
    assert!(rgba.pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
    let cpu = Arc::new(AtomicUsize::new(0));
    let gpu = Arc::new(AtomicUsize::new(0));
    let decoded = permit.own(Probe {
        value: rgba,
        drops: cpu.clone(),
    });
    assert_eq!(decoded.value().value.pixels.len(), 2048);
    assert!(matches!(r.decoded(ticket)[..],[HostEffect::Upload {ticket:t,..}] if t==ticket));
    assert_eq!(r.broker().used(), Bytes { cpu: 36864, gpu: 2048 });
    let texture = decoded.uploaded(
        Probe {
            value: (),
            drops: gpu.clone(),
        },
        Request::Fit(extent()),
        Quality::Complete,
    );
    assert_eq!(cpu.load(Ordering::SeqCst), 1);
    assert_eq!(gpu.load(Ordering::SeqCst), 0);
    assert!(r.poll().iter().any(|e| matches!(e, HostEffect::Rebuild(0))));
    assert!(matches!(r.image(0), Some(ImageState::Visible { .. })));
    assert_eq!(r.broker().used(), Bytes { cpu: 0, gpu: 2048 });
    let id = texture.id();
    assert!(
        r.close()
            .iter()
            .any(|e| matches!(e,HostEffect::RetireTexture(live) if *live==id))
    );
    let pending = texture.retire();
    assert_eq!(gpu.load(Ordering::SeqCst), 0);
    assert_eq!(r.broker().used().gpu, 2048);
    pending.complete();
    assert_eq!(gpu.load(Ordering::SeqCst), 1);
    r.poll();
    assert_eq!(r.broker().used(), Bytes::default());
    assert!(matches!(r.broker(), BrokerState::Closed));
    for _ in 0..1000 {
        assert!(r.poll().is_empty());
    }
}
#[test]
fn superseding_waits_for_actual_worker_drop_and_stale_upload_retires_its_own_gpu() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    let old = p.own(vec![0u8; 2048]);
    assert!(matches!(r.decoded(ticket)[..], [HostEffect::Upload { ticket: live, .. }] if live == ticket));
    assert!(matches!(r.image(0), Some(ImageState::Uploading { .. })));
    let next = Request::Fit(Extent { width: 16, height: 8 });
    let effects = r.demand(0, next).unwrap();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e,HostEffect::RetireWork(t,..) if *t==ticket))
    );
    for _ in 0..1000 {
        assert!(r.demand(0, next).unwrap().is_empty());
    }
    let stale = old.uploaded((), Request::Fit(extent()), Quality::Complete);
    let id = stale.id();
    assert!(
        r.poll()
            .iter()
            .any(|e| matches!(e,HostEffect::RetireTexture(live) if *live==id))
    );
    assert!(matches!(r.image(0), Some(ImageState::Superseding { .. })));
    assert_eq!(r.broker().used().gpu, 2048);
    stale.retire().complete();
    let (replacement, new) = permit(r.poll());
    assert_ne!(ticket, replacement);
    assert!(matches!(r.image(0),Some(ImageState::Decoding {ticket:live,..}) if *live==replacement));
    drop(new);
    r.poll();
}
#[test]
fn abandoned_gpu_handle_reports_its_lease_and_waits_for_device_teardown() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let gpu = p
        .own(vec![0; 2048])
        .uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    let id = gpu.id();
    r.retire(0).unwrap();
    drop(gpu);
    let effects = r.poll();
    assert_eq!(acknowledgement(&effects, id).id(), id);
    assert_eq!(r.broker().used().gpu, 2048);
    r.release_gpu(acknowledgement(&effects, id));
    assert_eq!(r.broker().used(), Bytes::default());
}
#[test]
fn failed_worker_releases_before_fallback_admission_and_preserves_publication_epoch() {
    let mut r = runner();
    let (_, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    p.failed(ImageFailure::Undecodable);
    let effects = r.poll();
    let (_, fallback) = permit(effects);
    assert!(matches!(
        r.image(0),
        Some(ImageState::Decoding {
            work: Work {
                plan: BoundedPlan {
                    backend: Backend::Converter,
                    ..
                },
                ..
            },
            ..
        })
    ));
    assert_eq!(r.broker().used().gpu, 2048);
    drop(fallback);
    r.poll();
}
#[test]
fn duplicate_decode_notification_cannot_retire_the_live_upload() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    assert!(matches!(r.decoded(ticket)[..], [HostEffect::Upload { .. }]));
    assert!(r.decoded(ticket).is_empty());
    assert!(matches!(r.image(0),Some(ImageState::Uploading {ticket:live,..}) if *live==ticket));
    assert_eq!(r.broker().used(), Bytes { cpu: 36864, gpu: 2048 });
    drop(p);
    r.poll();
}
#[test]
fn dropped_unexecuted_decode_command_answers_recovery_instead_of_sticking() {
    let mut r = runner();
    let (_, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    drop(p);
    assert!(r.poll().iter().any(|e| matches!(
        e,
        HostEffect::Recovery {
            image: 0,
            cause: RecoveryCause::Infrastructure
        }
    )));
    assert!(matches!(r.image(0), Some(ImageState::Recoverable { .. })));
    assert_eq!(r.broker().used(), Bytes::default());
}
#[test]
fn shrinking_resize_keeps_sharper_current_texture_without_stalling_prefetch() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let gpu = p
        .own(vec![0; 2048])
        .uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    let smaller = Extent { width: 16, height: 8 };
    assert!(
        r.resize(0, smaller, Preview::Retained(gpu.id()), Request::Fit(smaller))
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        r.demand(1, Request::Fit(smaller)).unwrap()[..],
        [HostEffect::Decode { .. }]
    ));
    gpu.retire().complete();
    r.close();
    r.poll();
}
#[test]
fn close_before_upload_notice_drains_late_gpu_owner_without_presenting_it() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let gpu = p
        .own(vec![0; 2048])
        .uploaded((), Request::Fit(extent()), Quality::Complete);
    let effects = r.close();
    assert!(effects.iter().any(|e| matches!(e, HostEffect::RetireWork(..))));
    assert!(effects.iter().any(|e| matches!(e, HostEffect::RetireTexture(..))));
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::Rebuild(..))));
    assert!(matches!(r.image(0), Some(ImageState::Retired)));
    assert_eq!(r.broker().used().gpu, 2048);
    gpu.retire().complete();
    r.poll();
    assert!(matches!(r.broker(), BrokerState::Closed));
}
#[test]
fn payload_drop_precedes_every_wake_and_gpu_refund_waits_for_completion() {
    let cpu = Arc::new(AtomicUsize::new(0));
    let gpu = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(vec![]));
    let (c, g, s) = (cpu.clone(), gpu.clone(), seen.clone());
    let mut r = runner_with_wake(Arc::new(move || {
        s.lock()
            .unwrap()
            .push((c.load(Ordering::SeqCst), g.load(Ordering::SeqCst)));
    }));
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let texture = p
        .own(Probe {
            value: vec![0; 2048],
            drops: cpu,
        })
        .uploaded(
            Probe { value: (), drops: gpu },
            Request::Fit(extent()),
            Quality::Complete,
        );
    assert_eq!(*seen.lock().unwrap(), vec![(1, 0)]);
    r.poll();
    r.close();
    let pending = texture.retire();
    assert_eq!(*seen.lock().unwrap(), vec![(1, 0)]);
    pending.complete();
    assert_eq!(*seen.lock().unwrap(), vec![(1, 0), (1, 1)]);
    r.poll();
    assert_eq!(r.broker().used(), Bytes::default());
}
#[test]
fn scheduled_poll_survives_a_panicking_post_schedule_observer() {
    let (send, scheduled) = std::sync::mpsc::channel();
    let schedule: ente_media::Wake = Arc::new(move || {
        let _ = send.send(());
    });
    let observer: ente_media::Wake = Arc::new(|| panic!("fixture observer panic"));
    let mut r = runner_with_wake(wake_after_schedule(schedule, observer));
    let (_, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    drop(p);
    assert_eq!(
        scheduled.try_recv(),
        Ok(()),
        "poll must be scheduled without another input"
    );
    r.poll();
    assert_eq!(r.broker().used(), Bytes::default());
    assert!(matches!(r.image(0), Some(ImageState::Recoverable { .. })));
}

#[test]
fn released_capacity_wakes_a_waiting_image_at_full_requested_density() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let wait = r.demand(1, Request::Fit(extent())).unwrap();
    assert!(!wait.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    assert!(matches!(
        r.image(1),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::Capacity,
            ..
        })
    ));
    let gpu = p
        .own(vec![0; 2048])
        .uploaded((), Request::Fit(extent()), Quality::Complete);
    let effects = r.poll();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e,HostEffect::Decode {image:1,plan:BoundedPlan {extent:e,..},..} if *e==extent()))
    );
    drop(effects);
    r.close();
    gpu.retire().complete();
    r.poll();
}
#[test]
fn cancelled_worker_payload_drops_before_the_refund_wake() {
    let cpu = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(vec![]));
    let (c, s) = (cpu.clone(), seen.clone());
    let mut r = runner_with_wake(Arc::new(move || {
        s.lock().unwrap().push(c.load(Ordering::SeqCst));
    }));
    let (_, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    let work = p.own(Probe {
        value: vec![0; 2048],
        drops: cpu,
    });
    r.retire(0).unwrap();
    drop(work);
    assert_eq!(*seen.lock().unwrap(), vec![1]);
    r.poll();
    assert_eq!(r.broker().used(), Bytes::default());
}
#[test]
fn capacity_wakeup_admits_current_before_an_earlier_index_prefetch() {
    let mut r = MediaRunner::new(
        std::array::from_fn(|i| SourceLease {
            generation: i as u64 + 1,
            next_attempt: 1,
            format: MediaFormat::Other,
        }),
        2,
        extent(),
        32768,
        estimate,
        Arc::new(|| {}),
    )
    .unwrap();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    r.demand(2, Request::Fit(extent())).unwrap();
    r.demand(1, Request::Fit(extent())).unwrap();
    let gpu = p
        .own(vec![0; 2048])
        .uploaded((), Request::Fit(extent()), Quality::Complete);
    let effects = r.poll();
    assert!(effects.iter().any(|e| matches!(e, HostEffect::Decode { image: 2, .. })));
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::Decode { image: 1, .. })));
    drop(effects);
    r.close();
    gpu.retire().complete();
    r.poll();
}
#[test]
fn admitted_worker_capacity_failure_cannot_recycle_its_own_release_forever() {
    let mut r = runner();
    let (_, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    p.failed(ImageFailure::Recoverable(RecoveryCause::Capacity));
    let effects = r.poll();
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    assert!(matches!(
        r.image(0),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::Infrastructure,
            ..
        })
    ));
    for _ in 0..1000 {
        assert!(r.poll().is_empty());
    }
    assert_eq!(r.broker().used(), Bytes::default());
}

#[test]
fn resize_cancelled_prefetch_waits_for_capacity_then_decodes_after_current_mount() {
    let mut r = runner();
    let (old, p) = permit(r.demand(1, Request::Fit(extent())).unwrap());
    let effects = r.resize(0, extent(), Preview::Empty, Request::Fit(extent())).unwrap();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::RetireWork(t, _) if *t == old))
    );
    drop(p);
    let (current, p) = permit(r.poll());
    assert_eq!(current.generation, 1);
    assert!(matches!(
        r.image(1),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::Capacity,
            ..
        })
    ));
    r.decoded(current);
    let gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    let (neighbour, p) = permit(r.poll());
    assert_eq!(neighbour.generation, 2);
    assert!(matches!(r.image(1), Some(ImageState::Decoding { .. })));
    r.close();
    drop(p);
    gpu.retire().complete();
    r.poll();
}
#[test]
fn same_request_resize_mid_decode_restarts_without_recovery_ui() {
    let mut r = runner();
    let (old, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.resize(0, extent(), Preview::Empty, Request::Fit(extent())).unwrap();
    drop(p);
    let effects = r.poll();
    assert!(!effects.iter().any(|e| matches!(
        e,
        HostEffect::Recovery {
            cause: RecoveryCause::Infrastructure,
            ..
        }
    )));
    let (next, p) = permit(effects);
    assert_ne!(old, next);
    assert!(matches!(r.image(0), Some(ImageState::Decoding { work, .. }) if work.plan.extent == extent()));
    r.close();
    drop(p);
    r.poll();
}
#[test]
fn complete_source_smaller_than_full_plan_settles_without_redecoding() {
    let mut r = runner();
    let large = Extent { width: 64, height: 32 };
    let request = Request::Fit(large);
    let (ticket, p) = permit(r.resize(0, large, Preview::Empty, request).unwrap());
    r.decoded(ticket);
    let gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    let effects = r.poll();
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    assert!(matches!(r.image(0), Some(ImageState::Visible { view, .. }) if view.1 == Request::Fit(extent())));
    for _ in 0..1000 {
        assert!(r.demand(0, request).unwrap().is_empty());
        assert!(r.poll().is_empty());
    }
    r.close();
    gpu.retire().complete();
    r.poll();
}
#[test]
fn dropped_gpu_callback_stays_charged_until_device_teardown_without_refunding_a_new_lease() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let drops = Arc::new(AtomicUsize::new(0));
    let gpu = p.own(()).uploaded(
        Probe {
            value: (),
            drops: drops.clone(),
        },
        Request::Fit(extent()),
        Quality::Complete,
    );
    r.poll();
    let id = gpu.id();
    r.retire(0).unwrap();
    drop(gpu.retire()); // Simulate wgpu discarding the completion closure on device loss.
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    let effects = r.poll();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::AbandonedTexture(old) if old.id() == id))
    );
    assert_eq!(r.broker().used(), Bytes { cpu: 0, gpu: 2048 });
    for _ in 0..1000 {
        assert!(r.poll().is_empty());
    }
    r.release_gpu(acknowledgement(&effects, id)); // The adapter has now torn down that device generation.
    assert_eq!(r.broker().used(), Bytes::default());
    let (ticket, p) = permit(r.demand(1, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let new_gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    r.retire(1).unwrap();
    let charged = r.broker().used();
    assert!(r.release_gpu(acknowledgement(&effects, id)).is_empty());
    assert_eq!(r.broker().used(), charged, "old callback must not refund a new lease");
    r.close();
    new_gpu.retire().complete();
    r.poll();
}
#[test]
fn provisional_upload_and_own_retirement_cannot_wake_refinement_but_other_images_can() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let first = p.own(()).uploaded((), Request::Fit(extent()), Quality::Provisional);
    let effects = r.poll();
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    assert!(matches!(
        r.image(0),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::RefinementPending,
            ..
        })
    ));
    for _ in 0..1000 {
        assert!(r.poll().is_empty());
    }
    let (ticket, p) = permit(r.demand(1, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let other = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    let (current, p) = permit(r.poll());
    assert_eq!(current.generation, 1, "another image's released CPU is a genuine wake");
    r.decoded(current);
    let second = p.own(()).uploaded((), Request::Fit(extent()), Quality::Provisional);
    let effects = r.poll();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::RetireTexture(id) if *id == first.id()))
    );
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    first.retire().complete();
    assert!(
        !r.poll().iter().any(|e| matches!(e, HostEffect::Decode { .. })),
        "its own older texture must not start the cycle again"
    );
    for _ in 0..1000 {
        assert!(r.poll().is_empty());
    }
    r.close();
    other.retire().complete();
    second.retire().complete();
    r.poll();
}
#[test]
fn uploaded_and_released_in_one_poll_never_return_retirement_for_a_dead_owner() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    r.retire(0).unwrap();
    let gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    gpu.retire().complete();
    let effects = r.poll();
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::RetireTexture(_))));
    assert_eq!(r.broker().used(), Bytes::default());
    r.close();
    assert!(matches!(r.broker(), BrokerState::Closed));
}
#[test]
fn resize_rejects_preview_retired_by_poll_and_preserves_already_produced_effects() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let old = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    let large = Extent { width: 64, height: 32 };
    let (ticket, p) = permit(
        r.resize(0, large, Preview::Retained(old.id()), Request::Fit(large))
            .unwrap(),
    );
    r.decoded(ticket);
    let new = p.own(()).uploaded((), Request::Fit(large), Quality::Complete);
    let small = Extent { width: 16, height: 8 };
    let effects = r
        .resize(0, small, Preview::Retained(old.id()), Request::Fit(small))
        .unwrap();
    assert!(effects.iter().any(|e| matches!(e, HostEffect::ResizeRefused)));
    assert!(effects.iter().any(|e| matches!(e, HostEffect::Rebuild(0))));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::RetireTexture(id) if *id == old.id()))
    );
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    assert!(matches!(r.image(0), Some(ImageState::Visible { request, .. }) if *request == Request::Fit(large)));
    r.close();
    old.retire().complete();
    new.retire().complete();
    r.poll();
}
#[test]
fn own_texture_retirement_during_decode_is_not_an_external_refinement_wake() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let first = p.own(()).uploaded((), Request::Fit(extent()), Quality::Provisional);
    assert!(!r.poll().iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    let (next, p) = permit(r.retry(0).unwrap());
    first.retire().complete();
    r.poll();
    r.decoded(next);
    let second = p.own(()).uploaded((), Request::Fit(extent()), Quality::Provisional);
    assert!(!r.poll().iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    r.close();
    second.retire().complete();
    r.poll();
}
#[test]
fn external_retirement_during_decode_is_replayed_after_own_upload() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(1, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let other = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    r.retire(1).unwrap();
    other.retire().complete();
    r.poll();
    let current = p.own(()).uploaded((), Request::Fit(extent()), Quality::Provisional);
    let (next, p) = permit(r.poll());
    assert_eq!(next.generation, ticket.generation);
    assert_ne!(
        next, ticket,
        "the earlier external capacity increase must survive own publication"
    );
    r.close();
    drop(p);
    current.retire().complete();
    r.poll();
}
#[test]
fn provisional_resize_mount_epoch_cannot_restart_its_own_refinement() {
    for coverage in [extent(), Extent { width: 16, height: 8 }] {
        let mut r = runner();
        let (ticket, p) = permit(r.resize(0, extent(), Preview::Empty, Request::Fit(extent())).unwrap());
        r.decoded(ticket);
        let gpu = p.own(()).uploaded((), Request::Fit(coverage), Quality::Provisional);
        assert!(!r.poll().iter().any(|e| matches!(e, HostEffect::Decode { .. })));
        let (_, p) = permit(r.demand(1, Request::Fit(extent())).unwrap());
        r.close();
        drop(p);
        gpu.retire().complete();
        r.poll();
    }
}

#[test]
fn failed_grow_replacement_keeps_prefetch_gate_closed_on_the_old_preview() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let old = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    let large = Extent { width: 64, height: 32 };
    let (_, p) = permit(
        r.resize(0, large, Preview::Retained(old.id()), Request::Fit(large))
            .unwrap(),
    );
    assert!(
        !r.demand(1, Request::Fit(large))
            .unwrap()
            .iter()
            .any(|e| matches!(e, HostEffect::Decode { .. }))
    );
    p.failed(ImageFailure::Recoverable(RecoveryCause::Infrastructure));
    assert!(
        !r.poll().iter().any(|e| matches!(e, HostEffect::Decode { .. })),
        "old preview is not a mounted grow replacement"
    );
    assert!(
        !r.demand(2, Request::Fit(large))
            .unwrap()
            .iter()
            .any(|e| matches!(e, HostEffect::Decode { .. }))
    );
    r.close();
    old.retire().complete();
    r.poll();
}
#[test]
fn resize_invalidates_a_retiring_neighbor_before_physical_completion() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let current = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    let (ticket, p) = permit(r.demand(1, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let neighbour = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    let large = Extent { width: 64, height: 32 };
    let effects = r
        .resize(0, large, Preview::Retained(current.id()), Request::Fit(large))
        .unwrap();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::RetireTexture(id) if *id == neighbour.id()))
    );
    let (_, p) = permit(effects);
    assert!(matches!(
        r.image(1),
        Some(ImageState::Recoverable {
            work: Work {
                retained: RetainedView::Empty,
                ..
            },
            cause: RecoveryCause::Capacity
        })
    ));
    assert!(
        !r.retire(1).unwrap().iter().any(|e| matches!(e, HostEffect::Rebuild(1))),
        "retired lease must not be rebuilt again"
    );
    r.close();
    drop(p);
    neighbour.retire().complete();
    current.retire().complete();
    r.poll();
}
#[test]
fn close_reconciles_a_completion_that_was_already_queued() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    gpu.retire().complete();
    assert!(!r.close().iter().any(|e| matches!(e, HostEffect::RetireTexture(_))));
    assert!(matches!(r.broker(), BrokerState::Closed));
}
#[test]
fn source_limited_visible_preview_can_be_reused_after_a_sufficient_shrink() {
    let mut r = runner();
    let large = Extent { width: 64, height: 32 };
    let (ticket, p) = permit(r.resize(0, large, Preview::Empty, Request::Fit(large)).unwrap());
    r.decoded(ticket);
    let gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    assert!(
        r.resize(0, extent(), Preview::Retained(gpu.id()), Request::Fit(extent()))
            .unwrap()
            .is_empty()
    );
    let (_, p) = permit(r.demand(1, Request::Fit(extent())).unwrap());
    r.close();
    drop(p);
    gpu.retire().complete();
    r.poll();
}

#[path = "feedback_tests.rs"]
mod feedback;

#[path = "hosted_tests.rs"]
mod hosted;

#[path = "broker_contract_tests.rs"]
mod contract;
