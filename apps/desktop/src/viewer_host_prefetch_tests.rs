//! Slice 3c-2b journeys (issue #58): directional neighbour prefetch through the
//! leased engine lane. The current photo still fetches through the source
//! machine; window neighbours the slots admit fetch under their slot attempt,
//! fail into the slots' bounded retry path, and retire by attempt on fast
//! swipes. Engine sends are staged where the fixture runtime has no worker
//! (`test_fetch_admitted`); the engineless refusal path pins the real send
//! attempt without one.
use super::shell_tests::{runtime, settle_gallery};
use super::viewer_host_staging_tests::{
    answer_slot_failed, answer_slot_progress, current, live_token, open_file, slot_token,
};
use super::*;
use ente_feature_viewer::source::SourcePhase;
use ente_feature_viewer::{ViewerProgress, ViewerState};
use ente_sync::ViewerFailure;
use rune::{Key, KeyEvent};

/// The settled current photo's decoded dimensions, proving its `Ready` slot.
fn open_image_dims(rt: &rune::Runtime<State>) -> Option<(u32, u32)> {
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    open.current_image_dims()
}

/// Recorded engine-fetch attempts for `file_id`, in send order.
fn sent_fetch(rt: &rune::Runtime<State>, file_id: i64) -> Vec<u64> {
    rt.state
        .test_sent_viewer
        .iter()
        .filter_map(|sent| match sent {
            viewer_host::TestViewerSent::Fetch { file_id: id, attempt } if *id == file_id => Some(*attempt),
            _ => None,
        })
        .collect()
}

fn open_engine_gallery(rt: &mut rune::Runtime<State>) {
    settle_gallery(rt);
    rt.state.gallery.model.tiles.source = ente_feature_gallery::machine::Source::Engine;
}

/// Settles `id` through the slots machine, standing in for the engine fetch and
/// decode the fixture runtime cannot run. The admission the settle triggers is
/// the test's business, so its effects are dropped: only the slot states apply.
/// `now` must be past any backoff due the test relies on re-admitting.
fn settle_slot(rt: &mut rune::Runtime<State>, id: i64, now: f64) {
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    let attempt = open
        .fetching_attempt(id)
        .unwrap_or_else(|| panic!("{id} is not fetching"));
    let fx = rt.state.viewer.dispatch(
        now,
        ente_feature_viewer::ViewerEvent::FetchReady {
            file_id: id,
            attempt,
            source: ente_feature_viewer::FullSource::Synthetic { seed: id as u64 },
        },
    );
    let decode = fx
        .iter()
        .find_map(|e| match e {
            ente_feature_viewer::ViewerEffect::DecodeFull { file_id, attempt, .. } if *file_id == id => Some(*attempt),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no decode requested for file {id}"));
    let pixels = vec![128u8; 64 * 64 * 4];
    rt.state.viewer.dispatch(
        now,
        ente_feature_viewer::ViewerEvent::Decoded {
            file_id: id,
            attempt: decode,
            result: Ok(ente_feature_viewer::DecodedImage {
                rgba: ente_media::Rgba {
                    width: 64,
                    height: 64,
                    pixels,
                },
                exif: None,
            }),
        },
    );
}

#[test]
fn neighbour_prefetch_runs_current_first_then_fails_into_a_bounded_backoff() {
    let mut rt = runtime();
    open_engine_gallery(&mut rt);
    // The fixture runtime has no engine: every leased fetch is refused, so the
    // source exhausts its bounded retries and the viewer shows its retryable
    // failure — while the neighbour waits, one request at a time, current first.
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, b) = (items[0], items[1]);
    open_file(&mut rt, a);
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(open.fetching_attempt(a).is_some(), "the current photo fetches");
    assert!(
        open.fetching_attempt(b).is_none(),
        "the neighbour waits for the current photo"
    );
    for delay in [0.5, 1.0] {
        rt.frame(delay);
        assert!(
            matches!(rt.state.viewer_source.phase(), SourcePhase::Retrying { .. }),
            "the current photo backs off: {:?}",
            rt.state.viewer_source.phase()
        );
        let ViewerState::Open(open) = rt.state.viewer.state() else {
            panic!("viewer closed");
        };
        assert!(
            open.fetching_attempt(b).is_none(),
            "no neighbour fetch runs beside the current one"
        );
    }
    // The fourth refusal exhausts the source: the current slide fails retryable
    // and only then does the neighbour fetch — and get refused the same way.
    // Leaving `Fetching` with a recorded fetch and no prune or preemption
    // behind it means the refusal failed the slot into its backoff.
    rt.frame(2.0);
    assert_eq!(
        rt.state.viewer_source.phase(),
        SourcePhase::Failed {
            file: a,
            retryable: true
        }
    );
    assert_eq!(
        sent_fetch(&rt, b).len(),
        1,
        "the neighbour fetches exactly once: {:?}",
        rt.state.test_sent_viewer
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(open.fetching_attempt(b).is_none(), "the refused neighbour backs off");
    // Past its backoff the neighbour re-admits under a fresh attempt and fails
    // again; each admission is one engine fetch, and the fifth failure is
    // terminal. Attempts strictly increase, so a late answer can never match a
    // newer admission. Frames drain every elapsed wake, so the bounded sequence
    // may complete across any number of frames.
    for _ in 0..6 {
        rt.frame(1.0);
        let ViewerState::Open(open) = rt.state.viewer.state() else {
            panic!("viewer closed");
        };
        if open.fetching_attempt(b).is_none() && open.is_settled() {
            break;
        }
    }
    let sent = sent_fetch(&rt, b);
    assert_eq!(
        sent.len(),
        5,
        "the bounded sequence fetches exactly five times: {sent:?}"
    );
    assert!(
        sent.windows(2).all(|w| w[0] < w[1]),
        "re-admissions mint fresh attempts: {sent:?}"
    );
    // Terminal now: further frames arm nothing and send nothing — idle is zero
    // work, not a re-request loop.
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(
        open.fetching_attempt(b).is_none(),
        "the exhausted neighbour stops fetching"
    );
    assert!(open.is_settled(), "a failed window settles with no armed timer");
    let sent = sent_fetch(&rt, b).len();
    rt.frame(1.0);
    rt.frame(1.0);
    assert_eq!(
        sent_fetch(&rt, b).len(),
        sent,
        "silence after exhaustion: no further fetches"
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(open.is_settled(), "still settled after idle frames");
}

#[test]
fn fast_swipe_preempts_a_neighbour_prefetch_and_stale_answers_stay_silent() {
    let mut rt = runtime();
    open_engine_gallery(&mut rt);
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, b, c, d, e) = (items[0], items[1], items[2], items[3], items[4]);
    open_file(&mut rt, a);
    settle_slot(&mut rt, a, 10.0);
    // Two fast swipes before the prefetched neighbour answers: the middle slide
    // becomes a passed-through neighbour while still fetching, so the current
    // slide's admission preempts it back into an immediately-due backoff.
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(0.1);
    assert_eq!(current(&rt), b);
    let live_b = live_token(&rt, b);
    let slot_b = slot_token(&rt, b);
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(0.1);
    assert_eq!(current(&rt), c);
    assert_eq!(
        rt.state.test_sent_viewer,
        [
            viewer_host::TestViewerSent::CancelFetch { attempt: live_b },
            viewer_host::TestViewerSent::CancelFetch { attempt: slot_b },
        ],
        "the swipe retires the source fetch and the superseded prefetch: {:?}",
        rt.state.test_sent_viewer
    );
    let live_c = live_token(&rt, c);
    // Settle the window around the current photo; the preempted neighbour was
    // re-admitted by the settles and now fetches under a fresh attempt.
    for id in [c, d, e] {
        settle_slot(&mut rt, id, 10.0);
    }
    let fresh_b = slot_token(&rt, b);
    assert!(fresh_b != slot_b, "re-admission mints a fresh attempt");
    // The re-admitted prefetch fails into its backoff, preserving its count.
    answer_slot_failed(&mut rt, b, ViewerFailure::Transient);
    // Its wake re-admits through the host, which records the staged send under
    // the slot's live attempt — a fresh one, so the retired attempt stays dead.
    rt.frame(1.0);
    let sent = sent_fetch(&rt, b);
    assert_eq!(
        sent.len(),
        1,
        "the host fetches the re-admitted neighbour once: {sent:?}"
    );
    assert_ne!(sent[0], fresh_b, "the wake re-admits under a fresh attempt");
    assert_eq!(slot_token(&rt, b), sent[0], "the live attempt answers the wake");
    // A late answer for the superseded prefetch attempt changes nothing: the
    // current fetch and the live neighbour fetch both survive it.
    let ticket = ente_sync::ViewerTicket {
        generation: 0,
        attempt: slot_b,
        file_id: b,
    };
    rt.update(|state, tx| {
        viewer_host::answer(
            state,
            0.0,
            ticket,
            ente_sync::ViewerAnswer::Failed(ViewerFailure::Transient),
            tx,
        );
    });
    rt.frame(0.1);
    assert_eq!(
        live_token(&rt, c),
        live_c,
        "the current fetch survives a stale neighbour answer"
    );
    assert_eq!(
        open_image_dims(&rt),
        Some((64, 64)),
        "the settled current photo survives a stale neighbour answer"
    );
    assert_eq!(sent_fetch(&rt, b), sent, "no re-fetch for a retired attempt");
}

#[test]
fn neighbour_download_progress_shows_on_arrival() {
    let mut rt = runtime();
    open_engine_gallery(&mut rt);
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, b) = (items[0], items[1]);
    open_file(&mut rt, a);
    settle_slot(&mut rt, a, 0.0);
    // Progress for the prefetched neighbour maps into its slot without
    // rebuilding: the current photo is already painted.
    answer_slot_progress(
        &mut rt,
        b,
        ente_sync::FetchProgress::Downloading {
            loaded: 420_000,
            total: Some(1_000_000),
        },
    );
    // Arriving on the slide shows the prefetched progress instead of restarting
    // at preparing.
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(0.1);
    assert_eq!(current(&rt), b);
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
        "the prefetched progress is visible on arrival: {:?}",
        open.current_progress()
    );
}

#[test]
fn settled_prefetch_window_requests_no_further_work() {
    let mut rt = runtime();
    open_engine_gallery(&mut rt);
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (b, c, d, a) = (items[1], items[2], items[3], items[0]);
    open_file(&mut rt, b);
    // Settle the whole directional window (current, two ahead, one behind).
    for id in [b, c, d, a] {
        settle_slot(&mut rt, id, 0.0);
    }
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(open.is_settled(), "a painted window settles with no armed timer");
    // Idle frames run no host work: no fetch, no cancel, no timer.
    rt.frame(1.0);
    rt.frame(1.0);
    rt.frame(1.0);
    assert!(
        rt.state.test_sent_viewer.is_empty(),
        "idle sends nothing: {:?}",
        rt.state.test_sent_viewer
    );
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    assert!(open.is_settled(), "still settled after idle frames");
    assert!(
        open.current_progress().is_none(),
        "a painted current photo shows no progress"
    );
    assert_eq!(current(&rt), b);
}

#[test]
fn arriving_on_a_fetching_neighbour_fetches_afresh() {
    let mut rt = runtime();
    open_engine_gallery(&mut rt);
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, b) = (items[0], items[1]);
    open_file(&mut rt, a);
    settle_slot(&mut rt, a, 0.0);
    // Fail the neighbour into backoff; the next neighbour auto-admits beside
    // it, so fail that one too — then the wake re-admits the first neighbour
    // through the host, the send the engine would run for real.
    let c = items[2];
    let behind = *items.last().expect("fixture items");
    answer_slot_failed(&mut rt, b, ViewerFailure::Transient);
    answer_slot_failed(&mut rt, c, ViewerFailure::Transient);
    answer_slot_failed(&mut rt, behind, ViewerFailure::Transient);
    rt.frame(1.0);
    let sent = slot_token(&rt, b);
    assert_eq!(sent_fetch(&rt, b), [sent], "the re-admitted neighbour fetches once");
    answer_slot_progress(
        &mut rt,
        b,
        ente_sync::FetchProgress::Downloading {
            loaded: 420_000,
            total: Some(1_000_000),
        },
    );
    // Arriving on the neighbour fetches afresh under a new attempt (the
    // runner retires the prefetch job); the slot's prefetched progress is
    // untouched and stays the current slide's progress.
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(0.1);
    assert_eq!(current(&rt), b);
    assert_ne!(
        live_token(&rt, b),
        slot_token(&rt, b),
        "arrival mints a fresh fetch attempt instead of adopting the prefetch"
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
        "the prefetched progress survives arrival: {:?}",
        open.current_progress()
    );
}

#[test]
fn a_prefetch_failure_drained_on_arrival_still_finishes_via_a_fresh_fetch() {
    let mut rt = runtime();
    open_engine_gallery(&mut rt);
    rt.state.test_fetch_admitted = true;
    let items: Vec<i64> = rt.state.gallery.model.items.iter().map(|item| item.id).collect();
    let (a, b) = (items[0], items[1]);
    open_file(&mut rt, a);
    settle_slot(&mut rt, a, 0.0);
    let c = items[2];
    let behind = *items.last().expect("fixture items");
    answer_slot_failed(&mut rt, b, ViewerFailure::Transient);
    answer_slot_failed(&mut rt, c, ViewerFailure::Transient);
    answer_slot_failed(&mut rt, behind, ViewerFailure::Transient);
    rt.frame(1.0);
    let prefetch_attempt = slot_token(&rt, b);
    assert_eq!(sent_fetch(&rt, b), [prefetch_attempt]);
    // Navigate by direct dispatch: the viewer is on B but the source machine
    // has not been fed yet (the poll feeds it last). Drain B's prefetch
    // failure in exactly that gap, as an engine answer arriving in the same
    // frame would.
    rt.state.viewer.dispatch(0.0, ente_feature_viewer::ViewerEvent::Next);
    assert_eq!(current(&rt), b);
    answer_slot_failed(&mut rt, b, ViewerFailure::Transient);
    // The poll now feeds Current(B): it must fetch afresh and finish (or fail
    // with Retry), never adopt the already-finished prefetch and wait forever.
    rt.frame(0.1);
    assert!(
        matches!(
            rt.state.viewer_source.phase(),
            SourcePhase::Fetching { file, .. } if file == b
        ),
        "a fresh fetch runs for the arrived neighbour: {:?}",
        rt.state.viewer_source.phase()
    );
    assert_ne!(
        live_token(&rt, b),
        prefetch_attempt,
        "the fresh fetch mints a new attempt; the finished prefetch is not adopted"
    );
}
