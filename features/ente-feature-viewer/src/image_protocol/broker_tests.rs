use super::broker::*;
use super::*;
fn extent(side: u32) -> Extent {
    Extent {
        width: side,
        height: side,
    }
}
fn ticket(n: u64) -> Ticket {
    Ticket {
        generation: n,
        attempt: 1,
    }
}
fn reserve(b: &mut BrokerState, n: u64, side: u32, role: Role) -> LeaseId {
    let bytes = u64::from(side) * u64::from(side) * 4;
    let effects = broker_step(
        b,
        BrokerEvent::Reserve {
            ticket: ticket(n),
            plan: BoundedPlan {
                backend: Backend::Native,
                extent: extent(side),
            },
            bytes: Bytes {
                cpu: bytes * 2,
                gpu: bytes,
            },
            role,
        },
    );
    let [BrokerEffect::Granted(_, id)] = effects[..] else {
        panic!("not granted: {effects:?}");
    };
    id
}
fn uploaded(b: &mut BrokerState, n: u64, side: u32, role: Role) -> LeaseId {
    let id = reserve(b, n, side, role);
    broker_step(b, BrokerEvent::Uploaded(id, CapacityCause::Change));
    id
}
fn demand(b: &mut BrokerState, n: u64, role: Role) -> Vec<BrokerEffect> {
    broker_step(
        b,
        BrokerEvent::Reserve {
            ticket: ticket(n),
            plan: BoundedPlan {
                backend: Backend::Native,
                extent: extent(100),
            },
            bytes: Bytes { cpu: 80000, gpu: 40000 },
            role,
        },
    )
}
#[test]
fn cpu_charge_drops_only_at_upload_ack_and_gpu_waits_for_actual_retirement() {
    let mut b = BrokerState::new(extent(100), 0);
    let id = reserve(&mut b, 1, 100, Role::Current);
    assert_eq!(b.used(), Bytes { cpu: 80000, gpu: 40000 });
    assert_eq!(
        broker_step(&mut b, BrokerEvent::Uploaded(id, CapacityCause::Change)),
        vec![BrokerEffect::Capacity(1, CapacityCause::Change)]
    );
    assert_eq!(b.used(), Bytes { cpu: 0, gpu: 40000 });
    assert_eq!(
        broker_step(&mut b, BrokerEvent::Retire(id)),
        vec![BrokerEffect::RetireTexture(id)]
    );
    assert_eq!(b.used(), Bytes { cpu: 0, gpu: 40000 });
    broker_step(&mut b, BrokerEvent::Released(id));
    assert_eq!(b.used(), Bytes::default());
    assert!(broker_step(&mut b, BrokerEvent::Released(id)).is_empty());
}
#[test]
fn cancelled_worker_keeps_bytes_and_serial_lane_until_exit() {
    let mut b = BrokerState::new(extent(100), 0);
    let id = reserve(&mut b, 1, 100, Role::Current);
    assert_eq!(
        broker_step(&mut b, BrokerEvent::Retire(id)),
        vec![BrokerEffect::RetireWork(ticket(1), id)]
    );
    for _ in 0..1000 {
        assert_eq!(
            demand(&mut b, 2, Role::Current),
            vec![BrokerEffect::Refused {
                ticket: ticket(2),
                reason: Refusal::Capacity,
                epoch: 0
            }]
        );
    }
    assert_eq!(b.used(), Bytes { cpu: 80000, gpu: 40000 });
    assert_eq!(
        broker_step(&mut b, BrokerEvent::Uploaded(id, CapacityCause::Change)),
        vec![
            BrokerEffect::RetireTexture(id),
            BrokerEffect::Capacity(1, CapacityCause::NonProgress)
        ]
    );
    broker_step(&mut b, BrokerEvent::Released(id));
    reserve(&mut b, 2, 100, Role::Current);
}
#[test]
fn resize_fourth_new_fit_waits_for_retained_gpu_retirement() {
    let mut b = BrokerState::new(extent(200), 0);
    let old = uploaded(&mut b, 1, 200, Role::Current);
    broker_step(
        &mut b,
        BrokerEvent::Resize {
            extent: extent(100),
            preview: Preview::Retained(old),
        },
    );
    assert!(matches!(
        demand(&mut b, 2, Role::Prefetch)[..],
        [BrokerEffect::Refused {
            reason: Refusal::Capacity,
            ..
        }]
    ));
    let new = uploaded(&mut b, 2, 100, Role::Current);
    broker_step(&mut b, BrokerEvent::Mounted(new));
    uploaded(&mut b, 3, 100, Role::Prefetch);
    uploaded(&mut b, 4, 100, Role::Prefetch);
    assert_eq!(b.used().gpu, 280000);
    assert!(matches!(
        demand(&mut b, 5, Role::Prefetch)[..],
        [BrokerEffect::Refused {
            reason: Refusal::Capacity,
            ..
        }]
    ));
    broker_step(&mut b, BrokerEvent::Retire(old));
    assert!(matches!(
        demand(&mut b, 5, Role::Prefetch)[..],
        [BrokerEffect::Refused {
            reason: Refusal::Capacity,
            ..
        }]
    ));
    broker_step(&mut b, BrokerEvent::Released(old));
    reserve(&mut b, 5, 100, Role::Prefetch);
    assert_eq!(b.used().gpu, 160000);
}
#[test]
fn repeated_shrink_drains_previous_generation_and_keeps_largest_live_envelope() {
    let mut b = BrokerState::new(extent(200), 0);
    let old = uploaded(&mut b, 1, 200, Role::Current);
    broker_step(
        &mut b,
        BrokerEvent::Resize {
            extent: extent(100),
            preview: Preview::Retained(old),
        },
    );
    let active = reserve(&mut b, 2, 100, Role::Current);
    assert_eq!(
        broker_step(
            &mut b,
            BrokerEvent::Resize {
                extent: extent(50),
                preview: Preview::Retained(old)
            }
        ),
        vec![
            BrokerEffect::RetireWork(ticket(2), active),
            BrokerEffect::Capacity(3, CapacityCause::Change)
        ]
    );
    assert!(matches!(
        demand(&mut b, 3, Role::Current)[..],
        [BrokerEffect::Refused {
            reason: Refusal::Capacity,
            ..
        }]
    ));
    broker_step(&mut b, BrokerEvent::Released(active));
    let new = uploaded(&mut b, 3, 50, Role::Current);
    broker_step(&mut b, BrokerEvent::Mounted(new));
    assert_eq!(b.used().gpu, 170000);
    broker_step(&mut b, BrokerEvent::Retire(old));
    broker_step(&mut b, BrokerEvent::Released(old));
    assert_eq!(b.used().gpu, 10000);
    assert!(matches!(
        demand(&mut b, 4, Role::Prefetch)[..],
        [BrokerEffect::Refused {
            reason: Refusal::Capacity,
            ..
        }]
    ));
}
#[test]
fn duplicate_identity_and_stale_release_cannot_poison_live_work() {
    let mut b = BrokerState::new(extent(100), 0);
    let id = reserve(&mut b, 1, 100, Role::Current);
    assert!(demand(&mut b, 1, Role::Current).is_empty());
    assert!(broker_step(&mut b, BrokerEvent::Released(id)).is_empty());
    assert!(broker_step(&mut b, BrokerEvent::Released(LeaseId(id.0 + 1))).is_empty());
    assert_eq!(b.used(), Bytes { cpu: 80000, gpu: 40000 });
}
#[test]
fn close_preserves_charges_until_every_worker_and_texture_releases() {
    let mut b = BrokerState::new(extent(100), 0);
    let gpu = uploaded(&mut b, 1, 100, Role::Current);
    let work = reserve(&mut b, 2, 100, Role::Prefetch);
    assert_eq!(broker_step(&mut b, BrokerEvent::Close).len(), 2);
    assert!(matches!(b, BrokerState::Closing(..)));
    assert_eq!(b.used(), Bytes { cpu: 80000, gpu: 80000 });
    assert!(matches!(
        demand(&mut b, 3, Role::Current)[..],
        [BrokerEffect::Refused {
            reason: Refusal::Closed,
            ..
        }]
    ));
    broker_step(&mut b, BrokerEvent::Released(gpu));
    assert!(matches!(b, BrokerState::Closing(..)));
    broker_step(&mut b, BrokerEvent::Released(work));
    assert!(matches!(b, BrokerState::Closed));
}
#[test]
fn oversized_or_invalid_reservations_fail_before_admission() {
    let mut b = BrokerState::new(extent(100), 0);
    assert!(matches!(
        demand(&mut b, 1, Role::Current)[..],
        [BrokerEffect::Granted(..)]
    ));
    broker_step(&mut b, BrokerEvent::Close);
    let mut b = BrokerState::new(extent(100), 0);
    for (side, bytes, reason) in [
        (0, Bytes { cpu: 1, gpu: 1 }, Refusal::Invalid),
        (100, Bytes { cpu: 39999, gpu: 40000 }, Refusal::Invalid),
        (
            100,
            Bytes {
                cpu: 160001,
                gpu: 40000,
            },
            Refusal::Capacity,
        ),
        (
            201,
            Bytes {
                cpu: 323208,
                gpu: 161604,
            },
            Refusal::Capacity,
        ),
    ] {
        assert!(
            matches!(broker_step(&mut b,BrokerEvent::Reserve {ticket:ticket(1),plan:BoundedPlan {backend:Backend::Native,extent:extent(side)},bytes,role:Role::Current})[..],[BrokerEffect::Refused {reason:r,..}] if r==reason)
        );
        assert_eq!(b.used(), Bytes::default());
    }
}

#[test]
fn per_output_gpu_envelope_cannot_borrow_codec_cpu_headroom() {
    let mut b = BrokerState::new(extent(100), 1000000);
    let effects = broker_step(
        &mut b,
        BrokerEvent::Reserve {
            ticket: ticket(1),
            plan: BoundedPlan {
                backend: Backend::Native,
                extent: extent(201),
            },
            bytes: Bytes {
                cpu: 161604,
                gpu: 161604,
            },
            role: Role::Current,
        },
    );
    assert!(matches!(
        effects[..],
        [BrokerEffect::Refused {
            reason: Refusal::Capacity,
            ..
        }]
    ));
    assert_eq!(b.used(), Bytes::default());
}
#[test]
fn mounting_retained_preview_publishes_gate_capacity_once() {
    let mut b = BrokerState::new(extent(100), 0);
    let id = uploaded(&mut b, 1, 100, Role::Current);
    broker_step(
        &mut b,
        BrokerEvent::Resize {
            extent: extent(100),
            preview: Preview::Retained(id),
        },
    );
    assert!(matches!(
        demand(&mut b, 2, Role::Prefetch)[..],
        [BrokerEffect::Refused {
            reason: Refusal::Capacity,
            ..
        }]
    ));
    assert_eq!(
        broker_step(&mut b, BrokerEvent::Reuse(id)),
        vec![BrokerEffect::Capacity(3, CapacityCause::Change)]
    );
    assert!(broker_step(&mut b, BrokerEvent::Reuse(id)).is_empty());
    reserve(&mut b, 2, 100, Role::Prefetch);
}
#[test]
fn pure_release_publishes_a_new_epoch_for_an_image_that_observed_the_old_one() {
    let mut b = BrokerState::new(extent(100), 0);
    let id = uploaded(&mut b, 1, 100, Role::Current);
    let observed = b.epoch();
    let mut image = ImageState::Recoverable {
        work: Work {
            source: SourceLease {
                generation: 2,
                next_attempt: 1,
                format: MediaFormat::Other,
            },
            request: Request::Fit(extent(100)),
            plan: BoundedPlan {
                backend: Backend::Native,
                extent: extent(1),
            },
            fallback: FallbackState::Primary,
            retained: RetainedView::Empty,
            capacity: CapacityEpoch::Observed(observed),
        },
        cause: RecoveryCause::Capacity,
    };
    broker_step(&mut b, BrokerEvent::Retire(id));
    let effects = broker_step(&mut b, BrokerEvent::Released(id));
    let epoch = effects
        .into_iter()
        .find_map(|effect| match effect {
            BrokerEffect::Capacity(epoch, _) => Some(epoch),
            _ => None,
        })
        .unwrap();
    assert!(epoch > observed);
    assert!(
        deliver(&mut image, ImageEvent::CapacityAvailable(epoch), epoch)
            .iter()
            .any(|e| matches!(e, ImageEffect::Reserve { plan, .. } if plan.extent == extent(100)))
    );
}
#[test]
fn shrinking_viewport_never_lends_old_envelope_to_new_fit_plans() {
    let mut b = BrokerState::new(extent(200), 0);
    let old = uploaded(&mut b, 1, 200, Role::Current);
    broker_step(
        &mut b,
        BrokerEvent::Resize {
            extent: extent(100),
            preview: Preview::Retained(old),
        },
    );
    let plan = BoundedPlan {
        backend: Backend::Native,
        extent: extent(200),
    };
    let effects = broker_step(
        &mut b,
        BrokerEvent::Reserve {
            ticket: ticket(2),
            plan,
            bytes: Bytes {
                cpu: 160000,
                gpu: 160000,
            },
            role: Role::Current,
        },
    );
    assert!(matches!(
        effects[..],
        [BrokerEffect::Refused {
            reason: Refusal::Capacity,
            ..
        }]
    ));
    let cpu = broker_step(
        &mut b,
        BrokerEvent::Reserve {
            ticket: ticket(20),
            plan: BoundedPlan {
                backend: Backend::Native,
                extent: extent(100),
            },
            bytes: Bytes {
                cpu: 160001,
                gpu: 40000,
            },
            role: Role::Current,
        },
    );
    assert!(
        matches!(
            cpu[..],
            [BrokerEffect::Refused {
                reason: Refusal::Capacity,
                ..
            }]
        ),
        "old GPU envelope must not lend codec CPU headroom either"
    );
    let new = uploaded(&mut b, 3, 100, Role::Current);
    broker_step(&mut b, BrokerEvent::Mounted(new));
    uploaded(&mut b, 4, 100, Role::Prefetch);
    uploaded(&mut b, 5, 100, Role::Prefetch);
    broker_step(&mut b, BrokerEvent::Retire(old));
    broker_step(&mut b, BrokerEvent::Released(old));
    uploaded(&mut b, 6, 100, Role::Prefetch);
    assert_eq!(b.used().gpu, 160000, "steady pool is four current viewport Fits");
}

#[test]
fn closing_ignores_owned_duplicate_tickets_but_refuses_new_ones() {
    let mut b = BrokerState::new(extent(100), 0);
    reserve(&mut b, 1, 100, Role::Current);
    broker_step(&mut b, BrokerEvent::Close);
    assert!(demand(&mut b, 1, Role::Current).is_empty());
    assert!(matches!(
        demand(&mut b, 2, Role::Current)[..],
        [BrokerEffect::Refused {
            reason: Refusal::Closed,
            ..
        }]
    ));
}

#[test]
fn non_progress_publication_cause_survives_texture_retirement() {
    let mut b = BrokerState::new(extent(100), 0);
    let id = reserve(&mut b, 1, 100, Role::Current);
    assert_eq!(
        broker_step(&mut b, BrokerEvent::Uploaded(id, CapacityCause::NonProgress)),
        vec![BrokerEffect::Capacity(1, CapacityCause::NonProgress)]
    );
    broker_step(
        &mut b,
        BrokerEvent::Resize {
            extent: extent(100),
            preview: Preview::Retained(id),
        },
    );
    assert_eq!(
        broker_step(&mut b, BrokerEvent::Reuse(id)),
        vec![BrokerEffect::Capacity(3, CapacityCause::NonProgress)]
    );
    broker_step(&mut b, BrokerEvent::Retire(id));
    assert_eq!(
        broker_step(&mut b, BrokerEvent::Released(id)),
        vec![
            BrokerEffect::Released(ticket(1)),
            BrokerEffect::Capacity(4, CapacityCause::NonProgress)
        ]
    );
}

#[test]
fn idle_viewport_growth_publishes_capacity_for_waiting_images() {
    let mut b = BrokerState::new(extent(100), 0);
    let before = b.epoch();
    let effects = broker_step(
        &mut b,
        BrokerEvent::Resize {
            extent: extent(200),
            preview: Preview::Empty,
        },
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, BrokerEffect::Capacity(epoch, CapacityCause::Change) if *epoch > before))
    );
}

#[test]
fn teardown_only_refunds_abandoned_slots_and_normal_completion_cannot_refund_them() {
    for working in [true, false] {
        let mut b = BrokerState::new(extent(100), 0);
        let id = reserve(&mut b, 1, 100, Role::Current);
        if !working {
            broker_step(&mut b, BrokerEvent::Uploaded(id, CapacityCause::Change));
        }
        broker_step(&mut b, BrokerEvent::Retire(id));
        let before = b.used();
        assert!(broker_step(&mut b, BrokerEvent::Teardown(id)).is_empty());
        assert_eq!(b.used(), before);
        broker_step(&mut b, BrokerEvent::Abandoned(id));
        assert_eq!(b.used(), Bytes { cpu: 0, gpu: 40000 });
        assert!(matches!(b.by_id(id), Some(Slot::Abandoned(..))));
        assert!(broker_step(&mut b, BrokerEvent::Released(id)).is_empty());
        assert_eq!(b.used().gpu, 40000);
        broker_step(&mut b, BrokerEvent::Teardown(id));
        assert_eq!(b.used(), Bytes::default());
        assert!(broker_step(&mut b, BrokerEvent::Teardown(id)).is_empty());
    }
}
