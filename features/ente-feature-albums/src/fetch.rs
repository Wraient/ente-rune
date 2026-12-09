//! Cover-fetch transitions (#134): engine answers, fencing, fail-closed overload; no wildcards.

#![forbid(unsafe_code)]

use ente_media::{DecodeError, DropReason, Job, Rgba};

use super::covers::{CoverState, cover_cost, live_cover};
use super::machine::{AlbumsEffect, AlbumsEvent, AlbumsState, LayoutState, ReadyData, step};

/// Fixtures decode synthetic art; production fetches the cover photo (`AlbumTile.tsx:32-46`).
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

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn thumb_ready(
    state: &mut AlbumsState,
    file_id: i64,
    token: u64,
    engine_generation: u64,
    jpeg: &[u8],
) -> Vec<AlbumsEffect> {
    match state {
        AlbumsState::Ready(data) => {
            let generation = data.covers.generation;
            let target_px = data.covers.target_px.max(1);
            // Shared cover files fan one answer out to every waiting album.
            let mut fx = Vec::new();
            for (album, cover) in &mut data.covers.entries {
                let live = matches!(
                    cover.state,
                    CoverState::Fetching { file_id: f, token: t, engine_generation: g }
                        if f == file_id && t == token && g == engine_generation
                );
                if live {
                    cover.state = CoverState::Decoding { generation, token };
                    fx.push(AlbumsEffect::Decode(Job {
                        id: *album,
                        generation,
                        token,
                        target_px,
                        source: ente_media::JobSource::from(jpeg.to_owned()),
                    }));
                }
            }
            fx
        }
        AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
    }
}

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

/// Queue-full rejection: listed fail closed; truncated fails live fetches at or below `watermark`.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn overloaded(
    state: &mut AlbumsState,
    requests: Vec<ente_sync::ThumbRequest>,
    overflowed: bool,
    watermark: u64,
    engine_generation: u64,
) -> Vec<AlbumsEffect> {
    match state {
        AlbumsState::Ready(data) => {
            let mut failed = false;
            if overflowed {
                // Truncated: unlisted attempts may have been dropped; fail live ones closed.
                let cost = cover_cost(data.covers.target_px);
                let mut count = 0usize;
                for cover in data.covers.entries.values_mut() {
                    if let CoverState::Fetching {
                        token: t,
                        engine_generation: g,
                        ..
                    } = cover.state
                        && g == engine_generation
                        && t <= watermark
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

/// Batch send failed: named attempts fail closed, not wedge.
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

fn fail_fetch(data: &mut ReadyData, file_id: i64, token: u64, engine_generation: u64) -> bool {
    let cost = cover_cost(data.covers.target_px);
    let mut failed = 0usize;
    for cover in data.covers.entries.values_mut() {
        let live = matches!(
            cover.state,
            CoverState::Fetching { file_id: f, token: t, engine_generation: g }
                if f == file_id && t == token && g == engine_generation
        );
        if live {
            cover.state = CoverState::Failed;
            failed += 1;
        }
    }
    data.covers.reserved = data.covers.reserved.saturating_sub(failed * cost);
    failed > 0
}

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
