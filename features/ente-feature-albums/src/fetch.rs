//! Cover-fetch transitions (#134): engine answers, fencing, fail-closed overload; no wildcards.

#![forbid(unsafe_code)]

use ente_media::{DecodeError, DropReason, Job, Rgba};

use super::covers::{CoverState, cover_cost, live_cover, live_fetch};
use super::machine::{AlbumsEffect, AlbumsEvent, AlbumsState, LayoutState, ReadyData, step};

/// Fixtures (and headless runs without an engine) decode synthetic art; production fetches
/// the album's cover photo (`AlbumTile.tsx:32-46` into `ItemCard`, ente rev `82415edd`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverSource {
    Synthetic,
    Engine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoverFetch {
    pub album: i64,
    pub file: i64,
    pub token: u64,
}

/// The engine answered: match a live `Fetching` cover by file, token and generation.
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

/// The engine could not fetch this cover: fail closed; a reload re-admits it.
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

/// The engine rejected these fetches (pending queue full): listed attempts fail closed and
/// a truncated notice (`overflowed`) fails every live fetch, which may have been dropped
/// unlisted. No timers.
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
                    if let CoverState::Fetching {
                        engine_generation: g, ..
                    } = cover.state
                        && g == engine_generation
                    {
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

/// Sending the fetch batch failed (its command queue is full): the named attempts fail
/// closed instead of wedging in `Fetching`.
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

/// Fail one live fetch closed: release its reservation, mark it `Failed`; a reload retries.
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

/// A pool decode answered; `Cancelling` lost the race and readmits when visible.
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

/// An accepted decode ended without an answer: `Cancelling` retires, `Budget`/`Closed` fail.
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

/// [`after_step`](after_step) with an explicit source and engine fence.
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

/// [`step`](step) then [`after_step_with`] at the engine's fence.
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
