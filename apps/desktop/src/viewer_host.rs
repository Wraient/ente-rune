//! Viewer host (slice 3c-2a): opens the viewer from a gallery tile, runs its close and timer
//! effects, and feeds the Fit host the current photo through the feature's source machine.
//! The viewer covers the still-mounted gallery, as `FileListWithViewer.tsx:169-174,218-262`
//! (ente 82415edd) mounts the list under it, so the grid's scroll position survives; closing
//! returns focus to the opened tile (`photoswipe-core.ts:196,261-265`). Gallery timeline changes
//! forward as `TimelineUpdated` (`photoswipe-core.ts:365-386`, `FileViewer.tsx:1426-1430`), and a
//! refused or failed fetch backs off and ends in the viewer's retryable "Couldn't download"
//! state (corrupt bytes end it terminally instead).
//!
//! The current photo fetches through the leased `ViewerCommand::Fetch` path the design
//! specifies (`docs/design/viewer-runner.md`): one attempt-tagged fetch per effect, a
//! plaintext-slot reservation admitted with the send, and a lease that keeps the
//! delivered file alive until its decode has opened it — rapid back-and-forth navigation
//! cannot delete a delivered path before decode. The fetch's attempt-tagged fence sits
//! far beyond any realistic transfer (see `FETCH_DEADLINE`): Electron awaits the
//! download fetch with no timeout at all (`download-core.ts:248,297` at 82415ed), and a
//! fixed bound a real photo can hit would fail large photos on slow links, while a
//! wedged fetch still terminates first in the transport's own connect (15 s) and
//! per-read (30 s) timeouts (`vendor/ente/core/src/http.rs`). The fence still retires
//! the fetch when superseded or closed, so nothing runs past its need. The
//! bounded retry, terminal failures and attempt-token fencing 3c-1 established are
//! unchanged; a retired answer is silent, so an A→B→A return cannot take the first
//! request's answer for its own.
//!
//! Download progress mirrors the official download-progress UI
//! (`web/packages/gallery/components/viewer/download-progress.ts:4-16` at 82415edd:
//! preparing → byte progress → decrypting). Engine progress is coalesced per ticket and the
//! slots machine rebuilds only when the visible progress changes, so idle stays zero frames.
//!
//! Neighbour prefetch (slice 3c-2b, issue #58) lives in [`prefetch`]: window
//! neighbours the slots admit fetch through the leased lane under the slot's own
//! attempt, current first and serially with the source machine's fetch.

#[path = "viewer_host_prefetch.rs"]
mod prefetch;

use std::collections::VecDeque;
use std::time::Duration;

use ente_feature_viewer::source::{self, SourceEffect, SourceEvent, SourcePhase};
use ente_feature_viewer::{FileKind, FullSource, Source, ViewerEffect, ViewerEvent, ViewerItem, ViewerState, Viewport};
use ente_sync::{FetchProgress, ViewerAnswer, ViewerFailure, ViewerTicket};
use rune::Tx;

use crate::{State, ViewerMount};

/// How far out a leased fetch's attempt-tagged fence sits: far beyond any realistic
/// transfer (the 129 MiB lane cap at a 50 kbps trickle takes ~6 h), so the deadline never
/// decides a download in practice — while keeping the absolute, attempt-tagged fence
/// the runner requires (checklist #39: a wedged fence still expires to a tagged error,
/// but the transport's own timeouts end a wedged fetch first). Supersede and close
/// retire the fence outright.
const FETCH_DEADLINE: Duration = Duration::from_secs(24 * 3600);
/// The fence deadline for a leased current-photo fetch. A pure function of the clock so
/// journeys pin the never-binding-in-practice decision directly.
pub(crate) fn fetch_deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + FETCH_DEADLINE
}
/// Absolute decode deadline for the slots-owned detail decode, covering lane queueing
/// behind the single decode permit and the undrained handoff.
const DECODE_DEADLINE_SECS: u64 = 60;

/// One armed timer. The viewer uses it for fullscreen auto-hide and retry backoff; the source
/// machine arms the same type for its refusal backoff. `CancelWake` drops only its own token.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ViewerTimer {
    #[default]
    Idle,
    Armed {
        timer: u64,
        deadline: f64,
    },
}

/// One poll's viewer work. Returns whether visible state changed.
pub(crate) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(id) = s.gallery.take_opened() {
        changed |= open(s, id, now, tx);
    }
    changed |= forward_timeline(s, now, tx);
    let fx = s.viewer.take_host_effects();
    changed |= run(s, fx, now, tx);
    if let ViewerTimer::Armed { timer, deadline } = s.viewer_timer
        && now >= deadline
    {
        s.viewer_timer = ViewerTimer::Idle;
        let fx = s.viewer.dispatch(now, ViewerEvent::Wake { timer });
        changed |= run(s, fx, now, tx);
    }
    if let ViewerTimer::Armed { timer, deadline } = s.source_timer
        && now >= deadline
    {
        s.source_timer = ViewerTimer::Idle;
        changed |= feed(s, now, SourceEvent::Wake { attempt: timer }, tx);
    }
    // Logout or a lost session closes the viewer; its runner settles like any other close.
    if matches!(s.viewer_mount, ViewerMount::Shown { .. })
        && !matches!(s.auth.auth(), ente_feature_auth::AuthState::SignedIn(_))
    {
        let fx = s.viewer.dispatch(now, ViewerEvent::SignedOut);
        changed |= run(s, fx, now, tx);
    }
    // Scenes mount fixture viewers without a tile and draw their own Fit state.
    let current = match s.viewer_mount {
        ViewerMount::Shown { opener: Some(_) } => current_still(s.viewer.state()),
        ViewerMount::Shown { opener: None } | ViewerMount::Hidden => None,
    };
    changed |= feed(s, now, SourceEvent::Current(current), tx);
    // Leases the viewer no longer shows are released: their last drop queues the delivered
    // path for deletion, keeping the process-wide lease bound for live work.
    prefetch::prune_leases(s);
    changed
}

/// An engine answer for a leased viewer fetch (`ente_sync::Event::Viewer`): the
/// current photo's (fenced by the source machine's attempt) or a prefetched
/// neighbour's (fenced by the slot's own attempt). A retired answer (`None`) is
/// silent: supersede, close and logout retire the fence, and a late answer must
/// not fail the live attempt.
pub(crate) fn answer(s: &mut State, now: f64, ticket: ViewerTicket, answer: ViewerAnswer, tx: &mut Tx) -> bool {
    match answer {
        ViewerAnswer::Fetched(lease) => {
            // Only the current slide and the live prefetch window show a delivery:
            // a superseded request's slot is gone and its event must change nothing.
            if current_still(s.viewer.state()) == Some(ticket.file_id) {
                if ticket.generation != engine_generation(s) {
                    return false;
                }
                // Only the source machine's live attempt installs its lease: an older
                // request's late success (a return after a detour) must not publish a
                // superseded path nor drive the current slot's decode.
                if s.viewer_source.fetch_attempt(ticket.file_id) != Some(ticket.attempt) {
                    return false;
                }
                let path = lease.path().to_path_buf();
                s.fetch_leases.insert(ticket.file_id, lease);
                let mut changed = feed(
                    s,
                    now,
                    SourceEvent::Ready {
                        file: ticket.file_id,
                        attempt: ticket.attempt,
                        path: path.clone(),
                    },
                    tx,
                );
                // Mirror the delivery into the slots machine: its Fetching slot becomes
                // the decoding owner, and the decode carries the Ready slot's natural
                // dimensions for zoom. The slot's own attempt answers it, fenced like
                // every other async completion.
                let slot = match s.viewer.state() {
                    ViewerState::Open(open) => open.current_slot().and_then(|slot| match &slot.state {
                        ente_feature_viewer::SlotState::Fetching { attempt, .. } if slot.file_id == ticket.file_id => {
                            Some(*attempt)
                        }
                        _ => None,
                    }),
                    ViewerState::Closed { .. } => None,
                };
                if let Some(attempt) = slot {
                    changed |= pump(
                        s,
                        now,
                        ViewerEvent::FetchReady {
                            file_id: ticket.file_id,
                            attempt,
                            source: FullSource::Path(path),
                        },
                        tx,
                    );
                }
                changed
            } else {
                prefetch::answer_neighbour_fetched(s, now, ticket, lease, tx)
            }
        }
        ViewerAnswer::Failed(failure) => {
            // Every ticket draws on the viewer's one counter, so an attempt
            // names at most one live fetch or decode. A live fetch failure
            // must reach the source machine first,
            // or the photo sits on "Preparing download" with no retry; anything
            // else that is not an outstanding decode answers a retired attempt
            // and stays silent. Decode and decoder failures can only answer a
            // decode — the fetch backend never produces them — so they never
            // take the source path.
            let from_decode = matches!(failure, ViewerFailure::Decode(_) | ViewerFailure::Decoder(_));
            if !from_decode && s.viewer_source.fetch_attempt(ticket.file_id) == Some(ticket.attempt) {
                return feed(
                    s,
                    now,
                    SourceEvent::Failed {
                        file: ticket.file_id,
                        attempt: ticket.attempt,
                        retryable: fetch_retryable(&failure),
                    },
                    tx,
                );
            }
            // A neighbour prefetch's fetch failure reaches its slot (live attempt
            // authoritative); decode failures fall through to the decode records
            // or silence below.
            if !from_decode && let Some(changed) = prefetch::answer_neighbour_failed(s, now, ticket, &failure, tx) {
                return changed;
            }
            if s.pending_decodes.remove(&(ticket.file_id, ticket.attempt)) {
                return pump(
                    s,
                    now,
                    ViewerEvent::Decoded {
                        file_id: ticket.file_id,
                        attempt: ticket.attempt,
                        result: Err(decode_failure(&failure)),
                    },
                    tx,
                );
            }
            false
        }
        ViewerAnswer::Decoded(image) => {
            s.pending_decodes.remove(&(ticket.file_id, ticket.attempt));
            // The Ready slot carries the image's natural dimensions, so zoom, pan
            // and the zoom control work for grid-opened stills.
            let rgba = image.into_rgba();
            pump(
                s,
                now,
                ViewerEvent::Decoded {
                    file_id: ticket.file_id,
                    attempt: ticket.attempt,
                    result: Ok(ente_feature_viewer::DecodedImage { rgba, exif: None }),
                },
                tx,
            )
        }
    }
}

/// Download progress for a leased fetch (`ente_sync::Event::ViewerProgress`,
/// coalesced per ticket by the engine queue). The current photo's ticket answers
/// the source machine's live fetch; a neighbour's ticket carries the slot's own
/// attempt. Either is mirrored into the slot admission opened under its own
/// attempt. Every ticket draws on the one counter, so a ticket matches at
/// most one live fetch. Only changed visible progress rebuilds.
pub(crate) fn progress(s: &mut State, now: f64, ticket: ViewerTicket, progress: FetchProgress, tx: &mut Tx) -> bool {
    // The current photo's ticket carries the source machine's attempt; a
    // neighbour prefetch's ticket carries the slot's own attempt. Either way a
    // stale ticket (any other attempt) maps to nothing and stays silent.
    let slot_attempt = if s.viewer_source.fetch_attempt(ticket.file_id) == Some(ticket.attempt) {
        match s.viewer.state() {
            ViewerState::Open(open) => open.current_slot().and_then(|slot| match &slot.state {
                ente_feature_viewer::SlotState::Fetching { attempt, .. } if slot.file_id == ticket.file_id => {
                    Some(*attempt)
                }
                _ => None,
            }),
            ViewerState::Closed { .. } => None,
        }
    } else {
        prefetch::neighbour_progress_attempt(s, &ticket)
    };
    let Some(attempt) = slot_attempt else {
        return false;
    };
    pump(
        s,
        now,
        ViewerEvent::FetchProgress {
            file_id: ticket.file_id,
            attempt,
            progress: prefetch::map_progress(progress),
        },
        tx,
    )
}

/// Whether retrying an admitted fetch could succeed. Content the same bytes would fail
/// identically on is terminal; transport cuts, local writes and store errors stay
/// retryable with bounded retries (#131: a temporary full scratch volume does not make
/// downloaded bytes corrupt). Decode failures cannot answer a fetch; they stay
/// retryable defensively instead of stranding the slot.
fn fetch_retryable(failure: &ViewerFailure) -> bool {
    match failure {
        ViewerFailure::Transient | ViewerFailure::Unavailable | ViewerFailure::Deadline => true,
        ViewerFailure::Permanent => false,
        ViewerFailure::Decode(_) | ViewerFailure::Decoder(_) => true,
    }
}

/// Classify a leased-decode failure for the slots machine: oversize and corrupt content
/// are terminal, saturation and worker failures retry bounded (the runner counts every
/// expiry toward the cap, so no failure input loops forever).
fn decode_failure(failure: &ViewerFailure) -> ente_feature_viewer::DecodeFailure {
    match failure {
        ViewerFailure::Decode(error) => match error {
            ente_media::full::FullError::Decode(ente_media::DecodeError::TooLarge) => {
                ente_feature_viewer::DecodeFailure::TooLarge
            }
            ente_media::full::FullError::Decode(ente_media::DecodeError::Malformed(message)) => {
                ente_feature_viewer::DecodeFailure::Malformed(message.clone())
            }
            ente_media::full::FullError::Io(_) | ente_media::full::FullError::Worker => {
                ente_feature_viewer::DecodeFailure::Rejected("the file could not be decoded".into())
            }
        },
        ViewerFailure::Decoder(_) | ViewerFailure::Transient | ViewerFailure::Unavailable => {
            ente_feature_viewer::DecodeFailure::Rejected("the decoder could not run".into())
        }
        ViewerFailure::Deadline => ente_feature_viewer::DecodeFailure::Rejected("the decode timed out".into()),
        ViewerFailure::Permanent => {
            ente_feature_viewer::DecodeFailure::Malformed("the full file could not be decoded".into())
        }
    }
}

/// Opens the viewer on `id` over the gallery's current list (`handleThumbnailClick`).
fn open(s: &mut State, id: i64, now: f64, tx: &mut Tx) -> bool {
    let Some(index) = s.gallery.model.items.iter().position(|item| item.id == id) else {
        return false;
    };
    let items = viewer_items(&s.gallery);
    let source = match s.gallery.model.source() {
        ente_feature_gallery::machine::Source::Fixture => Source::Fixture,
        ente_feature_gallery::machine::Source::Engine => Source::Engine,
    };
    // The first layout reports the real size (`Resized`); the window sync machine converges.
    let (width, height) = ente_ui::tokens::space::WINDOW;
    let fx = s.viewer.dispatch(
        now,
        ViewerEvent::Open {
            source,
            items,
            index,
            viewport: Viewport::new(width, height),
            fullscreen: false,
        },
    );
    if !s.viewer.state().is_open() {
        return false;
    }
    s.viewer_mount = ViewerMount::Shown { opener: Some(id) };
    s.viewer.set_return_focus(ente_feature_gallery::view::tile_key(id));
    run(s, fx, now, tx);
    tx.focus("viewer", false);
    true
}

/// Forwards a changed gallery list to the open viewer: `photoswipe-core.ts:365-386` remaps by
/// id and clamps when the current file is gone, while `FileViewer.tsx:1426-1430` closes the
/// viewer on an empty list.
fn forward_timeline(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if !matches!(s.viewer_mount, ViewerMount::Shown { opener: Some(_) }) {
        return false;
    }
    let shown = s.viewer.state().items();
    let unchanged = s.gallery.model.items.len() == shown.len()
        && s.gallery
            .model
            .items
            .iter()
            .zip(shown)
            .all(|(item, viewer)| item.id == viewer.id && viewer_kind(item.kind) == viewer.kind);
    if unchanged {
        return false;
    }
    let items = viewer_items(&s.gallery);
    let fx = s.viewer.dispatch(
        now,
        ViewerEvent::TimelineUpdated {
            items,
            clear_failed: false,
        },
    );
    run(s, fx, now, tx)
}

fn viewer_items(gallery: &ente_feature_gallery::Gallery) -> Vec<ViewerItem> {
    let tiles = &gallery.model.tiles;
    gallery
        .model
        .items
        .iter()
        .map(|item| ViewerItem {
            id: item.id,
            title: String::new(),
            creation_time: item.creation_time,
            kind: viewer_kind(item.kind),
            width: None,
            height: None,
            size_bytes: None,
            // Only thumbnails the gallery already holds within its budget; the viewer shares them.
            thumb: tiles
                .get(&item.id)
                .filter(|tile| matches!(tile.state, ente_feature_gallery::tiles::TileState::Ready { .. }))
                .map(|tile| tile.pixels.clone()),
        })
        .collect()
}

const fn viewer_kind(kind: ente_feature_gallery::FileKind) -> FileKind {
    match kind {
        ente_feature_gallery::FileKind::Image => FileKind::Image,
        ente_feature_gallery::FileKind::Video => FileKind::Video,
        ente_feature_gallery::FileKind::LivePhoto => FileKind::LivePhoto,
        ente_feature_gallery::FileKind::Unknown => FileKind::Unknown,
    }
}

/// Dispatches one viewer event and runs the effects it produces. Effect handling can
/// queue follow-up events (a refused send fails its slot through the normal path), so
/// the host drains until quiescent; every step is bounded (refusals back off silently).
fn pump(s: &mut State, now: f64, event: ViewerEvent, tx: &mut Tx) -> bool {
    let mut queue = VecDeque::from([event]);
    let mut changed = false;
    while let Some(event) = queue.pop_front() {
        for effect in s.viewer.dispatch(now, event) {
            changed |= run_effect(s, now, effect, &mut queue, tx);
        }
    }
    changed
}

/// Runs the effects this slice owns: the source machine owns the refusal, and the
/// slots-owned detail decode runs through the leased viewer runner.
fn run(s: &mut State, fx: Vec<ViewerEffect>, now: f64, tx: &mut Tx) -> bool {
    let mut queue = VecDeque::new();
    let mut changed = false;
    for effect in fx {
        changed |= run_effect(s, now, effect, &mut queue, tx);
    }
    while let Some(event) = queue.pop_front() {
        for effect in s.viewer.dispatch(now, event) {
            changed |= run_effect(s, now, effect, &mut queue, tx);
        }
    }
    changed
}

/// Runs one viewer effect. Effect-produced follow-up events go through `queue`,
/// so a send refusal fails the slot that issued it instead of stranding it.
fn run_effect(s: &mut State, now: f64, effect: ViewerEffect, queue: &mut VecDeque<ViewerEvent>, tx: &mut Tx) -> bool {
    let mut changed = false;
    match effect {
        // The view returns focus to the opener; a scene's viewer has no tile to return to
        // and keeps its closed placeholder.
        ViewerEffect::Closed { .. } => {
            if let ViewerMount::Shown { opener: Some(_) } = s.viewer_mount {
                s.viewer_mount = ViewerMount::Hidden;
                changed = true;
            }
            // A host-driven close (logout, emptied timeline) must not leave a stale opener.
            s.viewer.clear_return_focus();
            // Retire any decode still owned under a superseded number, and retire
            // the runner's fetch and decode jobs outright: without an explicit
            // close the download keeps running with plaintext until its fence.
            s.pending_decodes.clear();
            s.prefetch_in_flight = None;
            send_viewer_command(s, ente_sync::viewer::ViewerCommand::Close, TestViewerSent::Close);
        }
        ViewerEffect::WakeAt { deadline, timer } => {
            s.viewer_timer = ViewerTimer::Armed { timer, deadline };
            tx.wake_after(Duration::from_secs_f64((deadline - now).max(0.0)));
        }
        ViewerEffect::CancelWake { timer } => {
            if matches!(s.viewer_timer, ViewerTimer::Armed { timer: armed, .. } if armed == timer) {
                s.viewer_timer = ViewerTimer::Idle;
            }
        }
        ViewerEffect::SetFullscreen(fullscreen) => tx.set_full_screen(fullscreen),
        ViewerEffect::Rebuild => changed = true,
        // Retry resets the failed slot and re-admits; the source machine owns the refusal.
        ViewerEffect::FetchFullFile { file_id, attempt } => {
            if matches!(s.viewer_source.phase(), SourcePhase::Failed { file, .. } if file == file_id) {
                changed |= feed(s, now, SourceEvent::Retry { file: file_id }, tx);
            } else if let Some(path) = s.viewer_source.delivered(file_id) {
                // The source already holds this file: the slots re-admitted it after
                // a retryable decode failure, so decode the delivered bytes again
                // instead of refetching. A fetch in flight or on backoff owns the
                // next answer, so nothing re-dispatches outside a delivery.
                changed |= pump(
                    s,
                    now,
                    ViewerEvent::FetchReady {
                        file_id,
                        attempt,
                        source: FullSource::Path(path),
                    },
                    tx,
                );
            } else if prefetch::neighbour_fetch_attempt(s, file_id) == Some(attempt) {
                // Neighbour prefetch (slice 3c-2b, issue #58): the source machine
                // owns the current file only; a window neighbour the slots
                // admitted fetches here through the leased engine lane under the
                // slot's own attempt.
                prefetch::fetch_neighbour(s, file_id, attempt, queue);
            }
        }
        // A navigation or close supersedes the in-flight fetch: retire the live
        // attempt for this file in the runner, so the download stops instead of
        // running to its fence with plaintext. The source machine owns the
        // current file's fetch (fenced by its own attempt); a prefetched
        // neighbour's fetch runs under the slot's attempt instead. Both cancels
        // go out when they differ: the runner retires only the attempt it
        // holds, so a stale effect never kills a re-admitted fetch, while a
        // superseded prefetch with no follow-up fetch (swiping onto a video,
        // or a slot pruned by navigation) still stops promptly instead of
        // orphaning to its fence. Neither consumes a retry.
        ViewerEffect::CancelFullFile { file_id, attempt } => {
            if s.prefetch_in_flight == Some((file_id, attempt)) {
                s.prefetch_in_flight = None;
            }
            let source_attempt = s.viewer_source.fetch_attempt(file_id);
            if let Some(source_attempt) = source_attempt {
                send_viewer_command(
                    s,
                    ente_sync::viewer::ViewerCommand::CancelFetch {
                        attempt: source_attempt,
                    },
                    TestViewerSent::CancelFetch {
                        attempt: source_attempt,
                    },
                );
            }
            if Some(attempt) != source_attempt {
                send_viewer_command(
                    s,
                    ente_sync::viewer::ViewerCommand::CancelFetch { attempt },
                    TestViewerSent::CancelFetch { attempt },
                );
            }
        }
        ViewerEffect::DecodeFull {
            file_id,
            attempt,
            max_bytes,
            source,
        } => {
            let lease = match &source {
                FullSource::Path(_) => s.fetch_leases.get(&file_id).cloned(),
                FullSource::Synthetic { .. } => None,
            };
            if matches!(source, FullSource::Path(_)) && lease.is_none() {
                // The delivery the decode belongs to is gone (close won the race
                // with the poll): fail retryably so the slot backs off and a live
                // re-admission refetches, instead of stranding it Decoding.
                #[cfg(test)]
                if s.test_fetch_admitted {
                    // The fixture runtime has no engine and no lease registry: the
                    // staged admission stands in for the worker, whose answer the
                    // test stages through `answer` or the viewer dispatch.
                    return false;
                }
                queue.push_back(ViewerEvent::Decoded {
                    file_id,
                    attempt,
                    result: Err(ente_feature_viewer::DecodeFailure::Rejected(
                        "the fetched file is no longer held".into(),
                    )),
                });
                return false;
            }
            let decode = match (source, lease) {
                (FullSource::Path(_), Some(lease)) => ente_sync::viewer::DecodeSource::Fetched(lease),
                (FullSource::Path(_), None) => {
                    // Unreachable: the missing-lease arm above returned already.
                    return false;
                }
                (FullSource::Synthetic { seed }, _) => ente_sync::viewer::DecodeSource::Synthetic { seed },
            };
            // The runner retains the fetched lease through worker exit: the file
            // cannot be deleted while this decode still needs it. The attempt is
            // fenced as a decode, so its failure decodes instead of refetching.
            let ticket = ViewerTicket {
                generation: engine_generation(s),
                attempt,
                file_id,
            };
            let command = ente_sync::Command::Viewer(ente_sync::viewer::ViewerCommand::Decode {
                ticket,
                deadline: tokio::time::Instant::now() + Duration::from_secs(DECODE_DEADLINE_SECS),
                max_bytes,
                source: decode,
            });
            if s.engine().is_none_or(|engine| engine.send(command).is_err()) {
                #[cfg(test)]
                if s.test_fetch_admitted {
                    // The fixture runtime has no engine: the staged admission
                    // stands in for the worker, whose answer the test stages
                    // through `answer` (failures) or the viewer dispatch.
                    return false;
                }
                log::warn!("viewer: engine refused a leased decode for {file_id}");
                queue.push_back(ViewerEvent::Decoded {
                    file_id,
                    attempt,
                    result: Err(ente_feature_viewer::DecodeFailure::Rejected(
                        "the engine could not start the decode".into(),
                    )),
                });
            } else {
                // A new decode for this file supersedes the previous one: the runner
                // retires the old job without an answer, so its record would linger
                // and widen the collision surface for later fetch failures.
                s.pending_decodes.retain(|&(file, _)| file != file_id);
                s.pending_decodes.insert((file_id, attempt));
            }
        }
        // Decode generations stay slot-local: the floor only retires the host's
        // own records; a retired decode's answer just matches no live slot.
        // Every ticket shares the one counter, so forwarding the floor would
        // be safe now — but the runner already retires the prior decode job
        // when a new decode arrives, and closing retires runner work through
        // `Closed` below, so the extra command buys nothing.
        ViewerEffect::DecodeGeneration(generation) => {
            s.pending_decodes.retain(|&(_, attempt)| attempt >= generation);
        }
        ViewerEffect::PaintFull { .. } | ViewerEffect::Resample { .. } => {}
    }
    changed
}

/// Sends a viewer command that carries no fetch or decode answer: cancels and closes
/// never refuse-fail a slot, so a refused send only logs. Tests record the intent.
fn send_viewer_command(s: &mut State, command: ente_sync::viewer::ViewerCommand, _sent: TestViewerSent) {
    #[cfg(test)]
    s.test_sent_viewer.push(_sent);
    if let Some(engine) = s.engine()
        && let Err(refused) = engine.send(ente_sync::Command::Viewer(command))
    {
        log::warn!("viewer: engine refused a viewer command ({:?})", refused.reason);
    }
}

/// The open viewer's current file when the Fit path draws it (still images, PLAN D8).
fn current_still(state: &ViewerState) -> Option<i64> {
    match state {
        ViewerState::Open(open) if open.current_item().kind == FileKind::Image => Some(open.current_item().id),
        ViewerState::Open(_) | ViewerState::Closed { .. } => None,
    }
}

/// The engine's worker generation for attempt-tagged viewer tickets. Zero without an
/// engine: every ticket is then stale by construction and the runner refuses it, so the
/// slot fails retryably instead of hanging.
fn engine_generation(s: &State) -> u64 {
    s.engine().map(ente_sync::EngineHandle::worker_generation).unwrap_or(0)
}

/// Test-only record of viewer commands the host sent (fetches, cancels and closes),
/// so journeys pin the retirement wiring without a real worker. Only constructed under
/// `cfg(test)`; the non-test build just drops the intent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TestViewerSent {
    Fetch { file_id: i64, attempt: u64 },
    CancelFetch { attempt: u64 },
    Close,
}

fn feed(s: &mut State, now: f64, event: SourceEvent, tx: &mut Tx) -> bool {
    // A fetch the source abandons without an answer (leaving for a file the Fit
    // path cannot draw, with the viewer still open) has no replacement fetch to
    // retire it in the runner, unlike navigation between stills. Remember its
    // attempt so the tail below retires it; an answered or replaced fetch moves
    // on first and the runner's attempt match keeps a superseding fetch safe.
    let retired = match s.viewer_source.phase() {
        SourcePhase::Fetching { attempt, .. } => Some(attempt),
        _ => None,
    };
    let mut queue = VecDeque::from([event]);
    let mut changed = false;
    while let Some(event) = queue.pop_front() {
        // One ticket counter for every fetch the host sends: the viewer's own,
        // lent in for this step, so current-photo fetches share the slots'
        // strictly increasing space and the runner's fetch admission can
        // never reject a legitimate ticket as stale.
        let fx = {
            let counter = s.viewer.state_mut().ticket_counter();
            source::step(&mut s.viewer_source, counter, now, event)
        };
        for effect in fx {
            match effect {
                SourceEffect::Fetch { file, attempt } => {
                    // Arriving on a prefetched neighbour adopts the running
                    // fetch (or its held delivery) instead of sending this
                    // fresh fetch, which would retire the download in the
                    // runner and restart it from zero, progress lost.
                    if s.gallery.model.source() == ente_feature_gallery::machine::Source::Engine
                        && prefetch::adopt(s, now, file, tx)
                    {
                        continue;
                    }
                    match (s.gallery.model.source(), s.engine()) {
                        // Fixture libraries have no files: every still image shows the Fit fixture.
                        (ente_feature_gallery::machine::Source::Fixture, _) => queue.push_back(SourceEvent::Ready {
                            file,
                            attempt,
                            path: ente_feature_viewer::fixture::FIT_FIXTURE.into(),
                        }),
                        (ente_feature_gallery::machine::Source::Engine, Some(engine)) => {
                            // The leased engine fetch: attempt-tagged, with the engine's
                            // plaintext-slot reservation. No absolute bound (see
                            // `FETCH_DEADLINE`); a refusal fails the attempt through the
                            // normal path, so the bounded retry backs off.
                            let ticket = ViewerTicket {
                                generation: engine.worker_generation(),
                                attempt,
                                file_id: file,
                            };
                            let command = ente_sync::Command::Viewer(ente_sync::viewer::ViewerCommand::Fetch {
                                ticket,
                                deadline: fetch_deadline(),
                                reservation: None,
                            });
                            if let Err(refused) = engine.send(command) {
                                log::warn!("viewer: engine refused a leased fetch ({:?})", refused.reason);
                                queue.push_back(SourceEvent::Refused { file, attempt });
                            } else {
                                // The runner's fetch slot now holds this ticket;
                                // any recorded neighbour prefetch is superseded.
                                s.prefetch_in_flight = None;
                            }
                        }
                        (ente_feature_gallery::machine::Source::Engine, None) => {
                            #[cfg(test)]
                            if s.test_fetch_admitted {
                                // The journey staged an admitted fetch; its engine answer arrives
                                // through `answer` and its progress through `progress`.
                                continue;
                            }
                            log::warn!("viewer: no engine for a leased fetch");
                            queue.push_back(SourceEvent::Refused { file, attempt });
                        }
                    }
                }
                SourceEffect::Show(path) => {
                    // The delivered lease keeps this path alive until the Fit decode job
                    // opens it: the job holds its own clone, so a superseding fetch that
                    // drops the table entry cannot delete it first.
                    let keepalive = current_still(s.viewer.state())
                        .and_then(|file| s.fetch_leases.get(&file))
                        .map(|lease| std::sync::Arc::new(lease.clone()) as ente_feature_viewer::fit::Keepalive);
                    match keepalive {
                        Some(keepalive) => s.fit.borrow_mut().show_leased(path, keepalive),
                        None => s.fit.borrow_mut().show(path),
                    }
                    changed = true;
                }
                SourceEffect::Close => {
                    s.fit.borrow_mut().close();
                    changed = true;
                }
                SourceEffect::WakeAt { deadline, attempt } => {
                    s.source_timer = ViewerTimer::Armed {
                        timer: attempt,
                        deadline,
                    };
                    tx.wake_after(Duration::from_secs_f64((deadline - now).max(0.0)));
                }
                SourceEffect::CancelWake { attempt } => {
                    if matches!(s.source_timer, ViewerTimer::Armed { timer: armed, .. } if armed == attempt) {
                        s.source_timer = ViewerTimer::Idle;
                    }
                }
                SourceEffect::Failed { file, retryable } => {
                    let fx = s.viewer.dispatch(
                        now,
                        ViewerEvent::SourceFailed {
                            file_id: file,
                            retryable,
                        },
                    );
                    changed |= run(s, fx, now, tx);
                }
            }
        }
    }
    // Retire an abandoned fetch while the viewer stays open: the source left its
    // live fetch for Idle with no replacement, so nothing else retires it in the
    // runner. Closing takes the `Closed` path instead, and a replaced or answered
    // fetch moves on to something else first.
    if let Some(attempt) = retired
        && matches!(s.viewer_source.phase(), SourcePhase::Idle)
        && matches!(s.viewer.state(), ViewerState::Open(_))
    {
        send_viewer_command(
            s,
            ente_sync::viewer::ViewerCommand::CancelFetch { attempt },
            TestViewerSent::CancelFetch { attempt },
        );
    }
    changed
}
