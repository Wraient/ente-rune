//! Offline simulated renderer: no new demand or external capacity after the initial pair.
use super::*;
use std::collections::VecDeque;

#[test]
fn provisional_neighbors_settle_after_their_initial_decodes() {
    let mut r = runner();
    let mut queue = VecDeque::from(r.demand(0, Request::Fit(extent())).unwrap());
    queue.extend(r.demand(1, Request::Fit(extent())).unwrap());
    let mut owners: Vec<GpuResource<()>> = vec![];
    let mut decodes = 0;
    for _ in 0..128 {
        for effect in std::mem::take(&mut queue) {
            match effect {
                HostEffect::Decode { ticket, permit, .. } => {
                    decodes += 1;
                    queue.extend(r.decoded(ticket));
                    owners.push(permit.own(()).uploaded((), Request::Fit(extent()), Quality::Provisional));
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
    let settled = queue.is_empty();
    r.close();
    drop(queue);
    for owner in owners {
        owner.retire().complete();
    }
    r.poll();
    assert!(settled && decodes == 2, "provisional feedback: settled={settled}, decodes={decodes}");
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
        let gpu = p.own(()).uploaded(PanickingTexture, Request::Fit(extent()), Quality::Complete);
        r.poll();
        let id = gpu.id();
        r.retire(0).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match exit {
            0 => drop(gpu),
            1 => drop(gpu.retire()),
            _ => gpu.retire().complete(),
        }));
        assert!(result.is_err());
        assert!(r.poll().iter().any(|effect| matches!(effect, HostEffect::AbandonedTexture(old) if *old == id)));
        assert_eq!(r.broker().used(), Bytes { cpu: 0, gpu: 2048 });
        r.release_gpu(id);
        assert_eq!(r.broker().used(), Bytes::default());
    }
}
