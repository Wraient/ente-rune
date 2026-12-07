//! Contract tests for #109 broker/runner review items (c), (b), runner.rs:152 and broker.rs:259.
use super::*;
use crate::image_protocol::broker::{BrokerState, Slot};
use crate::image_protocol::leases::GpuTeardown;
use log::{Level, LevelFilter, Log, Metadata, Record};
use std::sync::Mutex;

#[expect(clippy::disallowed_methods)] // reason: subprocess test startup reads its own recursion marker
fn child_fixture(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

fn abandoned(effects: Vec<HostEffect>) -> GpuTeardown {
    effects
        .into_iter()
        .find_map(|e| match e {
            HostEffect::AbandonedTexture(ack) => Some(ack),
            _ => None,
        })
        .expect("abandonment acknowledgement")
}

struct CaptureLogger {
    messages: Mutex<Vec<String>>,
}

impl Log for CaptureLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= Level::Warn
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            self.messages
                .lock()
                .expect("logger lock")
                .push(format!("{}: {}", record.level(), record.args()));
        }
    }

    fn flush(&self) {}
}

#[test]
fn foreign_and_mismatched_teardown_acks_log_warnings() {
    const CHILD: &str = "ENTE_FOREIGN_ACK_LOG_FIXTURE";
    if child_fixture(CHILD) {
        let logger = Box::leak(Box::new(CaptureLogger {
            messages: Mutex::new(Vec::new()),
        }));
        log::set_logger(logger).expect("install logger");
        log::set_max_level(LevelFilter::Warn);

        let mut a = runner();
        let mut b = runner();
        let (ta, pa) = permit(a.demand(0, Request::Fit(extent())).unwrap());
        let (tb, pb) = permit(b.demand(0, Request::Fit(extent())).unwrap());
        a.decoded(ta);
        b.decoded(tb);
        let ga = pa.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
        let gb = pb.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
        a.poll();
        b.poll();
        drop(ga);
        drop(gb);
        let aa = abandoned(a.poll());
        let ab = abandoned(b.poll());

        // Foreign ack against runner b must warn loudly.
        b.release_gpu(&aa);
        // Valid first ack on a clears Slot::Abandoned; a second ack for the same id is now mismatched and must warn.
        a.release_gpu(&aa);
        a.release_gpu(&aa);
        b.release_gpu(&ab);

        let recorded = logger.messages.lock().expect("logger lock");
        assert!(
            recorded
                .iter()
                .any(|msg| msg.contains("WARN") && msg.contains("foreign")),
            "expected loud warning for foreign ack, got: {recorded:?}"
        );
        assert!(
            recorded
                .iter()
                .any(|msg| msg.contains("WARN") && msg.contains("non-abandoned")),
            "expected loud warning for mismatched ack, got: {recorded:?}"
        );
        a.close();
        b.close();
        a.poll();
        b.poll();
        return;
    }

    let executable = std::env::current_exe().unwrap();
    let output = std::process::Command::new(executable)
        .args([
            "--exact",
            "image_protocol::runner::tests::contract::foreign_and_mismatched_teardown_acks_log_warnings",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "child failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn never_ack_abandonment_holds_slot_fail_closed_and_prevents_close_until_release() {
    let mut r = runner();
    let (ticket, p) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(ticket);
    let gpu = p.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    let abandoned_id = gpu.id();
    r.poll();

    // Dropping without retirement abandons the GPU texture.
    drop(gpu);
    let effects = r.poll();
    let ack = abandoned(effects);

    // Intentionally NEVER call r.release_gpu(&ack) yet.
    // 1. Slot remains Abandoned and GPU bytes remain charged (fail closed).
    assert!(matches!(r.broker().by_id(abandoned_id), Some(Slot::Abandoned(..))));
    assert_eq!(r.broker().used(), Bytes { cpu: 0, gpu: 2048 });
    // 2. Subsequent polls emit no recovery decode loop and do not clear the slot.
    let retry_effects = r.poll();
    assert!(retry_effects.is_empty(), "idle poll after never-ack must emit nothing");
    assert!(!matches!(
        r.image(0),
        Some(ImageState::Decoding { .. } | ImageState::Reserving { .. })
    ));

    // 3. Closing waits in BrokerState::Closing until release_gpu(&ack) finally arrives.
    let close_effects = r.close();
    assert!(!close_effects.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    assert!(matches!(r.broker(), BrokerState::Closing(_)));
    assert!(!matches!(r.broker(), BrokerState::Closed));

    // 4. Only once release_gpu(&ack) is delivered does the broker reach Closed and release GPU accounting.
    r.release_gpu(&ack);
    assert!(matches!(r.broker(), BrokerState::Closed));
    assert_eq!(r.broker().used(), Bytes::default());
}

#[test]
fn resize_reusing_visible_texture_updates_fit_intent_for_recovery_and_intermediate_resize() {
    let mut r = runner();
    let large = Extent { width: 64, height: 32 };
    let medium = Extent { width: 48, height: 24 };
    let small = Extent { width: 32, height: 16 };
    let (ticket, p) = permit(r.resize(0, large, Preview::Empty, Request::Fit(large)).unwrap());
    r.decoded(ticket);
    let gpu = p.own(()).uploaded((), Request::Fit(large), Quality::Complete);
    r.poll();

    // Shrink viewport while reusing the visible larger texture.
    let shrink = r
        .resize(0, small, Preview::Retained(gpu.id()), Request::Fit(small))
        .unwrap();
    assert!(!shrink.iter().any(|e| matches!(e, HostEffect::ResizeRefused)));
    assert!(!shrink.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    assert!(matches!(
        r.image(0),
        Some(ImageState::Visible { request, .. }) if *request == Request::Fit(small)
    ));

    // Grow partway back to an extent still covered by the uploaded texture: no decode needed, intent updates.
    let mid = r
        .resize(0, medium, Preview::Retained(gpu.id()), Request::Fit(medium))
        .unwrap();
    assert!(!mid.iter().any(|e| matches!(e, HostEffect::ResizeRefused)));
    assert!(!mid.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    assert!(matches!(
        r.image(0),
        Some(ImageState::Visible { request, .. }) if *request == Request::Fit(medium)
    ));

    // Drop/abandon the reused texture and ack it: recovery must decode the latest Fit intent (medium), not large.
    drop(gpu);
    let ack = abandoned(r.poll());
    let recovery = r.release_gpu(&ack);
    let recovered = recovery.into_iter().find_map(|e| match e {
        HostEffect::Decode { request, plan, .. } => Some((request, plan.extent)),
        _ => None,
    });
    assert_eq!(
        recovered,
        Some((Request::Fit(medium), medium)),
        "device-loss recovery after shrinking/intermediate resize must decode the latest Fit intent"
    );
    r.close();
    r.poll();
}

#[test]
fn resize_rejects_neighbour_retained_preview_lease() {
    let mut r = runner();
    let (t0, p0) = permit(r.demand(0, Request::Fit(extent())).unwrap());
    r.decoded(t0);
    let tex0 = p0.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();

    let (t1, p1) = permit(r.demand(1, Request::Fit(extent())).unwrap());
    r.decoded(t1);
    let tex1 = p1.own(()).uploaded((), Request::Fit(extent()), Quality::Complete);
    r.poll();

    let large = Extent { width: 64, height: 32 };
    let effects = r
        .resize(0, large, Preview::Retained(tex1.id()), Request::Fit(large))
        .unwrap();
    assert!(
        effects.iter().any(|e| matches!(e, HostEffect::ResizeRefused)),
        "neighbour texture lease must be refused for current-image resize"
    );
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::Decode { .. })));
    assert!(!effects.iter().any(|e| matches!(e, HostEffect::RetireTexture(_))));

    r.close();
    tex0.retire().complete();
    tex1.retire().complete();
    r.poll();
}
