//! Slice 3c-2a detail journeys: the slots-owned decode paints the Ready slot with the
//! image's natural dimensions (zoom control/zoom/pan), and decode failures route to the
//! slot machine instead of refetching. Engine answers are staged through `answer` and the
//! viewer dispatch, covering the host wiring without a real worker.
use super::shell_tests::{runtime, settle_gallery};
use super::*;
use ente_feature_viewer::source::SourcePhase;
use ente_feature_viewer::{SlotState, ViewerProgress, ViewerState, ZoomState};
use ente_sync::{Event as EngineEvent, ViewerAnswer, ViewerFailure, ViewerTicket};
use rune::{Key, KeyEvent};

/// The attempt the source is fetching `id` under, for an engine answer's ticket.
fn live_token(rt: &rune::Runtime<State>, id: i64) -> u64 {
    rt.state
        .viewer_source
        .fetch_attempt(id)
        .expect("the source is fetching this file")
}

fn current(rt: &rune::Runtime<State>) -> i64 {
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    open.current_item().id
}

/// Opens the viewer through the app path (no tile press needed for these journeys).
fn open_file(rt: &mut rune::Runtime<State>, id: i64) {
    rt.state.gallery.open(id);
    rt.frame(1.0);
}

/// Stages a leased-fetch failure answer for the live attempt, through the host path the
/// wiring uses for engine replies.
fn answer_failed(rt: &mut rune::Runtime<State>, id: i64, failure: ViewerFailure) {
    let token = live_token(rt, id);
    let ticket = ViewerTicket {
        generation: 0,
        attempt: token,
        file_id: id,
    };
    rt.update(|state, tx| {
        // `now` 0.0 puts the backoff due in the past, so the next frame re-admits
        // deterministically whatever the frame clock reads.
        viewer_host::answer(state, 0.0, ticket, ViewerAnswer::Failed(failure), tx);
    });
}

/// Stages a synthetic decode for the live slot, standing in for the engine decode the
/// fixture runtime cannot run: fetch already completed, decode answers now.
fn answer_decoded(rt: &mut rune::Runtime<State>, id: i64, width: u32, height: u32) {
    let attempt = live_token(rt, id);
    let pixels = vec![128u8; width as usize * height as usize * 4];
    let fx = rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::FetchReady {
            file_id: id,
            attempt,
            source: ente_feature_viewer::FullSource::Synthetic { seed: id as u64 },
        },
    );
    assert!(
        fx.iter().any(|e| matches!(
            e,
            ente_feature_viewer::ViewerEffect::DecodeFull { file_id, .. } if *file_id == id
        )),
        "a ready fetch issues its decode"
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    let attempt = match open.current_slot().map(|s| &s.state) {
        Some(ente_feature_viewer::SlotState::Decoding { attempt, .. }) => *attempt,
        other => panic!("the slot is decoding: {other:?}"),
    };
    let fx = rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::Decoded {
            file_id: id,
            attempt,
            result: Ok(ente_feature_viewer::DecodedImage {
                rgba: ente_media::Rgba { width, height, pixels },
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
}

/// Stages leased-fetch progress for the live attempt, through the host path the wiring
/// uses for engine progress events.
fn answer_progress(rt: &mut rune::Runtime<State>, id: i64, progress: ente_sync::FetchProgress) {
    let token = live_token(rt, id);
    let ticket = ViewerTicket {
        generation: 0,
        attempt: token,
        file_id: id,
    };
    rt.state.test_event = Some(EngineEvent::ViewerProgress { ticket, progress });
    rt.update(|_, tx| tx.request_poll());
    rt.frame(0.1);
}

#[test]
fn a_refused_leased_fetch_retries_then_shows_the_retryable_failure() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    // The fixture gallery has no engine: an engine-sourced leased fetch is refused.
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    assert!(
        matches!(rt.state.viewer_source.phase(), SourcePhase::Retrying { file, .. } if file == id),
        "a refused fetch waits on its backoff timer: {:?}",
        rt.state.viewer_source.phase()
    );
    // Each due retry is refused again; the fourth failure is the retryable terminal state.
    for delay in [0.5, 1.0, 2.0] {
        rt.frame(delay);
        assert!(
            matches!(
                rt.state.viewer_source.phase(),
                SourcePhase::Retrying { .. } | SourcePhase::Failed { .. }
            ),
            "refused retries back off, then fail terminally: {:?}",
            rt.state.viewer_source.phase()
        );
    }
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Failed {
            file: id,
            retryable: true
        }
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        matches!(
            open.current_progress(),
            Some(ViewerProgress::Failed { retryable: true, .. })
        ),
        "the viewer shows the retryable failure: {:?}",
        open.current_progress()
    );
    let (x, y) = rt.find("viewer-retry").expect("the Retry button is shown");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert!(
        matches!(rt.state.viewer_source.phase(), SourcePhase::Retrying { file, retries: 1, .. } if file == id),
        "Retry starts a fresh bounded sequence: {:?}",
        rt.state.viewer_source.phase()
    );
}

#[test]
fn an_admitted_fetch_that_fails_retries_then_shows_the_retryable_failure() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    // The fixture runtime has no engine; staging the admission keeps the slot fetching
    // so the host journey covers the wiring without a real worker.
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    assert!(
        matches!(rt.state.viewer_source.phase(), SourcePhase::Fetching { file, retries: 0, .. } if file == id),
        "the request is admitted and awaits its first answer: {:?}",
        rt.state.viewer_source.phase()
    );
    let fail = |rt: &mut rune::Runtime<State>, retries: u8, delay: f64| {
        answer_failed(rt, id, ViewerFailure::Transient);
        assert!(
            matches!(
                rt.state.viewer_source.phase(),
                SourcePhase::Retrying { file, retries: pending, .. } if file == id && pending == retries
            ),
            "failure {retries} waits on its backoff: {:?}",
            rt.state.viewer_source.phase()
        );
        rt.frame(delay);
        assert!(
            matches!(
                rt.state.viewer_source.phase(),
                SourcePhase::Fetching { file, retries: next, .. } if file == id && next == retries
            ),
            "the backoff re-admits the file: {:?}",
            rt.state.viewer_source.phase()
        );
    };
    fail(&mut rt, 1, 0.5);
    fail(&mut rt, 2, 1.0);
    fail(&mut rt, 3, 2.0);
    // The fourth failure exhausts the bounded sequence and reaches the viewer's Retry.
    answer_failed(&mut rt, id, ViewerFailure::Transient);
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Failed {
            file: id,
            retryable: true
        }
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        matches!(
            open.current_progress(),
            Some(ViewerProgress::Failed { retryable: true, .. })
        ),
        "the viewer shows the retryable failure: {:?}",
        open.current_progress()
    );
    // The status island paints on the next frame.
    rt.frame(0.1);
    let (x, y) = rt.find("viewer-retry").expect("the Retry button is shown");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert!(
        matches!(rt.state.viewer_source.phase(), SourcePhase::Fetching { file, retries: 0, .. } if file == id),
        "Retry starts a fresh bounded sequence: {:?}",
        rt.state.viewer_source.phase()
    );
}

#[test]
fn a_non_retryable_fetch_failure_is_terminal_and_offers_no_retry() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    // A file sync hid, archived or trashed mid-download publishes the terminal failure
    // (the leased lane rechecks visibility at publish time, as the legacy lane did); a
    // retry would hit the same refusal, so the viewer must stop loading at once.
    answer_failed(&mut rt, id, ViewerFailure::Permanent);
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Failed {
            file: id,
            retryable: false
        }
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        matches!(
            open.current_progress(),
            Some(ViewerProgress::Failed { retryable: false, .. })
        ),
        "the viewer shows the permanent failure: {:?}",
        open.current_progress()
    );
    assert!(
        rt.find("viewer-retry").is_none(),
        "a permanent failure must not offer a retry that cannot succeed"
    );
}

#[test]
fn an_unavailable_fetch_stays_retryable() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    // Infrastructure failures (a wedged decode lane, an expired deadline) can clear;
    // only content failures are terminal, so the viewer keeps offering Retry. Decode
    // answers cannot arrive for a fetch the host never decoded; they stay retryable
    // defensively instead of stranding the slot.
    for failure in [ViewerFailure::Unavailable, ViewerFailure::Deadline] {
        answer_failed(&mut rt, id, failure);
        assert!(
            matches!(
                rt.state.viewer_source.phase(),
                SourcePhase::Retrying { .. } | SourcePhase::Failed { retryable: true, .. }
            ),
            "infrastructure failures stay retryable: {:?}",
            rt.state.viewer_source.phase()
        );
        // Back off and re-admit for the next variant, unless the sequence exhausted.
        if matches!(rt.state.viewer_source.phase(), SourcePhase::Retrying { .. }) {
            rt.frame(2.0);
        } else {
            break;
        }
    }
}

#[test]
fn a_fetch_failure_for_a_file_the_source_is_not_fetching_changes_nothing() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (id, other) = (items[0], items[1]);
    open_file(&mut rt, id);
    let before = rt.state.viewer_source.phase();
    assert!(
        matches!(before, SourcePhase::Fetching { file, attempt: 1, retries: 0 } if file == id),
        "the request is admitted: {before:?}"
    );
    // The engine can answer a request the viewer already left; it must not fail the live one.
    let ticket = ViewerTicket {
        generation: 0,
        attempt: 1,
        file_id: other,
    };
    rt.update(|state, tx| {
        viewer_host::answer(state, 0.0, ticket, ViewerAnswer::Failed(ViewerFailure::Transient), tx);
    });
    rt.frame(0.1);
    assert_eq!(
        rt.state.viewer_source.phase(),
        before,
        "a failure for a file the source is not fetching changes nothing"
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        !matches!(open.current_progress(), Some(ViewerProgress::Failed { .. })),
        "the live file keeps fetching: {:?}",
        open.current_progress()
    );
}

#[test]
fn a_stale_answer_for_a_refetched_file_changes_nothing() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, b) = (items[0], items[1]);
    open_file(&mut rt, a);
    let first = live_token(&rt, a);
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Fetching {
            file: a,
            attempt: first,
            retries: 0
        }
    );
    // A → B → A: the return request fetches A under a new attempt, while the first A
    // download may still answer after the return poll drained.
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(1.0);
    assert_eq!(current(&rt), b);
    rt.key(KeyEvent::from(Key::Left));
    rt.frame(1.0);
    assert_eq!(current(&rt), a);
    let live = live_token(&rt, a);
    assert!(live > first, "the return request owns a new attempt: {live}");
    // The first request's failure answers `first`, not the return.
    let ticket = ViewerTicket {
        generation: 0,
        attempt: first,
        file_id: a,
    };
    rt.update(|state, tx| {
        viewer_host::answer(state, 0.0, ticket, ViewerAnswer::Failed(ViewerFailure::Permanent), tx);
    });
    rt.frame(0.1);
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Fetching {
            file: a,
            attempt: live,
            retries: 0
        },
        "a stale terminal failure must not fail the return request"
    );
    // The live attempt's own answer still lands.
    answer_failed(&mut rt, a, ViewerFailure::Transient);
    assert!(
        matches!(
            rt.state.viewer_source.phase(),
            SourcePhase::Retrying { file, attempt, retries: 1, .. } if file == a && attempt == live
        ),
        "the live failure backs off: {:?}",
        rt.state.viewer_source.phase()
    );
}

#[test]
fn download_progress_mirrors_the_official_states() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    assert!(live_token(&rt, id) > 0, "the request is admitted");
    // Preparing: the official `preparing_download` status with no percentage.
    answer_progress(&mut rt, id, ente_sync::FetchProgress::Preparing);
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        matches!(open.current_progress(), Some(ViewerProgress::Preparing)),
        "preparing shows: {:?}",
        open.current_progress()
    );
    assert!(rt.find("viewer-status").is_some(), "the status island shows");
    // Downloading with a total: status plus the floored percentage.
    answer_progress(
        &mut rt,
        id,
        ente_sync::FetchProgress::Downloading {
            loaded: 420_000,
            total: Some(1_000_000),
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        matches!(
            open.current_progress(),
            Some(ViewerProgress::Downloading {
                percentage: Some(42),
                ..
            })
        ),
        "known-total progress shows 42%: {:?}",
        open.current_progress()
    );
    assert!(rt.find("viewer-progress").is_some(), "the percentage shows");
    // An unknown total stays indeterminate: no percentage, still downloading.
    answer_progress(
        &mut rt,
        id,
        ente_sync::FetchProgress::Downloading {
            loaded: 10,
            total: None,
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        matches!(
            open.current_progress(),
            Some(ViewerProgress::Downloading { percentage: None, .. })
        ),
        "unknown-total progress stays indeterminate: {:?}",
        open.current_progress()
    );
    assert!(rt.find("viewer-progress").is_none(), "no percentage without a total");
    // A complete body decrypts: the official `decrypting` status.
    answer_progress(
        &mut rt,
        id,
        ente_sync::FetchProgress::Downloading {
            loaded: 1_000_000,
            total: Some(1_000_000),
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        matches!(open.current_progress(), Some(ViewerProgress::Decrypting)),
        "a complete body decrypts: {:?}",
        open.current_progress()
    );
}

#[test]
fn a_decoded_photo_paints_and_unlocks_zoom_and_pan() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    // The Ready slot carries the image's natural dimensions, so zoom, pan and the
    // zoom control work for grid-opened stills; the decode requests higher-resolution
    // detail and never magnifies the Fit bitmap as the final result.
    answer_decoded(&mut rt, id, 1600, 1000);
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert_eq!(open.current_image_dims(), Some((1600, 1000)));
    assert!(open.is_zoomable(), "a decoded still is zoomable");
    assert!(
        open.current_progress().is_none(),
        "a decoded photo hides its status: {:?}",
        open.current_progress()
    );
    rt.find("viewer-zoom").expect("the zoom control shows");
    // The zoom preset and pan move through the real key paths.
    rt.key(KeyEvent::from(Key::Text("z".into())));
    rt.frame(1.0);
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        !matches!(open.zoom(), ZoomState::Fit),
        "Z leaves the fit preset: {:?}",
        open.zoom()
    );
    rt.key(KeyEvent::from(Key::Text("a".into())));
    rt.frame(1.0);
}

#[test]
fn a_decode_failure_must_not_refetch_the_file() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
    rt.state.test_fetch_admitted = true;
    let id = rt.state.gallery.model.items[0].id;
    open_file(&mut rt, id);
    // Reach Decoding through the staged synthetic decode, then fence the issued
    // decode attempt as the host does when its send is admitted.
    let attempt = live_token(&rt, id);
    rt.state.viewer.dispatch(
        0.0,
        ente_feature_viewer::ViewerEvent::FetchReady {
            file_id: id,
            attempt,
            source: ente_feature_viewer::FullSource::Synthetic { seed: id as u64 },
        },
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    let decode = match open.current_slot().map(|s| &s.state) {
        Some(SlotState::Decoding { attempt, .. }) => *attempt,
        other => panic!("the slot is decoding: {other:?}"),
    };
    rt.state.pending_decodes.insert(decode);
    // A corrupt decode fails terminally without refetching: the lease delivered the
    // bytes, so a retry could not change them.
    let ticket = ViewerTicket {
        generation: 0,
        attempt: decode,
        file_id: id,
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
        panic!("viewer closed");
    };
    assert!(
        matches!(open.current_slot().map(|s| &s.state), Some(SlotState::Failed { .. })),
        "corrupt bytes fail terminally without refetching: {:?}",
        open.current_slot().map(|s| &s.state)
    );
    assert!(
        matches!(
            open.current_progress(),
            Some(ViewerProgress::Failed { retryable: false, .. })
        ),
        "no Retry for bytes that cannot decode: {:?}",
        open.current_progress()
    );
}
