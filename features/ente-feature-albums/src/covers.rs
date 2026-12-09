//! The album cover working set: admission for the visible rows, byte reservations and
//! attempt tokens (the gallery's `tiles.rs` pattern, owned here).
//!
//! Covers decode only for albums in the reported visible rows; entries are bounded
//! ([`MAX_COVER_ENTRIES`]) and bytes reserved before submit ([`MAX_COVER_BYTES`]), so
//! admission can never outgrow the budget.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};

use rune::Pixels;

/// One cover's decode state.
pub enum CoverState {
    Absent,
    /// The engine fetch for this album's cover file (`AlbumTile.tsx:41-46` at ente rev
    /// `82415edd`): answers carry `(file, token, engine generation)` and match only this
    /// attempt; a stale answer changes nothing.
    Fetching {
        file_id: i64,
        token: u64,
        engine_generation: u64,
    },
    Decoding {
        generation: u64,
        token: u64,
    },
    /// Cancelled after leaving the visible rows; the cancel is sent once, and a drop
    /// before the pool answers releases the reservation (the late answer then no-ops
    /// in [`live_cover`]). In-flight pool bytes stay bounded by the pool budget.
    Cancelling {
        generation: u64,
        token: u64,
    },
    Ready {
        bytes: usize,
    },
    Failed,
}

pub struct Cover {
    pub pixels: Pixels,
    pub state: CoverState,
}

/// Reload carry: merged covers, dropped decodes, dropped fetches (with admission generation).
pub(crate) type Carry = (Covers, Vec<(i64, u64)>, Vec<(ente_sync::ThumbRequest, u64)>);

pub struct Covers {
    pub(crate) generation: u64,
    pub(crate) target_px: u32,
    pub(crate) entries: HashMap<i64, Cover>,
    pub(crate) reserved: usize,
    pub(crate) next_token: u64,
}

impl Covers {
    pub(crate) fn new(target_px: u32) -> Self {
        Self {
            generation: 0,
            target_px,
            entries: HashMap::new(),
            reserved: 0,
            next_token: 0,
        }
    }

    pub fn get(&self, id: &i64) -> Option<&Cover> {
        self.entries.get(id)
    }

    /// Live decodes as `(id, generation, token)`, for cancellation and tests.
    pub(crate) fn decoding(&self) -> Vec<(i64, u64, u64)> {
        self.entries
            .iter()
            .filter_map(|(id, cover)| match cover.state {
                CoverState::Decoding { generation, token } => Some((*id, generation, token)),
                CoverState::Absent
                | CoverState::Fetching { .. }
                | CoverState::Cancelling { .. }
                | CoverState::Ready { .. }
                | CoverState::Failed => None,
            })
            .collect()
    }

    /// Live engine fetches as `(album id, file id, token)`.
    pub(crate) fn fetching(&self) -> Vec<(i64, i64, u64)> {
        self.entries
            .iter()
            .filter_map(|(id, cover)| match cover.state {
                CoverState::Fetching { file_id, token, .. } => Some((*id, file_id, token)),
                CoverState::Absent
                | CoverState::Decoding { .. }
                | CoverState::Cancelling { .. }
                | CoverState::Ready { .. }
                | CoverState::Failed => None,
            })
            .collect()
    }

    /// Live fetches as cancel targets with their generation (one per covers lifetime).
    pub(crate) fn fetch_targets(&self) -> Vec<(ente_sync::ThumbRequest, u64)> {
        self.entries
            .values()
            .filter_map(|cover| match cover.state {
                CoverState::Fetching {
                    file_id,
                    token,
                    engine_generation,
                } => Some((ente_sync::ThumbRequest { id: file_id, token }, engine_generation)),
                CoverState::Absent
                | CoverState::Decoding { .. }
                | CoverState::Cancelling { .. }
                | CoverState::Ready { .. }
                | CoverState::Failed => None,
            })
            .collect()
    }

    /// Live decode attempts as `(id, token)`, for reload and resize cancels.
    pub(crate) fn cancel_targets(&self) -> Vec<(i64, u64)> {
        self.decoding().into_iter().map(|(id, _, token)| (id, token)).collect()
    }

    /// Retire engine fetches when the shell links a replacement handle (its queue is gone
    /// and can never answer). Decodes and `Ready` stay: the pool survives the relink.
    pub(crate) fn retire_inflight(&mut self) -> bool {
        let cost = cover_cost(self.target_px);
        let mut released = 0usize;
        for cover in self.entries.values_mut() {
            match cover.state {
                CoverState::Fetching { .. } => {
                    cover.state = CoverState::Absent;
                    released += cost;
                }
                CoverState::Absent
                | CoverState::Decoding { .. }
                | CoverState::Cancelling { .. }
                | CoverState::Ready { .. }
                | CoverState::Failed => {}
            }
        }
        self.reserved = self.reserved.saturating_sub(released);
        released > 0
    }

    /// Reload merge (albums F1): keep every entry whose album id stays wanted, so an
    /// identical reload keeps painted covers and live decodes with no `Cancel` or `Decode`.
    /// Dropped entries release their reservation; dropped live decodes name their cancel
    /// targets (already-cancelled ones were sent theirs, and their late answers no-op).
    /// `Failed` entries are dropped, not carried: `admit` only re-admits `None`/`Absent`,
    /// so a carried failure would stay blank after pool capacity returns
    /// (`docs/design/albums.md`); dropping it requests a fresh decode with a new token
    /// while late answers for the old token are still rejected. A live fetch for a kept
    /// album (whose cover file is unchanged by construction of `keep`) stays admitted
    /// with its attempt intact, so the engine job keeps running; a dropped fetch names
    /// its engine cancel and its late answer matches nothing.
    pub(crate) fn carry_kept(mut self, keep: &HashSet<i64>) -> Carry {
        let cost = cover_cost(self.target_px);
        let mut reserved = 0usize;
        let mut cancels = Vec::new();
        let mut fetch_cancels = Vec::new();
        let mut kept: HashMap<i64, Cover> = HashMap::new();
        for (id, cover) in self.entries {
            if !keep.contains(&id) {
                match cover.state {
                    CoverState::Decoding { token, .. } => cancels.push((id, token)),
                    CoverState::Fetching {
                        file_id,
                        token,
                        engine_generation,
                    } => fetch_cancels.push((ente_sync::ThumbRequest { id: file_id, token }, engine_generation)),
                    CoverState::Absent
                    | CoverState::Cancelling { .. }
                    | CoverState::Ready { .. }
                    | CoverState::Failed => {}
                }
                continue;
            }
            match cover.state {
                // A failed cover must decode again after a reload, so it leaves no entry
                // behind for `admit` to find (round-2 review: failed covers stayed blank).
                CoverState::Failed => continue,
                CoverState::Fetching { .. } | CoverState::Decoding { .. } | CoverState::Cancelling { .. } => {
                    reserved += cost;
                }
                CoverState::Ready { bytes } => reserved += bytes,
                CoverState::Absent => {}
            }
            kept.insert(id, cover);
        }
        cancels.sort_unstable();
        fetch_cancels.sort_by_key(|(request, generation)| (request.id, request.token, *generation));
        self.entries = kept;
        self.reserved = reserved;
        (self, cancels, fetch_cancels)
    }

    /// Reload merge when the answer can land in `Empty` (albums N1): an answer that
    /// shows nothing discards the carried set with the covers, so every live decode
    /// names its cancel target. Otherwise this is [`Covers::carry_kept`].
    pub(crate) fn carry_kept_or_discard(mut self, keep: &HashSet<i64>, lands_empty: bool) -> Carry {
        if lands_empty {
            let mut cancels = self.cancel_targets();
            cancels.sort_unstable();
            let mut fetch_cancels = self.fetch_targets();
            fetch_cancels.sort_by_key(|(request, generation)| (request.id, request.token, *generation));
            self.entries.clear();
            self.reserved = 0;
            return (self, cancels, fetch_cancels);
        }
        self.carry_kept(keep)
    }

    /// Drop offscreen covers until one more cover fits (`MAX_COVER_ENTRIES` and
    /// `MAX_COVER_BYTES`). Offscreen `Ready` covers go first (relieving both bytes and entries);
    /// under entry pressure once the byte budget fits, offscreen `Absent` entries go second and
    /// offscreen `Failed` entries last (so visible failures stay suppressed while offscreen ones
    /// cannot wedge `MAX_COVER_ENTRIES`). Admission emits `Rebuild` so the view drops evicted
    /// handles (checklist #46). Returns whether a painted `Ready` handle was removed, so the
    /// caller can rebuild even when the freed bytes still do not fit the admission.
    pub(crate) fn evict_offscreen_ready(&mut self, wanted: &HashSet<i64>, cost: usize, cap: usize) -> bool {
        let mut offscreen_ready: Vec<i64> = Vec::new();
        let mut offscreen_absent: Vec<i64> = Vec::new();
        let mut offscreen_failed: Vec<i64> = Vec::new();
        for (&id, cover) in &self.entries {
            if wanted.contains(&id) {
                continue;
            }
            match cover.state {
                CoverState::Ready { .. } => offscreen_ready.push(id),
                CoverState::Absent => offscreen_absent.push(id),
                CoverState::Failed => offscreen_failed.push(id),
                CoverState::Fetching { .. } | CoverState::Decoding { .. } | CoverState::Cancelling { .. } => {}
            }
        }
        offscreen_ready.sort_unstable();
        let mut evicted = false;
        for id in offscreen_ready {
            if self.entries.len() < MAX_COVER_ENTRIES && self.reserved + cost <= cap {
                return evicted;
            }
            if let Some(cover) = self.entries.remove(&id)
                && let CoverState::Ready { bytes } = cover.state
            {
                self.reserved = self.reserved.saturating_sub(bytes);
                evicted = true;
            }
        }
        if self.reserved + cost > cap {
            return evicted;
        }
        for mut bucket in [offscreen_absent, offscreen_failed] {
            bucket.sort_unstable();
            for id in bucket {
                if self.entries.len() < MAX_COVER_ENTRIES {
                    return evicted;
                }
                self.entries.remove(&id);
            }
        }
        evicted
    }

    /// Drop offscreen `Ready` covers until the reservation fits `cap`, even when no cover
    /// needs admission (an emptied visible range leaves the previous set resident otherwise).
    /// Visible covers stay; `Decoding`/`Cancelling` charges stay until their answers arrive.
    /// Returns whether a painted handle was removed, so the caller rebuilds and the view
    /// releases its clone.
    pub(crate) fn trim_offscreen_ready_to_cap(&mut self, wanted: &HashSet<i64>, cap: usize) -> bool {
        if self.reserved <= cap {
            return false;
        }
        let mut offscreen_ready: Vec<i64> = Vec::new();
        for (&id, cover) in &self.entries {
            if wanted.contains(&id) {
                continue;
            }
            if matches!(cover.state, CoverState::Ready { .. }) {
                offscreen_ready.push(id);
            }
        }
        offscreen_ready.sort_unstable();
        let mut evicted = false;
        for id in offscreen_ready {
            if self.reserved <= cap {
                break;
            }
            if let Some(cover) = self.entries.remove(&id)
                && let CoverState::Ready { bytes } = cover.state
            {
                self.reserved = self.reserved.saturating_sub(bytes);
                evicted = true;
            }
        }
        evicted
    }
}

/// The cover whose in-flight attempt this answer names, if it is still live.
/// Takes the entries map (not the whole [`Covers`]) so callers can still adjust the
/// byte reservation beside the returned cover.
pub(crate) fn live_cover(
    entries: &mut HashMap<i64, Cover>,
    id: i64,
    generation: u64,
    token: u64,
) -> Option<&mut Cover> {
    entries.get_mut(&id).filter(|cover| {
        matches!(cover.state, CoverState::Decoding { generation: g, token: t }
            | CoverState::Cancelling { generation: g, token: t } if g == generation && t == token)
    })
}

/// The cover whose in-flight engine fetch this answer names, if it is still live.
/// Matches the album's entry by its cover file, attempt token and engine generation:
/// a re-admitted fetch mints a fresh token, so a stale answer changes nothing, and a
/// fence moves the engine generation while clearing the entries that could match it.
pub(crate) fn live_fetch(
    entries: &mut HashMap<i64, Cover>,
    file_id: i64,
    token: u64,
    engine_generation: u64,
) -> Option<(&mut Cover, i64)> {
    entries.iter_mut().find_map(|(id, cover)| {
        matches!(cover.state, CoverState::Fetching { file_id: file, token: t, engine_generation: g }
            if file == file_id && t == token && g == engine_generation)
        .then_some((cover, *id))
    })
}

/// Most covers one overview names (the gallery's `ENTRY_BUDGET` is 4096 tiles; albums are
/// fewer and coarser, so 2048 album entries is ample headroom, enforced at admission).
pub const MAX_COVER_ENTRIES: usize = 2048;
/// Decoded cover bytes share `ente-media`'s active decoded-pixel budget (PLAN D6,
/// `docs/design/thumbnails.md`): about 590 covers at the 144 px step. Like the gallery's
/// `ActiveBudget::plan` (`ACTIVE_BYTES.max(visible_bytes)`), a larger visible set raises the
/// cap to exactly its demand, still bounded by [`MAX_COVER_ENTRIES`] covers.
pub const MAX_COVER_BYTES: usize = ente_media::ACTIVE_BYTES;

/// Decoded RGBA bytes for a square [`cover_target_px`] edge.
pub(crate) fn cover_cost(target_px: u32) -> usize {
    target_px as usize * target_px as usize * 4
}

/// The decoded edge for a cover shown at `tile_pt` points and `scale` device pixels per
/// point: the next whole device pixel covering the display, rounded up to the 16 px reuse
/// step, never above the official 720 px thumbnail source
/// (`web/packages/gallery/services/upload/thumbnail.ts:14`, `maxThumbnailDimension`;
/// `budget::target_px` in the gallery feature).
pub(crate) fn cover_target_px(tile_pt: f32, scale: f32) -> u32 {
    let display = (tile_pt * scale.max(0.5)).ceil().clamp(1.0, 720.0) as u32;
    display.div_ceil(16) * 16
}
