//! Visible-cover admission under entry/byte budgets; production fetches cover photos via the engine.

#![forbid(unsafe_code)]

use std::collections::HashSet;

use ente_media::{Job, JobSource};

use super::machine::{AlbumsEffect, CoverFetch, CoverSource, ReadyData};
use crate::covers::{Cover, CoverState, MAX_COVER_BYTES, MAX_COVER_ENTRIES, cover_cost};
use crate::layout::{AlbumRow, LayoutState};

/// Admit visible covers, cancel the rest; every decode/fetch is answered exactly once, no timers.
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
                // A scrolled-away fetch retires to `Absent`, releasing its reservation; the
                // late answer matches nothing and re-admission mints a fresh token.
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
    stale_fetches.retain(|request| {
        !data.covers.entries.values().any(|cover| {
            matches!(cover.state, CoverState::Fetching { file_id, token, .. } if file_id == request.id && token == request.token)
        })
    });
    let cancelled = !stale.is_empty();
    if cancelled {
        fx.push(AlbumsEffect::CancelCovers { targets: stale });
    }
    let fetches_cancelled = !stale_fetches.is_empty();
    if fetches_cancelled {
        fx.push(AlbumsEffect::CancelFetches {
            requests: stale_fetches,
        });
    }
    // Albums sharing one cover file share its fetch attempt (scheduler keys jobs by file).
    let mut live_tokens: std::collections::HashMap<i64, u64> =
        data.covers.fetching().into_iter().map(|(_, f, t)| (f, t)).collect();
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
        // The entry cap binds only new keys (a retired `Absent` already holds its slot);
        // the byte cap binds both.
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
        let (token, fresh) = if let Some(shared) = live_tokens.get(&file_id) {
            (*shared, false)
        } else {
            let minted = data.covers.next_token;
            data.covers.next_token += 1;
            live_tokens.insert(file_id, minted);
            (minted, true)
        };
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
                if fresh {
                    fetches.push(CoverFetch {
                        album: id,
                        file: file_id,
                        token,
                    });
                }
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
    // Trim offscreen `Ready` covers back under the cap even when nothing admits;
    // in-flight charges stay until their answers arrive.
    evicted |= data.covers.trim_offscreen_ready_to_cap(&wanted_set, cap);
    // A blocked admission that evicted must still rebuild: the view drops its clone of
    // the evicted handle only on `Rebuild` (checklist #46).
    if admitted || cancelled || fetches_cancelled || evicted {
        fx.push(AlbumsEffect::Rebuild);
    }
}
