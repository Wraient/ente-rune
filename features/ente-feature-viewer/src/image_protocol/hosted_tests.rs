//! Hosted round-one regressions: real ownership notices, simulated GPU resources.
use super::*;

fn abandoned(effects: Vec<HostEffect>) -> GpuTeardown {
    effects
        .into_iter()
        .find_map(|e| match e {
            HostEffect::AbandonedTexture(id) => Some(id),
            _ => None,
        })
        .expect("abandonment acknowledgement")
}

#[expect(clippy::disallowed_methods)] // reason: subprocess test startup reads its own recursion marker
fn child_fixture(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

#[test]
fn source_limited_visible_resize_reopens_prefetch_at_same_and_intermediate_sizes() {
    for next in [Extent { width: 64, height: 32 }, Extent { width: 48, height: 24 }] {
        let mut r = runner();
        let large = Extent { width: 64, height: 32 };
        let (ticket, p) = permit(r.resize(0, large, Preview::Empty, Request::Fit(large)).unwrap());
        r.decoded(ticket);
        let gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
        r.poll();
        assert!(matches!(r.image(0), Some(ImageState::Visible { .. })));
        let resize = r
            .resize(0, next, Preview::Retained(gpu.id()), Request::Fit(next))
            .unwrap();
        assert!(
            !resize.iter().any(|e| matches!(e, HostEffect::ResizeRefused)),
            "resize must be accepted"
        );
        assert!(!resize.iter().any(|e| matches!(e, HostEffect::Decode { image: 0, .. })));
        let effects = r.demand(1, Request::Fit(Extent { width: 16, height: 8 })).unwrap();
        let opened = effects.iter().any(|e| matches!(e, HostEffect::Decode { image: 1, .. }));
        r.close();
        drop(effects);
        gpu.retire().complete();
        r.poll();
        assert!(opened, "next={next:?}");
    }
}

#[test]
fn empty_preview_resize_decodes_the_new_intent_not_the_retired_request() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    let small = Extent { width: 16, height: 8 };
    let effects = r.resize(0, small, Preview::Empty, Request::Fit(small)).unwrap();
    let correct = effects.iter().any(|e| {
        matches!(e, HostEffect::Decode { request, plan, .. }
        if *request == Request::Fit(small) && plan.extent == small)
    });
    r.close();
    drop(effects);
    gpu.retire().complete();
    r.poll();
    assert!(correct, "resize must not decode the obsolete full-size intent");
}

#[test]
fn estimator_panic_answers_failure_and_retry_can_start_a_new_attempt() {
    let calls = AtomicUsize::new(0);
    let sources = std::array::from_fn(|i| SourceLease {
        generation: i as u64 + 1,
        next_attempt: 1,
        format: MediaFormat::Other,
    });
    let mut r = MediaRunner::new(
        sources,
        0,
        extent(),
        32768,
        |image, plan| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("fixture estimator panic");
            }
            estimate(image, plan)
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| r.demand(0, Request::Fit(extent()))));
    let recovered = matches!(
        r.image(0),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::Infrastructure,
            ..
        })
    );
    assert!(result.is_ok() && recovered, "estimator panic must settle the ticket");
    let effects = r.retry(0).unwrap();
    assert!(effects.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    r.close();
    drop(effects);
    r.poll();
}

#[test]
fn teardown_ack_cannot_refund_a_retiring_owner_without_abandonment() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    r.retire(0).unwrap();
    let before = r.broker().used();
    broker_step(&mut r.state.broker, BrokerEvent::Teardown(gpu.id()));
    let after = r.broker().used();
    gpu.retire().complete();
    r.poll();
    assert_eq!(after, before, "a normal completion callback still owns these bytes");
}

#[test]
fn abandonment_ack_is_bound_to_its_issuing_runner() {
    let mut a = runner();
    let mut b = runner();
    let (ta, pa) = permit(a.demand(0, Request::Fit(extent())).unwrap());
    let (tb, pb) = permit(b.demand(0, Request::Fit(extent())).unwrap());
    a.decoded(ta);
    b.decoded(tb);
    let ga = pa.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    let gb = pb.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    assert_eq!(ga.id(), gb.id(), "exercise the numeric ID collision");
    a.poll();
    b.poll();
    a.retire(0).unwrap();
    b.retire(0).unwrap();
    drop(ga);
    drop(gb);
    let aa = abandoned(a.poll());
    let ab = abandoned(b.poll());
    let before = b.broker().used();
    b.release_gpu(&aa);
    let after = b.broker().used();
    a.release_gpu(&aa);
    b.release_gpu(&ab);
    assert_eq!(
        after, before,
        "foreign acknowledgement must leave the abandoned slot charged"
    );
    assert_eq!(b.broker().used(), Bytes::default());
}

#[test]
fn completed_upload_preserves_the_previous_preview_in_both_notice_orders() {
    for reverse in [false, true] {
        for abandon in [false, true] {
            let mut r = runner();
            let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
            r.decoded(ticket);
            let old = p.own(()).uploaded((), Request::Fit(extent()), Quality::Provisional);
            r.poll();
            let (ticket, p) = permit(r.retry(0).unwrap());
            r.decoded(ticket);
            let incoming = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
            let dead = incoming.id();
            if abandon {
                drop(incoming);
            } else {
                incoming.retire().complete();
            }
            let mut notices: Vec<_> = r.notices.try_iter().collect();
            if reverse {
                notices.reverse();
            }
            for notice in notices {
                assert!(r.port.sender.try_send(notice).is_ok());
            }
            let effects = r.poll();
            let retained = matches!(r.image(0), Some(ImageState::Recoverable {
                work: Work { retained: RetainedView::Mounted(view), .. }, ..
            }) if view.0 == old.id().0);
            let retired_old = effects
                .iter()
                .any(|e| matches!(e, HostEffect::RetireTexture(id) if *id == old.id()));
            let ack = effects.into_iter().find_map(|e| match e {
                HostEffect::AbandonedTexture(ack) => Some(ack),
                _ => None,
            });
            if let Some(ack) = ack {
                r.release_gpu(&ack);
            }
            assert!(
                retained && !retired_old,
                "completed upload replaced the previous preview"
            );
            let (ticket, p) = permit(r.retry(0).unwrap());
            r.decoded(ticket);
            let live = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
            let mounted = r.poll();
            let installed = matches!(r.image(0), Some(ImageState::Visible { view, .. }) if view.0 == live.id().0);
            assert!(
                mounted
                    .iter()
                    .any(|e| matches!(e, HostEffect::RetireTexture(id) if *id == old.id()))
            );
            r.close();
            old.retire().complete();
            live.retire().complete();
            r.poll();
            assert!(installed);
            assert!(
                retained && !retired_old,
                "reverse={reverse}, abandoned={abandon}, dead={dead:?}"
            );
        }
    }
}

#[test]
fn simultaneous_cpu_and_texture_destructor_panics_are_isolated() {
    const CHILD: &str = "ENTE_UPLOAD_DOUBLE_PANIC_FIXTURE";
    if child_fixture(CHILD) {
        let mut r = runner();
        let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
        r.decoded(ticket);
        struct Bomb;
        impl Drop for Bomb {
            fn drop(&mut self) {
                panic!("fixture destructor panic");
            }
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _gpu = p.own(Bomb).uploaded(Bomb, Request::Fit(extent()), Quality::Complete);
        }));
        assert!(result.is_err());
        let effects = r.poll();
        let ack = abandoned(effects);
        assert!(matches!(
            r.image(0),
            Some(ImageState::Recoverable {
                cause: RecoveryCause::Infrastructure,
                ..
            })
        ));
        assert_eq!(r.broker().used(), Bytes { cpu: 0, gpu: 2048 });
        r.release_gpu(&ack);
        assert_eq!(r.broker().used(), Bytes::default());
        return;
    }
    let executable = std::env::current_exe().unwrap();
    let mut command = if cfg!(unix) {
        let mut command = std::process::Command::new("sh");
        command
            .args(["-c", "ulimit -c 0; exec \"$@\"", "upload-panic-fixture"])
            .arg(&executable);
        command
    } else {
        std::process::Command::new(executable)
    };
    let output = command
        .args([
            "--exact",
            "image_protocol::runner::tests::hosted::simultaneous_cpu_and_texture_destructor_panics_are_isolated",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("running 1 test"),
        "child fixture did not run"
    );
    assert!(
        output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "ownership notice queue exceeded its producer bound")]
fn impossible_notice_overflow_is_a_debug_invariant_failure() {
    let (port, _inbox) = Port::channel(Arc::new(|| {}));
    for n in 0..2 * MAX_LEASES {
        assert!(port.sender.try_send(Notice::Released(LeaseId(n as u64))).is_ok());
    }
    WorkPermit::new(
        Ticket {
            generation: 1,
            attempt: 1,
        },
        LeaseId(99),
        port,
        Bytes::default(),
    )
    .failed(ImageFailure::Recoverable(RecoveryCause::Infrastructure));
}

#[test]
fn disconnected_notice_inbox_is_allowed_and_never_wakes() {
    let (port, inbox) = Port::channel(Arc::new(|| panic!("must not wake a dropped runner")));
    drop(inbox);
    WorkPermit::new(
        Ticket {
            generation: 1,
            attempt: 1,
        },
        LeaseId(99),
        port,
        Bytes::default(),
    )
    .failed(ImageFailure::Recoverable(RecoveryCause::Infrastructure));
}

#[test]
fn one_poll_drains_the_full_bounded_notice_inbox() {
    let mut r = runner();
    for n in 0..2 * MAX_LEASES {
        assert!(
            r.port
                .sender
                .try_send(Notice::Released(LeaseId(100 + n as u64)))
                .is_ok()
        );
    }
    r.poll();
    assert!(matches!(
        r.notices.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
}

#[test]
fn incompatible_region_upload_keeps_the_whole_fit_preview_until_a_valid_replacement() {
    for quality in [Quality::Complete, Quality::Provisional] {
        let mut r = runner();
        let request = Request::Fit(extent());
        let (ticket, p) = permit(r.demand(0, request).unwrap());
        r.decoded(ticket);
        let old = p.own(()).uploaded((), request, Quality::Provisional);
        r.poll();
        let (ticket, p) = permit(r.retry(0).unwrap());
        r.decoded(ticket);
        let incoming = p.own(()).uploaded(
            (),
            Request::Region {
                extent: extent(),
                level: 0,
                rect: [0, 0, 32, 16],
            },
            quality,
        );
        let effects = r.poll();
        let kept = matches!(r.image(0), Some(ImageState::Recoverable {
            work: Work { retained: RetainedView::Mounted(view), .. }, cause: RecoveryCause::Renderer,
        }) if view.0 == old.id().0);
        let retire_incoming = effects
            .iter()
            .any(|e| matches!(e, HostEffect::RetireTexture(id) if *id == incoming.id()));
        let retire_old = effects
            .iter()
            .any(|e| matches!(e, HostEffect::RetireTexture(id) if *id == old.id()));
        let charged = r.broker().used().gpu;
        incoming.retire().complete();
        r.poll();
        let after = r.broker().used().gpu;
        r.close();
        old.retire().complete();
        r.poll();
        assert!(kept && retire_incoming && !retire_old, "quality={quality:?}");
        assert_eq!(charged, 4096, "both GPU owners are charged before incoming retirement");
        assert_eq!(after, 2048, "the usable Fit stays mounted and charged");
    }
}

fn owner_unwind_test(name: &str, mode: &str) {
    const CHILD: &str = "ENTE_OWNER_UNWIND_FIXTURE";
    if child_fixture(CHILD) {
        struct Bomb;
        impl Drop for Bomb {
            fn drop(&mut self) {
                panic!("payload destructor during outer unwind");
            }
        }
        let mut r = runner();
        let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
        if mode == "cpu" {
            let result: Result<(), _> = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _owner = p.own(Bomb);
                panic!("worker outer panic");
            }));
            assert!(result.is_err());
            r.poll();
            assert!(matches!(
                r.image(0),
                Some(ImageState::Recoverable {
                    cause: RecoveryCause::Infrastructure,
                    ..
                })
            ));
            assert_eq!(r.broker().used(), Bytes::default());
        } else {
            r.decoded(ticket);
            let gpu = p.own(()).uploaded(Bomb, Request::Fit(extent()), Quality::Complete);
            r.poll();
            r.retire(0).unwrap();
            struct CompleteOnDrop(Option<crate::image_protocol::leases::GpuRetirement<Bomb>>);
            impl Drop for CompleteOnDrop {
                fn drop(&mut self) {
                    if let Some(owner) = self.0.take() {
                        owner.complete();
                    }
                }
            }
            let result: Result<(), _> = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match mode {
                "raw" => {
                    let _owner = gpu;
                    panic!("host outer panic");
                }
                "retirement" => {
                    let _owner = gpu.retire();
                    panic!("host outer panic");
                }
                "completion" => {
                    let _owner = CompleteOnDrop(Some(gpu.retire()));
                    panic!("host outer panic");
                }
                _ => unreachable!("fixture mode"),
            }));
            assert!(result.is_err());
            let ack = abandoned(r.poll());
            assert_eq!(r.broker().used(), Bytes { cpu: 0, gpu: 2048 });
            r.release_gpu(&ack);
            assert_eq!(r.broker().used(), Bytes::default());
        }
        return;
    }
    let executable = std::env::current_exe().unwrap();
    let mut command = if cfg!(unix) {
        let mut command = std::process::Command::new("sh");
        command
            .args(["-c", "ulimit -c 0; exec \"$@\"", "owner-unwind-fixture"])
            .arg(&executable);
        command
    } else {
        std::process::Command::new(executable)
    };
    let qualified = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    let output = command
        .args(["--exact", &qualified, "--nocapture"])
        .env(CHILD, mode)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("running 1 test"),
        "child fixture did not run"
    );
    assert!(
        output.status.success(),
        "mode={mode}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn worker_unwind_contains_cpu_destructor_panic() {
    owner_unwind_test("worker_unwind_contains_cpu_destructor_panic", "cpu");
}
#[test]
fn raw_gpu_unwind_contains_texture_destructor_panic() {
    owner_unwind_test("raw_gpu_unwind_contains_texture_destructor_panic", "raw");
}
#[test]
fn retirement_unwind_contains_texture_destructor_panic() {
    owner_unwind_test("retirement_unwind_contains_texture_destructor_panic", "retirement");
}
#[test]
fn completion_unwind_keeps_failed_texture_cleanup_abandoned() {
    owner_unwind_test("completion_unwind_keeps_failed_texture_cleanup_abandoned", "completion");
}

#[test]
fn resize_refuses_a_retired_target_without_disturbing_the_live_view() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let live = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    r.retire(1).unwrap();
    let used = r.broker().used();
    let large = Extent { width: 64, height: 32 };
    let effects = r.resize(1, large, Preview::Empty, Request::Fit(large)).unwrap();
    assert!(
        effects.iter().any(|e| matches!(e, HostEffect::ResizeRefused)),
        "a retired target must be refused"
    );
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::Decode { image: 1, .. })));
    assert!(matches!(r.image(0), Some(ImageState::Visible { .. })));
    assert!(matches!(r.image(1), Some(ImageState::Retired)));
    assert_eq!(
        r.broker().used(),
        used,
        "the live preview must stay mounted and charged"
    );
    r.close();
    drop(effects);
    live.retire().complete();
    r.poll();
}

#[test]
fn current_image_reserves_before_a_neighbour_after_a_texture_release() {
    let mut r = MediaRunner::new(
        std::array::from_fn(|i| SourceLease {
            generation: i as u64 + 1,
            next_attempt: 1,
            format: MediaFormat::Other,
        }),
        0,
        Extent { width: 64, height: 32 },
        32768,
        estimate,
        Arc::new(|| {}),
    )
    .unwrap();
    let mut textures = vec![];
    for image in 0..4 {
        let (ticket, p) = permit(r.demand(image, Request::Fit(extent())).unwrap());
        r.decoded(ticket);
        textures.push(p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete));
        r.poll();
    }
    let large = Extent { width: 64, height: 32 };
    r.demand(0, Request::Fit(large)).unwrap();
    r.demand(1, Request::Fit(large)).unwrap();
    assert!(matches!(
        r.image(0),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::Capacity,
            ..
        })
    ));
    assert!(matches!(
        r.image(1),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::Capacity,
            ..
        })
    ));
    textures.remove(1).retire().complete();
    let effects = r.poll();
    let current = effects
        .iter()
        .any(|e| matches!(e, HostEffect::Decode { image: 0, request: Request::Fit(e), .. } if *e == large));
    let neighbour = effects.iter().any(|e| matches!(e, HostEffect::Decode { image: 1, .. }));
    assert!(current, "the current image must take the released slot first");
    assert!(!neighbour, "a neighbour prefetch must not preempt the current image");
    r.close();
    drop(effects);
    for texture in textures {
        texture.retire().complete();
    }
    r.poll();
}

#[test]
fn terminal_retained_texture_does_not_hide_a_live_replacement() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let old = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();
    assert!(matches!(r.image(0), Some(ImageState::Visible { .. })));

    let large = Extent { width: 64, height: 32 };
    let (ticket, p) = permit(r.demand(0, Request::Fit(large)).unwrap());
    r.decoded(ticket);
    let incoming = p
        .own(())
        .uploaded((), Request::Fit(Extent { width: 16, height: 8 }), Quality::Provisional);
    drop(old);
    let effects = r.poll();
    let installed = matches!(
        r.image(0),
        Some(ImageState::Recoverable {
            work: Work {
                retained: RetainedView::Mounted(view),
                ..
            },
            ..
        }) if view.0 == incoming.id().0
    );
    assert!(
        installed,
        "a live replacement must install before the terminal old texture clears"
    );
    r.close();
    drop(effects);
    incoming.retire().complete();
    r.poll();
}

fn filled_current_runner() -> (MediaRunner, Vec<GpuResource<()>>) {
    let mut r = runner();
    let mut textures = vec![];
    for image in 0..4 {
        let (ticket, p) = permit(r.demand(image, Request::Fit(extent())).unwrap());
        r.decoded(ticket);
        textures.push(p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete));
        r.poll();
    }
    (r, textures)
}

#[test]
fn released_current_texture_replacement_keeps_the_full_fit() {
    let (mut r, mut textures) = filled_current_runner();
    assert!(matches!(r.image(0), Some(ImageState::Visible { .. })));
    textures.remove(0).retire().complete();
    let effects = r.poll();
    let decode = effects.iter().find_map(|e| match e {
        HostEffect::Decode {
            image: 0,
            request,
            plan,
            ..
        } => Some((*request, plan.extent)),
        _ => None,
    });
    assert_eq!(
        decode,
        Some((Request::Fit(extent()), extent())),
        "a completed current texture must free its slot before the replacement reservation"
    );
    r.close();
    drop(effects);
    for texture in textures {
        texture.retire().complete();
    }
    r.poll();
}

#[test]
fn abandoned_current_texture_settles_before_replacement_recovery() {
    let (mut r, mut textures) = filled_current_runner();
    assert!(matches!(r.image(0), Some(ImageState::Visible { .. })));
    drop(textures.remove(0));
    let effects = r.poll();
    assert!(
        matches!(r.image(0), Some(ImageState::Visible { .. })),
        "an abandoned texture must not trigger a halved replacement before teardown"
    );
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, HostEffect::Recovery { image: 0, .. })),
        "no capacity recovery before the abandoned slot is settled"
    );
    assert!(effects.iter().any(|e| matches!(e, HostEffect::AbandonedTexture(_))));
    let ack = effects
        .into_iter()
        .find_map(|e| match e {
            HostEffect::AbandonedTexture(ack) => Some(ack),
            _ => None,
        })
        .expect("abandonment acknowledgement");
    let effects = r.release_gpu(&ack);
    let decode = effects.iter().find_map(|e| match e {
        HostEffect::Decode {
            image: 0,
            request,
            plan,
            ..
        } => Some((*request, plan.extent)),
        _ => None,
    });
    assert_eq!(
        decode,
        Some((Request::Fit(extent()), extent())),
        "teardown must recover the full Fit"
    );
    r.close();
    drop(effects);
    for texture in textures {
        texture.retire().complete();
    }
    r.poll();
}

fn retiring_abandon_pair() -> (MediaRunner, GpuResource<()>, GpuResource<()>) {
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
    let current = p.own(()).uploaded((), Request::Fit(large), Quality::Complete);
    r.poll();
    assert!(matches!(r.image(0), Some(ImageState::Visible { view, .. }) if view.0 == current.id().0));
    (r, old, current)
}

#[test]
fn abandoned_leases_keep_separate_records_in_both_ack_orders() {
    for current_first in [true, false] {
        let (mut r, old, current) = retiring_abandon_pair();
        let (old_id, current_id) = (old.id(), current.id());
        drop(current);
        drop(old);
        let effects = r.poll();
        let mut acks: Vec<_> = effects
            .into_iter()
            .filter_map(|e| match e {
                HostEffect::AbandonedTexture(ack) => Some(ack),
                _ => None,
            })
            .collect();
        assert_eq!(acks.len(), 2, "both abandoned leases must be acknowledged");
        let ack = |acks: &mut Vec<GpuTeardown>, id: LeaseId| {
            let position = acks.iter().position(|ack| ack.id() == id).expect("lease ack");
            acks.remove(position)
        };
        let first = ack(&mut acks, if current_first { current_id } else { old_id });
        let effects = r.release_gpu(&first);
        if current_first {
            let decode = effects.iter().find_map(|e| match e {
                HostEffect::Decode {
                    image: 0,
                    request,
                    plan,
                    ..
                } => Some((*request, plan.extent)),
                _ => None,
            });
            assert_eq!(
                decode,
                Some((
                    Request::Fit(Extent { width: 64, height: 32 }),
                    Extent { width: 64, height: 32 }
                )),
                "acking the current texture must replace it at the full Fit"
            );
        }
        let second = ack(&mut acks, if current_first { old_id } else { current_id });
        let effects = r.release_gpu(&second);
        if !current_first {
            let decode = effects.iter().find_map(|e| match e {
                HostEffect::Decode {
                    image: 0,
                    request,
                    plan,
                    ..
                } => Some((*request, plan.extent)),
                _ => None,
            });
            assert_eq!(
                decode,
                Some((
                    Request::Fit(Extent { width: 64, height: 32 }),
                    Extent { width: 64, height: 32 }
                )),
                "acking the older texture first must not lose the current texture record"
            );
        }
        r.close();
        drop(effects);
        r.poll();
    }
}
