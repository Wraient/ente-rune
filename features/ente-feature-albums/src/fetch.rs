//! Real cover-fetch transitions (issue #134): engine fetch answers through the
//! `Command::RequestThumbnails` pipeline, generation/token fencing and fail-closed
//! overload.
//!
//! Split out of `machine.rs` (which owns the transition table and [`step`]) so the state
//! machine file stays under the 800-line cap; `step` delegates the four fetch events here
//! whole. Each function below names its event and every state explicitly, with no
//! wildcard arms.

#![forbid(unsafe_code)]

use ente_media::{DecodeError, DropReason, Job, Rgba};

use super::covers::{CoverState, cover_cost, live_cover, live_fetch};
use super::machine::{AlbumsEffect, AlbumsEvent, AlbumsState, LayoutState, ReadyData, step};

/// Where a cover's pixels come from. Fixture scenes (and every headless run without an
/// engine) decode deterministic synthetic art in the pool; production fetches the album's
/// cover file through the engine first. The official tile paints the album's cover photo
/// (`AlbumTile.tsx:32-46`, `coverFile` into `ItemCard` at ente rev `82415edd`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverSource {
    Synthetic,
    Engine,
}

/// One engine cover fetch admitted for a visible album: the album whose tile shows it,
/// the cover file the engine must fetch, and the per-attempt token fencing its answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoverFetch {
    pub album: i64,
    pub file: i64,
    pub token: u64,
}

/// The engine answered a cover fetch. Matches a live `Fetching` cover by its file,
/// attempt token and engine generation; anything else changes nothing.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn thumb_ready(
    state: &mut AlbumsState,
    file_id: i64,
    token: u64,
    engine_generation: u64,
    jpeg: Vec<u8>,
) -> Vec<AlbumsEffect> {
    match state {
        AlbumsState::Ready(data) => {
            let generation = data.covers.generation;
            let target_px = data.covers.target_px;
            let Some((cover, album)) = live_fetch(&mut data.covers.entries, file_id, token, engine_generation) else {
                return Vec::new();
            };
            // The fetch held the decoded reservation; the decode keeps it.
            cover.state = CoverState::Decoding { generation, token };
            vec![AlbumsEffect::Decode(Job {
                id: album,
                generation,
                token,
                target_px: target_px.max(1),
                source: ente_media::JobSource::from(jpeg),
            })]
        }
        AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
    }
}

/// The engine could not fetch this cover (unavailable, undecryptable, worker stopped).
/// The cover fails closed; a later reload re-admits it.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn thumb_failed(
    state: &mut AlbumsState,
    file_id: i64,
    token: u64,
    engine_generation: u64,
) -> Vec<AlbumsEffect> {
    match state {
        AlbumsState::Ready(data) => {
            if fail_fetch(data, file_id, token, engine_generation) {
                vec![AlbumsEffect::Rebuild]
            } else {
                Vec::new()
            }
        }
        AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
    }
}

/// The engine rejected these fetches at admission (its pending queue is full). Listed
/// attempts fail closed; a truncated notice (`overflowed`) additionally fails every other
/// live fetch, which may have been dropped unlisted. A later reload retries. No timers:
/// the failure is terminal for this mount, so idle stays at zero frames.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn overloaded(
    state: &mut AlbumsState,
    requests: Vec<ente_sync::ThumbRequest>,
    overflowed: bool,
    engine_generation: u64,
) -> Vec<AlbumsEffect> {
    match state {
        AlbumsState::Ready(data) => {
            let mut failed = false;
            if overflowed {
                // A truncated notice may have dropped unlisted attempts: fail every live
                // fetch closed rather than leave one wedged in `Fetching` with no timer.
                let cost = cover_cost(data.covers.target_px);
                let mut count = 0usize;
                for cover in data.covers.entries.values_mut() {
                    if matches!(cover.state, CoverState::Fetching { .. }) {
                        cover.state = CoverState::Failed;
                        count += 1;
                    }
                }
                data.covers.reserved = data.covers.reserved.saturating_sub(count * cost);
                failed = count > 0;
            } else {
                for request in requests {
                    failed |= fail_fetch(data, request.id, request.token, engine_generation);
                }
            }
            if failed {
                vec![AlbumsEffect::Rebuild]
            } else {
                Vec::new()
            }
        }
        AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
    }
}

/// Sending the fetch batch to the engine failed (its command queue is full). The named
/// attempts fail closed instead of wedging in `Fetching`.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn request_failed(
    state: &mut AlbumsState,
    requests: Vec<ente_sync::ThumbRequest>,
    engine_generation: u64,
) -> Vec<AlbumsEffect> {
    match state {
        AlbumsState::Ready(data) => {
            let mut failed = false;
            for request in requests {
                failed |= fail_fetch(data, request.id, request.token, engine_generation);
            }
            if failed {
                vec![AlbumsEffect::Rebuild]
            } else {
                Vec::new()
            }
        }
        AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
    }
}

/// Fail one live fetch closed: release its decoded reservation and mark it `Failed`, so a
/// later reload re-admits it with a fresh token. Late answers for the old token match
/// nothing. Returns whether a live fetch matched.
fn fail_fetch(data: &mut ReadyData, file_id: i64, token: u64, engine_generation: u64) -> bool {
    let cost = cover_cost(data.covers.target_px);
    let matched = match live_fetch(&mut data.covers.entries, file_id, token, engine_generation) {
        Some((cover, _)) => {
            cover.state = CoverState::Failed;
            true
        }
        None => false,
    };
    if matched {
        data.covers.reserved = data.covers.reserved.saturating_sub(cost);
    }
    matched
}

/// A pool decode answered. Matches a live `Decoding` cover by album, pool generation and
/// attempt token; anything else changes nothing. `Cancelling` covers lost the race: their
/// pixels are dropped and they readmit when visible.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn decoded(
    state: &mut AlbumsState,
    id: i64,
    generation: u64,
    token: u64,
    result: Result<Rgba, DecodeError>,
) -> Vec<AlbumsEffect> {
    match state {
        AlbumsState::Ready(data) => {
            let cost = cover_cost(data.covers.target_px);
            let Some(cover) = live_cover(&mut data.covers.entries, id, generation, token) else {
                return Vec::new();
            };
            if let CoverState::Cancelling { .. } = cover.state {
                // Our own cancel lost the race: drop the pixels, readmit when visible.
                data.covers.reserved = data.covers.reserved.saturating_sub(cost);
                cover.state = CoverState::Absent;
                return Vec::new();
            }
            match result {
                Ok(image) => {
                    cover.state = CoverState::Ready { bytes: cost };
                    vec![AlbumsEffect::Paint {
                        pixels: cover.pixels.clone(),
                        image,
                    }]
                }
                Err(_) => {
                    data.covers.reserved = data.covers.reserved.saturating_sub(cost);
                    cover.state = CoverState::Failed;
                    vec![AlbumsEffect::Rebuild]
                }
            }
        }
        AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
    }
}

/// An accepted pool decode ended without a `Decoded` answer, carrying its exact attempt
/// identity. `Cancelling` covers retire silently; `Budget`/`Closed` fail the cover so it
/// never wedges in `Decoding` (the services layer synthesizes this answer for a refused
/// submit). A stale token changes nothing.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn dropped(
    state: &mut AlbumsState,
    id: i64,
    generation: u64,
    token: u64,
    reason: DropReason,
) -> Vec<AlbumsEffect> {
    match state {
        AlbumsState::Ready(data) => {
            let cost = cover_cost(data.covers.target_px);
            let Some(cover) = live_cover(&mut data.covers.entries, id, generation, token) else {
                return Vec::new();
            };
            data.covers.reserved = data.covers.reserved.saturating_sub(cost);
            if let CoverState::Cancelling { .. } = cover.state {
                cover.state = CoverState::Absent;
                return Vec::new();
            }
            match reason {
                DropReason::Cancelled | DropReason::Stale => {
                    cover.state = CoverState::Absent;
                    Vec::new()
                }
                DropReason::Budget | DropReason::Closed => {
                    cover.state = CoverState::Failed;
                    vec![AlbumsEffect::Rebuild]
                }
            }
        }
        AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
    }
}

/// [`after_step`](after_step) with an explicit cover source: production passes
/// [`CoverSource::Engine`] with the linked handle's current thumbnail generation.
pub fn after_step_with(state: &mut AlbumsState, source: CoverSource, engine_generation: u64) -> Vec<AlbumsEffect> {
    let AlbumsState::Ready(data) = state else {
        return Vec::new();
    };
    if matches!(data.layout, LayoutState::Unmeasured) {
        super::machine::relayout(data);
    }
    let mut fx = Vec::new();
    crate::admission::admit(data, &mut fx, source, engine_generation);
    fx
}

/// Run [`step`](step) then [`after_step_with`]: the transition plus layout and cover
/// admission. Production passes [`CoverSource::Engine`] with the linked handle's current
/// thumbnail generation, so fetches name the fence the engine will check them against.
pub fn advance_with(
    state: &mut AlbumsState,
    event: AlbumsEvent,
    source: CoverSource,
    engine_generation: u64,
) -> Vec<AlbumsEffect> {
    let mut fx = step(state, event);
    fx.extend(after_step_with(state, source, engine_generation));
    fx
}
