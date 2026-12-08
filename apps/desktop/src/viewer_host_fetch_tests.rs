//! Leased-fetch answer wiring (slice 3c-2a review fixes): fetch failures reach the
//! source machine across attempt spaces, retryable decode failures re-decode the
//! delivered bytes, progress follows the live fetch attempt, slow links are not
//! deadline-bound, and closing retires the in-flight fetch.
use super::shell_tests::{runtime, settle_gallery};
use super::viewer_host_staging_tests::{answer_failed, answer_progress, current, live_token, open_file};
use super::*;
use ente_feature_viewer::source::SourcePhase;
use ente_feature_viewer::{SlotState, ViewerProgress, ViewerState};
use ente_sync::{ViewerAnswer, ViewerFailure, ViewerTicket};
use rune::{Key, KeyEvent};

#[test]
fn a_fetch_failure_colliding_with_an_outstanding_decode_still_fails_the_fetch() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, b) = (items[0], items[1]);
    open_file(&mut rt, a);
    // A's decode owns a slots-machine attempt while the source still fetches under its
    // own counter; the staged admission stands in for the engine decode the fixture
    // runtime cannot run.
    let attempt = live_token(&rt, a);
    rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::FetchReady {
            file_id: a,
            attempt,
            source: ente_feature_viewer::FullSource::Synthetic { seed: a as u64 },
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    let decode = match open.current_slot().map(|s| &s.state) {
        Some(SlotState::Decoding { attempt, .. }) => *attempt,
        other => panic!("the slot is decoding: {other:?}"),
    };
    rt.state.pending_decodes.insert((a, decode));
    // Right to B: B's fetch mints the source attempt A's decode already holds. The
    // journey must keep that collision, or the test no longer pins the routing.
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(1.0);
    assert_eq!(current(&rt), b);
    let live = live_token(&rt, b);
    assert_eq!(
        live, decode,
        "B's source attempt collides with A's outstanding decode attempt"
    );
    answer_failed(&mut rt, b, ViewerFailure::Transient);
    assert!(
        matches!(
            rt.state.viewer_source.phase(),
            SourcePhase::Retrying { file, attempt, retries: 1, .. } if file == b && attempt == live
        ),
        "a fetch failure reaches the source machine even when its attempt is an \
         outstanding decode attempt: {:?}",
        rt.state.viewer_source.phase()
    );
}

#[test]
fn a_retryable_decode_failure_redecodes_the_delivered_bytes() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    // Stage the engine delivery the fixture runtime cannot run: the source shows the
    // file and remembers its path, while the slots decode it through the staged
    // synthetic ready the host's answer mapping would dispatch.
    let attempt = live_token(&rt, id);
    ente_feature_viewer::source::step(
        &mut rt.state.viewer_source,
        0.0,
        ente_feature_viewer::source::SourceEvent::Ready {
            file: id,
            attempt,
            path: std::path::PathBuf::from(ente_feature_viewer::fixture::FIT_FIXTURE),
        },
    );
    assert!(
        matches!(rt.state.viewer_source.phase(), SourcePhase::Showing { file, .. } if file == id),
        "the source shows the delivered file: {:?}",
        rt.state.viewer_source.phase()
    );
    rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::FetchReady {
            file_id: id,
            attempt,
            source: ente_feature_viewer::FullSource::Synthetic { seed: id as u64 },
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    let decode = match open.current_slot().map(|s| &s.state) {
        Some(SlotState::Decoding { attempt, .. }) => *attempt,
        other => panic!("the slot is decoding: {other:?}"),
    };
    rt.state.pending_decodes.insert((id, decode));
    // A retryable decode failure through the host answer path backs the slot off.
    let ticket = ViewerTicket {
        generation: 0,
        attempt: decode,
        file_id: id,
    };
    rt.update(|state, tx| {
        viewer_host::answer(state, 0.0, ticket, ViewerAnswer::Failed(ViewerFailure::Transient), tx);
    });
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    assert!(
        matches!(open.current_slot().map(|s| &s.state), Some(SlotState::Backoff { .. })),
        "a retryable decode failure backs off: {:?}",
        open.current_slot().map(|s| &s.state)
    );
    // Past the backoff the slots re-admit; the host re-dispatches the delivery, so the
    // slot decodes again instead of sticking in Fetching with zoom dead and no Retry.
    rt.frame(1.0);
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    let again = match open.current_slot().map(|s| &s.state) {
        Some(SlotState::Decoding { attempt, .. }) => *attempt,
        other => panic!("the slot re-decodes the delivered bytes: {other:?}"),
    };
    assert_ne!(again, decode, "the re-decode owns a fresh attempt");
    // Completing the re-decode paints with natural dimensions, so zoom returns.
    let pixels = vec![128u8; 320 * 200 * 4];
    let fx = rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::Decoded {
            file_id: id,
            attempt: again,
            result: Ok(ente_feature_viewer::DecodedImage {
                rgba: ente_media::Rgba {
                    width: 320,
                    height: 200,
                    pixels,
                },
                exif: None,
            }),
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, ente_feature_viewer::ViewerEffect::Rebuild)),
        "a decoded photo rebuilds"
    );
    rt.update(|_, tx| tx.request_poll());
    rt.frame(0.1);
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    assert_eq!(open.current_image_dims(), Some((320, 200)));
    assert!(open.is_zoomable(), "zoom recovers with the re-decode");
}

#[test]
fn download_progress_follows_the_live_fetch_attempt() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, b) = (items[0], items[1]);
    open_file(&mut rt, a);
    // Complete A's decode first, so B's later admission diverges deterministically
    // from its source attempt: the decode allocates from the slots counter while
    // the source counter advances only per fetch.
    let first = live_token(&rt, a);
    rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::FetchReady {
            file_id: a,
            attempt: first,
            source: ente_feature_viewer::FullSource::Synthetic { seed: a as u64 },
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    let done = match open.current_slot().map(|s| &s.state) {
        Some(SlotState::Decoding { attempt, .. }) => *attempt,
        other => panic!("the slot is decoding: {other:?}"),
    };
    let pixels = vec![128u8; 64 * 48 * 4];
    rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::Decoded {
            file_id: a,
            attempt: done,
            result: Ok(ente_feature_viewer::DecodedImage {
                rgba: ente_media::Rgba {
                    width: 64,
                    height: 48,
                    pixels,
                },
                exif: None,
            }),
        },
    );
    rt.frame(0.1);
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(1.0);
    assert_eq!(current(&rt), b);
    // The second photo's slot attempt already diverges from its source attempt; the
    // journey must keep that divergence, or the test no longer pins the mapping.
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    let slot = match open.current_slot().map(|s| &s.state) {
        Some(SlotState::Fetching { attempt, .. }) => *attempt,
        other => panic!("the slot is fetching: {other:?}"),
    };
    let live = live_token(&rt, b);
    assert_ne!(slot, live, "the slot and source attempts diverge after the first photo");
    answer_progress(
        &mut rt,
        b,
        ente_sync::FetchProgress::Downloading {
            loaded: 420_000,
            total: Some(1_000_000),
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    assert!(
        matches!(
            open.current_progress(),
            Some(ViewerProgress::Downloading {
                percentage: Some(42),
                ..
            })
        ),
        "the second photo shows 42%: {:?}",
        open.current_progress()
    );
    // A source retry mints a new attempt; progress for it still shows.
    answer_failed(&mut rt, b, ViewerFailure::Transient);
    rt.frame(1.0);
    let retried = live_token(&rt, b);
    assert!(retried > live, "the backoff re-admits under a new attempt");
    answer_progress(
        &mut rt,
        b,
        ente_sync::FetchProgress::Downloading {
            loaded: 1_000_000,
            total: Some(1_000_000),
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    assert!(
        matches!(open.current_progress(), Some(ViewerProgress::Decrypting)),
        "a retried fetch still reports progress: {:?}",
        open.current_progress()
    );
}

#[test]
fn a_slow_link_transfer_is_not_bound_by_a_practical_deadline() {
    // The largest fetch the lane admits (129 MiB) at a 50 kbps trickle takes ~6 h;
    // Electron awaits the download fetch with no timeout at all. The attempt-tagged
    // fence must sit far beyond any such transfer so it never decides a download in
    // practice — a wedged fetch still terminates first in the transport's own
    // connect (15 s) and per-read (30 s) timeouts.
    let bound = viewer_host::fetch_deadline().saturating_duration_since(tokio::time::Instant::now());
    assert!(
        bound >= std::time::Duration::from_secs(12 * 3600),
        "the fetch fence never decides a download: {bound:?}"
    );
}

#[test]
fn closing_the_viewer_retires_the_in_flight_fetch() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, b) = (items[0], items[1]);
    open_file(&mut rt, a);
    // Complete A's decode, so B's later admission diverges deterministically from its
    // source attempt: the cancel must name the source attempt, not the slot attempt
    // the effect carries.
    let attempt = live_token(&rt, a);
    rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::FetchReady {
            file_id: a,
            attempt,
            source: ente_feature_viewer::FullSource::Synthetic { seed: a as u64 },
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    let decode = match open.current_slot().map(|s| &s.state) {
        Some(SlotState::Decoding { attempt, .. }) => *attempt,
        other => panic!("the slot is decoding: {other:?}"),
    };
    rt.state.pending_decodes.insert((a, decode));
    let pixels = vec![128u8; 64 * 48 * 4];
    rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::Decoded {
            file_id: a,
            attempt: decode,
            result: Ok(ente_feature_viewer::DecodedImage {
                rgba: ente_media::Rgba {
                    width: 64,
                    height: 48,
                    pixels,
                },
                exif: None,
            }),
        },
    );
    rt.frame(0.1);
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    assert!(
        matches!(open.current_slot().map(|s| &s.state), Some(SlotState::Ready { .. })),
        "A decodes: {:?}",
        open.current_slot().map(|s| &s.state)
    );
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(1.0);
    assert_eq!(current(&rt), b);
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    let slot = match open.current_slot().map(|s| &s.state) {
        Some(SlotState::Fetching { attempt, .. }) => *attempt,
        other => panic!("the slot is fetching: {other:?}"),
    };
    let live = live_token(&rt, b);
    assert_ne!(slot, live, "the slot and source attempts diverge");
    // A decode retired without cleanup must not outlive the session it belonged to.
    rt.state.pending_decodes.insert((a, 999));
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0);
    assert!(!rt.state.viewer.state().is_open(), "Esc closes the viewer");
    assert!(
        rt.state.pending_decodes.is_empty(),
        "closing drops retired decode attempts"
    );
    assert_eq!(
        rt.state.test_sent_viewer,
        [
            viewer_host::TestViewerSent::CancelFetch { attempt: live },
            viewer_host::TestViewerSent::CancelFetch { attempt: slot },
            viewer_host::TestViewerSent::Close,
        ],
        "the close retires the live fetch, the slot's superseded attempt, then the runner"
    );
}

#[test]
fn leaving_for_a_video_retires_the_live_fetch() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, v) = (items[0], items[1]);
    open_file(&mut rt, a);
    let live = live_token(&rt, a);
    // The neighbour becomes a video the Fit path cannot draw; it stays in the
    // prefetch window, so the slots keep the still without cancelling it.
    rt.state.gallery.model.items[1].kind = ente_feature_gallery::FileKind::Video;
    rt.frame(1.0);
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(1.0);
    assert_eq!(current(&rt), v);
    assert!(
        matches!(rt.state.viewer_source.phase(), SourcePhase::Idle),
        "a video current owns no fetch: {:?}",
        rt.state.viewer_source.phase()
    );
    assert_eq!(
        rt.state.test_sent_viewer,
        [viewer_host::TestViewerSent::CancelFetch { attempt: live }],
        "leaving the still retires its fetch even though no replacement arrives"
    );
}

#[test]
fn a_decode_failure_during_a_refetch_reaches_the_decode_not_the_source() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, v) = (items[0], items[1]);
    open_file(&mut rt, a);
    // A's decode is outstanding when the user detours to a video and back. The
    // detour issues no source fetch, so the return refetch reuses the decode's
    // number — a same-file attempt collision the routing must survive.
    let attempt = live_token(&rt, a);
    rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::FetchReady {
            file_id: a,
            attempt,
            source: ente_feature_viewer::FullSource::Synthetic { seed: a as u64 },
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    let decode = match open.current_slot().map(|s| &s.state) {
        Some(SlotState::Decoding { attempt, .. }) => *attempt,
        other => panic!("the slot is decoding: {other:?}"),
    };
    rt.state.pending_decodes.insert((a, decode));
    rt.state.gallery.model.items[1].kind = ente_feature_gallery::FileKind::Video;
    rt.frame(1.0);
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(1.0);
    assert_eq!(current(&rt), v);
    rt.key(KeyEvent::from(Key::Left));
    rt.frame(1.0);
    assert_eq!(current(&rt), a);
    let live = live_token(&rt, a);
    assert_eq!(
        live, decode,
        "the return refetch collides with the outstanding decode attempt"
    );
    // Corrupt bytes fail the decode terminally; the fetch they collide with is
    // healthy and must not consume a retry for them.
    let ticket = ViewerTicket {
        generation: 0,
        attempt: decode,
        file_id: a,
    };
    rt.update(|state, tx| {
        viewer_host::answer(
            state,
            0.0,
            ticket,
            ViewerAnswer::Failed(ViewerFailure::Decode(ente_media::full::FullError::Decode(
                ente_media::DecodeError::Malformed("bad bytes".into()),
            ))),
            tx,
        );
    });
    rt.frame(0.1);
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    assert!(
        matches!(open.current_slot().map(|s| &s.state), Some(SlotState::Failed { .. })),
        "a same-file decode failure fails the slot: {:?}",
        open.current_slot().map(|s| &s.state)
    );
    assert!(
        matches!(
            rt.state.viewer_source.phase(),
            SourcePhase::Fetching { file, attempt, .. } if file == a && attempt == live
        ),
        "the live refetch survives the colliding decode failure: {:?}",
        rt.state.viewer_source.phase()
    );
}

#[test]
fn a_dropped_decode_stops_shadowing_later_fetch_failures() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, far) = (items[0], items[5]);
    open_file(&mut rt, a);
    let attempt = live_token(&rt, a);
    rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::FetchReady {
            file_id: a,
            attempt,
            source: ente_feature_viewer::FullSource::Synthetic { seed: a as u64 },
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer open");
    };
    let decode = match open.current_slot().map(|s| &s.state) {
        Some(SlotState::Decoding { attempt, .. }) => *attempt,
        other => panic!("the slot is decoding: {other:?}"),
    };
    rt.state.pending_decodes.insert((a, decode));
    // Far enough that A leaves the prefetch window: its dropped decode retires
    // without an answer, so its record must go with it.
    for _ in 0..5 {
        rt.key(KeyEvent::from(Key::Right));
        rt.frame(1.0);
    }
    assert_eq!(current(&rt), far);
    assert!(
        !rt.state.pending_decodes.iter().any(|&(f, _)| f == a),
        "a superseded decode stops shadowing fetch failures: {:?}",
        rt.state.pending_decodes
    );
}
