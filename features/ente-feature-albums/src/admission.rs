//! Visible-cover admission for the albums overview: cancel scrolled-away decodes,
//! admit the visible rows under the entry and byte budgets, and trim offscreen covers
//! when the reservation outgrows the cap.
//!
//! Split out of `machine.rs` (round-2 review) so the state machine file stays under the
//! 800-line cap; the transition table and [`step`] stay in `machine`.

#![forbid(unsafe_code)]

use std::collections::HashSet;

use ente_media::{Job, JobSource};

use super::machine::{AlbumsEffect, ReadyData};
use crate::covers::{Cover, CoverState, MAX_COVER_BYTES, MAX_COVER_ENTRIES, cover_cost};
use crate::layout::{AlbumRow, LayoutState};

/// Admit covers in the visible rows and cancel decodes that scrolled away. Every
/// `Decode` the caller runs must be answered exactly once (`CoverDecoded`/`CoverDropped`):
/// a refused submit (`SubmitError::Full`/`TooLarge`, `pool.rs:155-167`) synthesizes
/// `CoverDropped { reason: Budget }` so the cover fails closed instead of wedging in
/// `Decoding` (the follow-up pool services own this synthesis).
pub(crate) fn admit(data: &mut ReadyData, fx: &mut Vec<AlbumsEffect>) {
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
    let mut stale: Vec<(i64, u64)> = Vec::new();
    for (id, cover) in &mut data.covers.entries {
        if let CoverState::Decoding { generation, token } = cover.state
            && !wanted_set.contains(id)
        {
            cover.state = CoverState::Cancelling { generation, token };
            stale.push((*id, token));
        }
    }
    let cancelled = !stale.is_empty();
    if cancelled {
        fx.push(AlbumsEffect::CancelCovers { targets: stale });
    }
    let cost = cover_cost(data.covers.target_px);
    let cap = MAX_COVER_BYTES.max(wanted_set.len().saturating_mul(cost));
    let mut admitted = false;
    let mut evicted = false;
    let mut wanted: Vec<i64> = wanted_set.iter().copied().collect();
    wanted.sort_unstable();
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
        let Some(seed) = data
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
        data.covers.entries.insert(
            id,
            Cover {
                pixels: rune::Pixels::new(),
                state: CoverState::Decoding { generation, token },
            },
        );
        data.covers.reserved += cost;
        fx.push(AlbumsEffect::Decode(Job {
            id,
            generation,
            token,
            target_px: data.covers.target_px.max(1),
            source: JobSource::Synthetic { seed: seed as u64 },
        }));
        admitted = true;
    }
    // An emptied visible range (or a range needing no admission) still leaves the previous
    // set resident: trim offscreen `Ready` covers back under the cap (round-2 review).
    // `Decoding`/`Cancelling` charges stay until their answers arrive.
    evicted |= data.covers.trim_offscreen_ready_to_cap(&wanted_set, cap);
    // An eviction that still leaves the admission blocked must still rebuild: the view
    // holds a clone of the dropped handle and releases it only on `Rebuild` (round-2
    // review; checklist #46).
    if admitted || cancelled || evicted {
        fx.push(AlbumsEffect::Rebuild);
    }
}
