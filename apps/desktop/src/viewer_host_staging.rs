//! Shared staging for viewer-host journeys: engine answers the fixture runtime cannot
//! run are staged through the host paths the wiring uses for engine replies.
use super::*;
use ente_feature_viewer::ViewerState;
use ente_sync::{Event as EngineEvent, ViewerAnswer, ViewerFailure, ViewerTicket};

/// The attempt the source is fetching `id` under, for an engine answer's ticket.
pub(crate) fn live_token(rt: &rune::Runtime<State>, id: i64) -> u64 {
    rt.state
        .viewer_source
        .fetch_attempt(id)
        .expect("the source is fetching this file")
}

pub(crate) fn current(rt: &rune::Runtime<State>) -> i64 {
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    open.current_item().id
}

/// Opens the viewer through the app path (no tile press needed for these journeys).
pub(crate) fn open_file(rt: &mut rune::Runtime<State>, id: i64) {
    rt.state.gallery.open(id);
    rt.frame(1.0);
}

/// Stages a leased-fetch failure answer for the live attempt, through the host path the
/// wiring uses for engine replies.
pub(crate) fn answer_failed(rt: &mut rune::Runtime<State>, id: i64, failure: ViewerFailure) {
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

/// Stages leased-fetch progress for the live attempt, through the host path the wiring
/// uses for engine progress events.
pub(crate) fn answer_progress(rt: &mut rune::Runtime<State>, id: i64, progress: ente_sync::FetchProgress) {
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
