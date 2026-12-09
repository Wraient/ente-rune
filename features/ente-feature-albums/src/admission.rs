//! Visible-cover admission for the albums overview: cancel scrolled-away fetches and
//! decodes, admit the visible rows under the entry and byte budgets, and trim offscreen
//! covers when the reservation outgrows the cap.
//!
//! Split out of `machine.rs` (round-2 review) so the state machine file stays under the
//! 800-line cap; the transition table and [`step`] stay in `machine`.
//!
//! Two sources: fixture scenes decode deterministic synthetic art in the pool
//! ([`CoverSource::Synthetic`], today's behavior), while production
//! ([`CoverSource::Engine`]) fetches the album's cover file through the engine first and
//! decodes the answered bytes. The official tile paints the album's cover photo
//! (`AlbumTile.tsx:41-46`, `coverFile` into `ItemCard` at ente rev `82415edd`).

#![forbid(unsafe_code)]

use std::collections::HashSet;

use ente_media::{Job, JobSource};

use super::machine::{AlbumsEffect, CoverFetch, CoverSource, ReadyData};
use crate::covers::{Cover, CoverState, MAX_COVER_BYTES, MAX_COVER_ENTRIES, cover_cost};
use crate::layout::{AlbumRow, LayoutState};

/// Admit covers in the visible rows and cancel fetches and decodes that scrolled away.
/// Every `Decode` the caller runs must be answered exactly once (`CoverDecoded`/`CoverDropped`):
/// a refused submit (`SubmitError::Full`/`TooLarge`, `pool.rs:155-167`) synthesizes
/// `CoverDropped { reason: Budget }` so the cover fails closed instead of wedging in
/// `Decoding` (the follow-up pool services own this synthesis). Every admitted engine
/// fetch is likewise answered exactly once (`CoverThumbReady`/`CoverThumbFailed`, or the
/// engine's `ThumbnailsOverloaded`): the engine scheduler answers every admitted attempt
/// for the fetching owner's fence, and a fence always clears the entries first, so no
/// fetch waits without an answer and no timer is ever armed.
pub(crate) fn admit(data: &mut ReadyData, fx: &mut Vec<AlbumsEffect>, source: CoverSource, engine_generation: u64) {
    let (LayoutState::Measured(layout), Some(visible)) = (&data.layout, &data.visible) else {
        return;
    };
    let mut wanted_set: HashSet<i64> = HashSet::new();
    let end = visible.end.min(layout.rows.len());
    let rows = &layout.rows[visible.start.min(end)..end];
    for row in rows {
        let AlbumRow::TileRow(indices) = row else {
            continue;
        };
        for index in indices {
            let album = &data.albums[*index];
            if album.cover_file_id.is_some() {
                wanted_set.insert(album.id);
            }
        }
    }
    let cost = cover_cost(data.covers.target_px);
    let cap = MAX_COVER_BYTES.max(wanted_set.len().saturating_mul(cost));
    let mut stale: Vec<(i64, u64)> = Vec::new();
    let mut stale_fetches: Vec<ente_sync::ThumbRequest> = Vec::new();
    let mut released = 0usize;
    for (id, cover) in &mut data.covers.entries {
        match cover.state {
            CoverState::Decoding { generation, token } if !wanted_set.contains(id) => {
                cover.state = CoverState::Cancelling { generation, token };
                stale.push((*id, token));
            }
            CoverState::Fetching { file_id, token, .. } if !wanted_set.contains(id) => {
                // A scrolled-away fetch retires to `Absent` and releases its reservation:
                // the cancel is sent once, and the late answer matches nothing. A fresh
                // token fences it off on re-admission.
                cover.state = CoverState::Absent;
                stale_fetches.push(ente_sync::ThumbRequest { id: file_id, token });
                released += cost;
            }
            CoverState::Absent
            | CoverState::Fetching { .. }
            | CoverState::Decoding { .. }
            | CoverState::Cancelling { .. }
            | CoverState::Ready { .. }
            | CoverState::Failed => {}
        }
    }
    data.covers.reserved = data.covers.reserved.saturating_sub(released);
    let cancelled = !stale.is_empty();
    if cancelled {
        fx.push(AlbumsEffect::CancelCovers { targets: stale });
    }
    let fetches_cancelled = !stale_fetches.is_empty();
    if fetches_cancelled {
        // The services layer sends the cancel at its current fence: every live fetch in
        // one covers lifetime shares it, and retained fetches keep theirs.
        fx.push(AlbumsEffect::CancelFetches {
            requests: stale_fetches,
        });
    }
    let mut admitted = false;
    let mut evicted = false;
    let mut wanted: Vec<i64> = wanted_set.iter().copied().collect();
    wanted.sort_unstable();
    let mut fetches: Vec<CoverFetch> = Vec::new();
    for id in wanted {
        let absent = matches!(
            data.covers.entries.get(&id).map(|cover| &cover.state),
            None | Some(CoverState::Absent)
        );
        if !absent {
            continue;
        }
        // The entry cap binds only new keys: a retired `Absent` entry already holds its
        // slot, so re-admitting it at a full map must not wait for an eviction that can
        // never free a visible slot (round-2 review). The byte cap binds both cases.
        let adds_key = !data.covers.entries.contains_key(&id);
        if (adds_key && data.covers.entries.len() >= MAX_COVER_ENTRIES) || data.covers.reserved + cost > cap {
            evicted |= data.covers.evict_offscreen_ready(&wanted_set, cost, cap);
            if (adds_key && data.covers.entries.len() >= MAX_COVER_ENTRIES) || data.covers.reserved + cost > cap {
                continue;
            }
        }
        let Some(file_id) = data
            .albums
            .iter()
            .find(|album| album.id == id)
            .and_then(|album| album.cover_file_id)
        else {
            continue;
        };
        let token = data.covers.next_token;
        data.covers.next_token += 1;
        let generation = data.covers.generation;
        data.covers.reserved += cost;
        match source {
            CoverSource::Synthetic => {
                data.covers.entries.insert(
                    id,
                    Cover {
                        pixels: rune::Pixels::new(),
                        state: CoverState::Decoding { generation, token },
                    },
                );
                fx.push(AlbumsEffect::Decode(Job {
                    id,
                    generation,
                    token,
                    target_px: data.covers.target_px.max(1),
                    source: JobSource::Synthetic { seed: file_id as u64 },
                }));
            }
            CoverSource::Engine => {
                data.covers.entries.insert(
                    id,
                    Cover {
                        pixels: rune::Pixels::new(),
                        state: CoverState::Fetching {
                            file_id,
                            token,
                            engine_generation,
                        },
                    },
                );
                fetches.push(CoverFetch {
                    album: id,
                    file: file_id,
                    token,
                });
            }
        }
        admitted = true;
    }
    if !fetches.is_empty() {
        fx.push(AlbumsEffect::RequestCovers {
            requests: fetches,
            engine_generation,
        });
    }
    // An emptied visible range (or a range needing no admission) still leaves the previous
    // set resident: trim offscreen `Ready` covers back under the cap (round-2 review).
    // `Fetching`/`Decoding`/`Cancelling` charges stay until their answers arrive.
    evicted |= data.covers.trim_offscreen_ready_to_cap(&wanted_set, cap);
    // An eviction that still leaves the admission blocked must still rebuild: the view
    // holds a clone of the dropped handle and releases it only on `Rebuild` (round-2
    // review; checklist #46).
    if admitted || cancelled || fetches_cancelled || evicted {
        fx.push(AlbumsEffect::Rebuild);
    }
}
