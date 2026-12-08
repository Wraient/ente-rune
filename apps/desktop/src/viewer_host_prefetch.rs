//! Neighbour-prefetch host wiring (slice 3c-2b, issue #58): engine sends,
//! answers and lease pruning for window neighbours the slots admit. The current
//! photo stays in the parent, which owns the source machine; this module owns
//! the slot-attempt side. Admission stays serial through the shared reconcile
//! step, so the two lanes never run beside each other and a fast swipe's
//! preemption cancels the prefetch before the current photo's own fetch.

use std::collections::VecDeque;

use rune::Tx;

use super::{TestViewerSent, engine_generation, fetch_deadline, fetch_retryable, pump};
use crate::{State, ViewerMount};
use ente_feature_viewer::source::SourceEvent;
use ente_feature_viewer::{FullSource, ViewerEvent, ViewerState};
use ente_sync::{FetchProgress, FetchedFile, ViewerFailure, ViewerTicket};

/// The live neighbour-prefetch attempt for `file_id`, if the slots hold it: the
/// open viewer's directional window contains the file, it is not the current
/// still (the source machine owns that one), and its slot is `Fetching` under
/// exactly `attempt`. The host sends the engine fetch only for such a slot, and
/// accepts answers only for it — so a superseded admission's effect, or an
/// answer for a retired attempt, changes nothing.
pub(super) fn neighbour_fetch_attempt(s: &State, file_id: i64) -> Option<u64> {
    let ViewerState::Open(open) = s.viewer.state() else {
        return None;
    };
    if super::current_still(s.viewer.state()) == Some(file_id) || !open.window_ids().contains(&file_id) {
        return None;
    }
    open.fetching_attempt(file_id)
}

/// Sends the leased engine fetch for a live neighbour slot under the slot's own
/// attempt. A refused or engineless send fails the slot through the normal
/// retry path instead of stranding it `Fetching`.
pub(super) fn fetch_neighbour(s: &mut State, file_id: i64, attempt: u64, queue: &mut VecDeque<ViewerEvent>) {
    let _sent = TestViewerSent::Fetch { file_id, attempt };
    #[cfg(test)]
    if s.test_fetch_admitted {
        // The fixture runtime has no engine: the staged admission stands in for
        // the worker, whose answer the test stages through `answer` and whose
        // progress it stages through `progress`.
        s.test_sent_viewer.push(_sent);
        s.prefetch_in_flight = Some((file_id, attempt));
        return;
    }
    let ticket = ViewerTicket {
        generation: engine_generation(s),
        attempt,
        file_id,
    };
    let command = ente_sync::Command::Viewer(ente_sync::viewer::ViewerCommand::Fetch {
        ticket,
        deadline: fetch_deadline(),
        reservation: None,
    });
    #[cfg(test)]
    s.test_sent_viewer.push(_sent);
    if s.engine().is_none_or(|engine| engine.send(command).is_err()) {
        if s.prefetch_in_flight == Some((file_id, attempt)) {
            s.prefetch_in_flight = None;
        }
        log::warn!("viewer: engine refused a neighbour prefetch for {file_id}");
        queue.push_back(ViewerEvent::FetchFailed {
            file_id,
            attempt,
            failure: ente_feature_viewer::FetchFailure::Transient("the engine could not start the fetch".into()),
        });
    } else {
        s.prefetch_in_flight = Some((file_id, attempt));
    }
}

/// A neighbour prefetch delivery: the slot's own attempt answers it, so a
/// superseded prefetch's late success is silent. The lease keeps the path alive
/// until the slot's decode opens it; the source machine is untouched (it never
/// fetched this file). Returns whether the ticket was live.
pub(super) fn answer_neighbour_fetched(
    s: &mut State,
    now: f64,
    ticket: ViewerTicket,
    lease: FetchedFile,
    tx: &mut Tx,
) -> bool {
    if ticket.generation != engine_generation(s) || neighbour_fetch_attempt(s, ticket.file_id) != Some(ticket.attempt) {
        return false;
    }
    if s.prefetch_in_flight == Some((ticket.file_id, ticket.attempt)) {
        s.prefetch_in_flight = None;
    }
    let path = lease.path().to_path_buf();
    s.fetch_leases.insert(ticket.file_id, lease);
    pump(
        s,
        now,
        ViewerEvent::FetchReady {
            file_id: ticket.file_id,
            attempt: ticket.attempt,
            source: FullSource::Path(path),
        },
        tx,
    )
}

/// A neighbour prefetch's fetch failure reaches its slot: the live slot attempt
/// is authoritative over the host's decode records, so a fetch failure never
/// decodes. Decode failures cannot answer a fetch (the fetch backend never
/// produces them) and fall through to the decode records or silence in the
/// caller. Returns the pump result when the ticket was live.
pub(super) fn answer_neighbour_failed(
    s: &mut State,
    now: f64,
    ticket: ViewerTicket,
    failure: &ViewerFailure,
    tx: &mut Tx,
) -> Option<bool> {
    if neighbour_fetch_attempt(s, ticket.file_id) != Some(ticket.attempt) {
        return None;
    }
    if s.prefetch_in_flight == Some((ticket.file_id, ticket.attempt)) {
        s.prefetch_in_flight = None;
    }
    Some(pump(
        s,
        now,
        ViewerEvent::FetchFailed {
            file_id: ticket.file_id,
            attempt: ticket.attempt,
            failure: if fetch_retryable(failure) {
                ente_feature_viewer::FetchFailure::Transient("the download failed".into())
            } else {
                ente_feature_viewer::FetchFailure::Permanent("the file is unavailable".into())
            },
        },
        tx,
    ))
}

/// The slot attempt a neighbour's progress ticket maps into, if the ticket
/// carries the slot's live attempt. A stale ticket maps to nothing and stays
/// silent, like the current photo's mapping in the parent.
pub(super) fn neighbour_progress_attempt(s: &State, ticket: &ViewerTicket) -> Option<u64> {
    if neighbour_fetch_attempt(s, ticket.file_id) == Some(ticket.attempt) {
        Some(ticket.attempt)
    } else {
        None
    }
}

/// The download progress a neighbour ticket carries into its slot.
pub(super) fn map_progress(progress: FetchProgress) -> ente_feature_viewer::DownloadProgress {
    match progress {
        FetchProgress::Preparing => ente_feature_viewer::DownloadProgress::Preparing,
        FetchProgress::Downloading { loaded, total } => {
            ente_feature_viewer::DownloadProgress::Downloading { loaded, total }
        }
        FetchProgress::Decrypting => ente_feature_viewer::DownloadProgress::Decrypting,
    }
}

/// What arriving on a file can adopt instead of fetching it again: the
/// running neighbour fetch (keeps its progress), its in-flight decode over
/// the held delivery, or the already-ready pixels' held delivery.
enum Adoption {
    Fetch(u64),
    Decoding { attempt: u64, path: std::path::PathBuf },
    Ready { path: std::path::PathBuf },
}

fn adoption(s: &State, file_id: i64) -> Option<Adoption> {
    let ViewerState::Open(open) = s.viewer.state() else {
        return None;
    };
    if super::current_still(s.viewer.state()) != Some(file_id) {
        return None;
    }
    if let Some(attempt) = open.fetching_attempt(file_id)
        && s.prefetch_in_flight == Some((file_id, attempt))
    {
        return Some(Adoption::Fetch(attempt));
    }
    if let Some(attempt) = open.decoding_attempt(file_id) {
        return s.fetch_leases.get(&file_id).map(|lease| Adoption::Decoding {
            attempt,
            path: lease.path().to_path_buf(),
        });
    }
    if open.is_ready(file_id) {
        return s.fetch_leases.get(&file_id).map(|lease| Adoption::Ready {
            path: lease.path().to_path_buf(),
        });
    }
    None
}

/// Adopts the prefetch already running (or already delivered) for the file
/// the source machine is about to fetch fresh, instead of sending a second
/// fetch that would retire the running download and restart it from zero.
/// Returns whether the source machine adopted, so the caller sends nothing.
pub(super) fn adopt(s: &mut State, now: f64, file_id: i64, tx: &mut Tx) -> bool {
    let Some(adoption) = adoption(s, file_id) else {
        return false;
    };
    let (event, clear_record) = match adoption {
        Adoption::Fetch(attempt) => (SourceEvent::AdoptFetch { file: file_id, attempt }, true),
        Adoption::Decoding { attempt, path } => (
            SourceEvent::AdoptDelivered {
                file: file_id,
                attempt,
                path,
            },
            s.prefetch_in_flight.map(|(file, _)| file) == Some(file_id),
        ),
        Adoption::Ready { path } => {
            let counter = s.viewer.state_mut().ticket_counter();
            let attempt = *counter;
            *counter += 1;
            (
                SourceEvent::AdoptDelivered {
                    file: file_id,
                    attempt,
                    path,
                },
                false,
            )
        }
    };
    if clear_record {
        s.prefetch_in_flight = None;
    }
    super::feed(s, now, event, tx)
}

/// Releases delivered leases the viewer no longer shows. Leases stay while their
/// file is in the directional prefetch window — the current photo and its live
/// neighbours — until navigation, close or logout drops them; the Fit decode job
/// holds its own clone meanwhile. A video current keeps its neighbours'
/// prefetches; closing or hiding the viewer drops every lease, queueing each
/// delivered path for deletion and keeping the process-wide lease bound.
pub(super) fn prune_leases(s: &mut State) {
    let keep: Option<Vec<i64>> = match s.viewer_mount {
        ViewerMount::Shown { .. } => match s.viewer.state() {
            ViewerState::Open(open) => Some(open.window_ids()),
            ViewerState::Closed { .. } => None,
        },
        ViewerMount::Hidden => None,
    };
    match keep {
        Some(ids) => s.fetch_leases.retain(|file, _| ids.contains(file)),
        None => s.fetch_leases.clear(),
    }
}
