//! Offline simulated renderer: no new demand or external capacity after the initial pair.
use super::*;
use std::{collections::VecDeque, sync::mpsc::RecvTimeoutError, time::Duration};

const DESTRUCTOR_WAIT: Duration = Duration::from_secs(30);

fn bounded_wait<T>(wait: &std::sync::mpsc::Receiver<T>, what: &str, limit: Duration) -> T {
    match wait.recv_timeout(limit) {
        Ok(value) => value,
        Err(RecvTimeoutError::Timeout) => panic!("{what} did not signal within {limit:?}"),
        Err(RecvTimeoutError::Disconnected) => panic!("{what} disconnected before signalling"),
    }
}

fn bounded_join(worker: std::thread::JoinHandle<()>, what: &str, limit: Duration) -> bool {
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name(format!("{what}-watchdog"))
        .spawn(move || {
            let _ = done.send(worker.join().is_err());
        })
        .unwrap();
    bounded_wait(&wait, what, limit)
}

#[test]
fn bounded_destructor_wait_reports_a_missing_signal() {
    let (_live, wait) = std::sync::mpsc::channel::<()>();
    let result = std::panic::catch_unwind(|| bounded_wait(&wait, "texture destructor", Duration::from_millis(10)));
    assert!(result.is_err(), "a missing signal must fail instead of blocking");
}

#[test]
fn provisional_neighbors_settle_after_their_initial_decodes() {
    for quality in [Quality::Provisional, Quality::Complete] {
        let requested = match quality {
            Quality::Provisional => extent(),
            Quality::Complete => Extent { width: 64, height: 32 },
        };
        let request = Request::Fit(requested);

        let mut r = runner();
        let mut queue = VecDeque::from(r.demand(0, request).unwrap());
        queue.extend(r.demand(1, request).unwrap());
        let mut owners: Vec<GpuResource<()>> = vec![];
        let mut decodes = 0;
        for _ in 0..128 {
            for effect in std::mem::take(&mut queue) {
                match effect {
                    HostEffect::Decode {
                        ticket, permit, plan, ..
                    } => {
                        decodes += 1;
                        queue.extend(r.decoded(ticket));
                        owners.push(permit.own(()).uploaded((), Request::Fit(plan.extent), quality));
                    }
                    HostEffect::RetireTexture(id) => {
                        if let Some(index) = owners.iter().position(|owner| owner.id() == id) {
                            owners.remove(index).retire().complete();
                        }
                    }
                    _ => {}
                }
            }
            queue.extend(r.poll());
            if queue.is_empty() {
                break;
            }
        }
        for owner in &owners {
            let image = r.broker().by_id(owner.id()).and_then(Slot::ticket).unwrap().generation - 1;
            assert!(matches!(r.image(image as usize), Some(ImageState::Recoverable {
                work: Work { retained: RetainedView::Mounted(view), .. },
                cause: RecoveryCause::RefinementPending,
            }) if view.0 == owner.id().0));
        }
        assert_eq!(
            owners.len(),
            2,
            "both neighbours must publish and retain their own uploads"
        );
        let settled = queue.is_empty();
        r.close();
        drop(queue);
        for owner in owners {
            owner.retire().complete();
        }
        r.poll();
        assert!(
            settled && decodes == 2,
            "provisional feedback: settled={settled}, decodes={decodes}"
        );
    }
}

struct PanickingTexture;
impl Drop for PanickingTexture {
    fn drop(&mut self) {
        panic!("fixture GPU destructor panic");
    }
}
#[test]
fn destructor_panic_reports_abandonment_without_refunding_raw_or_callback_owners() {
    for exit in 0..3 {
        let mut r = runner();
        let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
        r.decoded(ticket);
        let gpu = p
            .own(())
            .uploaded(PanickingTexture, Request::Fit(extent()), Quality::Complete);
        r.poll();
        let id = gpu.id();
        r.retire(0).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match exit {
            0 => drop(gpu),
            1 => drop(gpu.retire()),
            _ => gpu.retire().complete(),
        }));
        assert!(result.is_err());
        let effects = r.poll();
        assert_eq!(acknowledgement(&effects, id).id(), id);
        assert_eq!(r.broker().used(), Bytes { cpu: 0, gpu: 2048 });
        r.release_gpu(acknowledgement(&effects, id));
        assert_eq!(r.broker().used(), Bytes::default());
    }
}

#[test]
fn growing_viewport_retries_the_same_pending_fit_intent() {
    let mut r = runner();
    let large = Extent { width: 64, height: 32 };
    let request = Request::Fit(large);
    let (ticket, p) = permit(r.demand(0, request).unwrap());
    assert!(matches!(r.image(0), Some(ImageState::Decoding { work, .. }) if work.plan.extent == extent()));
    r.decoded(ticket);
    let gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    assert!(!r.poll().iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    let effects = r.resize(0, large, Preview::Retained(gpu.id()), request).unwrap();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::Decode { plan, .. } if plan.extent == large))
    );
    let (_, p) = permit(effects);
    r.close();
    drop(p);
    gpu.retire().complete();
    r.poll();
}

#[test]
fn rejected_smaller_complete_upload_is_tagged_as_non_progress() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let preview = Request::Fit(Extent { width: 24, height: 12 });
    let old = p.own(()).uploaded((), preview, Quality::Provisional);
    r.poll();
    let (ticket, p) = permit(r.retry(0).unwrap());
    r.decoded(ticket);
    let incoming = p
        .own(())
        .uploaded((), Request::Fit(Extent { width: 16, height: 8 }), Quality::Complete);
    let id = incoming.id();
    let effects = r.poll();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::RetireTexture(retiring) if *retiring == id))
    );
    assert!(r.broker().slots().iter().any(|slot| matches!(slot,
        Slot::RetiringTexture(owner, _, CapacityCause::NonProgress) if owner.id == id)));
    r.close();
    incoming.retire().complete();
    old.retire().complete();
    r.poll();
}

#[test]
fn retiring_own_complete_preview_cannot_restart_provisional_replacement() {
    let mut r = runner();
    let request = Request::Fit(extent());
    let (ticket, p) = permit(r.demand(0, request).unwrap());
    r.decoded(ticket);
    let old = p.own(()).uploaded((), request, Quality::Complete);
    r.poll();
    let large = Extent { width: 64, height: 32 };
    let (ticket, p) = permit(
        r.resize(0, large, Preview::Retained(old.id()), Request::Fit(large))
            .unwrap(),
    );
    r.decoded(ticket);
    let next = p.own(()).uploaded((), Request::Fit(large), Quality::Provisional);
    let effects = r.poll();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, HostEffect::RetireTexture(id) if *id == old.id()))
    );
    assert!(matches!(r.image(0), Some(ImageState::Recoverable {
        work: Work { retained: RetainedView::Mounted(view), .. },
        cause: RecoveryCause::RefinementPending,
    }) if view.0 == next.id().0));
    old.retire().complete();
    assert!(!r.poll().iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    r.close();
    next.retire().complete();
    r.poll();
}

#[test]
fn four_move_only_leases_can_publish_both_notices_before_any_poll_without_loss() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let seen = wakes.clone();
    let (port, inbox) = Port::channel(Arc::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
    }));
    // Deliberately over-approximate real admission: all four upload and drop before any drain.
    for n in 1..=MAX_LEASES as u64 {
        let ticket = Ticket {
            generation: n,
            attempt: 1,
        };
        drop(
            WorkPermit::new(ticket, LeaseId(n), port.clone(), Bytes::default())
                .own(())
                .uploaded((), Request::Fit(extent()), Quality::Provisional),
        );
    }
    let notices: Vec<_> = inbox.try_iter().collect();
    assert_eq!(wakes.load(Ordering::SeqCst), 2 * MAX_LEASES);
    assert_eq!(notices.len(), 2 * MAX_LEASES);
    for n in 1..=MAX_LEASES as u64 {
        assert_eq!(
            notices
                .iter()
                .filter(|notice| matches!(notice, Notice::Uploaded { id, .. } if id.0 == n))
                .count(),
            1
        );
        assert_eq!(
            notices
                .iter()
                .filter(|notice| matches!(notice, Notice::Abandoned(id) if id.0 == n))
                .count(),
            1
        );
    }
}

#[test]
fn mismatched_complete_region_does_not_publish_refinement_progress() {
    let mut r = runner();
    let request = Request::Region {
        extent: extent(),
        level: 0,
        rect: [0, 0, 32, 16],
    };
    let wrong = Request::Region {
        extent: extent(),
        level: 0,
        rect: [32, 0, 32, 16],
    };
    let (ticket, p) = permit(r.demand(0, request).unwrap());
    r.decoded(ticket);
    let gpu = p.own(()).uploaded((), wrong, Quality::Complete);
    assert!(!r.poll().iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    assert!(r.broker().slots().iter().any(
        |slot| matches!(slot, Slot::RetiringTexture(owner, _, CapacityCause::NonProgress) if owner.id == gpu.id())
    ));
    assert!(matches!(
        r.image(0),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::Renderer,
            ..
        })
    ));
    r.close();
    gpu.retire().complete();
    r.poll();
}

#[test]
fn complete_region_cannot_replace_a_fit_or_publish_progress() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let wrong = Request::Region {
        extent: extent(),
        level: 0,
        rect: [0, 0, 32, 16],
    };
    let gpu = p.own(()).uploaded((), wrong, Quality::Complete);
    r.poll();
    let recoverable = matches!(
        r.image(0),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::Renderer,
            ..
        })
    );
    let non_progress = r
        .broker()
        .slots()
        .iter()
        .any(|s| matches!(s, Slot::RetiringTexture(owner, _, CapacityCause::NonProgress) if owner.id == gpu.id()));
    r.close();
    gpu.retire().complete();
    r.poll();
    assert!(recoverable, "a Region cannot certify the whole Fit");
    assert!(non_progress, "cross-kind completion cannot advance other refinements");
}

#[test]
fn terminal_retirement_order_does_not_change_replacement_progress() {
    for order in ["first", "second", "live"] {
        let terminal = order != "live";
        let mut r = runner();
        let large = Extent { width: 64, height: 32 };
        let (ticket, p) = permit(r.resize(0, large, Preview::Empty, Request::Fit(extent())).unwrap());
        r.decoded(ticket);
        let mut old = Some(p.own(()).uploaded((), Request::Fit(extent()), Quality::Provisional));
        r.poll();
        let (ticket, p) = permit(r.demand(1, Request::Fit(large)).unwrap());
        r.decoded(ticket);
        let neighbour = p.own(()).uploaded((), Request::Fit(extent()), Quality::Provisional);
        r.poll();
        let (ticket, p) = permit(r.demand(0, Request::Fit(large)).unwrap());
        r.decoded(ticket);
        let small = Request::Fit(Extent { width: 16, height: 8 });
        let incoming = match order {
            "first" => {
                old.take().unwrap().retire().complete();
                p.own(()).uploaded((), small, Quality::Complete)
            }
            "second" => {
                let incoming = p.own(()).uploaded((), small, Quality::Complete);
                old.take().unwrap().retire().complete();
                incoming
            }
            _ => p.own(()).uploaded((), small, Quality::Complete),
        };
        let effects = r.poll();
        let neighbour_woke = effects.iter().any(|e| matches!(e, HostEffect::Decode { image: 1, .. }));
        let expected = if terminal {
            CapacityCause::Change
        } else {
            CapacityCause::NonProgress
        };
        let cause_matches = r.broker().slots().iter().any(|s| {
            matches!(s,
            Slot::Texture(owner, _, _, cause) | Slot::RetiringTexture(owner, _, cause)
                if owner.id == incoming.id() && *cause == expected)
        });
        if let Some(old) = old.take() {
            old.retire().complete();
        }
        r.close();
        drop(effects);
        incoming.retire().complete();
        neighbour.retire().complete();
        r.poll();
        assert!(cause_matches, "order={order}");
        assert_eq!(neighbour_woke, terminal, "order={order}");
    }
}

#[test]
fn cpu_destructor_panic_cannot_refund_before_the_texture_destructor_finishes() {
    struct BlockingTexture(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);
    impl Drop for BlockingTexture {
        fn drop(&mut self) {
            self.0.send(()).unwrap();
            self.1.recv().unwrap();
        }
    }
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let (entered, wait) = std::sync::mpsc::channel();
    let (release, finish) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("upload-unwind-fixture".into())
        .spawn(move || {
            let _gpu = p.own(PanickingTexture).uploaded(
                BlockingTexture(entered, finish),
                Request::Fit(extent()),
                Quality::Complete,
            );
        })
        .unwrap();
    match wait.recv_timeout(DESTRUCTOR_WAIT) {
        Ok(()) => {}
        Err(RecvTimeoutError::Timeout) => {
            let _ = release.send(());
            panic!("texture destructor did not start within {DESTRUCTOR_WAIT:?}");
        }
        Err(RecvTimeoutError::Disconnected) => panic!("texture destructor disconnected before signalling"),
    }
    r.poll();
    let during = r.broker().used();
    release.send(()).unwrap();
    assert!(bounded_join(worker, "worker join", DESTRUCTOR_WAIT));
    r.poll();
    assert_eq!(during.gpu, 2048, "texture still exists at the poll barrier");
    assert_eq!(r.broker().used(), Bytes::default());
    assert!(matches!(
        r.image(0),
        Some(ImageState::Recoverable {
            cause: RecoveryCause::Infrastructure,
            ..
        })
    ));
}
