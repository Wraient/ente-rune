//! The album cover working set: admission for the visible rows, byte reservations and
//! attempt tokens (the gallery's `tiles.rs` pattern, owned here).
//!
//! Covers decode only for albums in the reported visible rows; entries are bounded
//! ([`MAX_COVER_ENTRIES`]) and bytes reserved before submit ([`MAX_COVER_BYTES`]), so
//! admission can never outgrow the budget.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use rune::Pixels;

/// One cover's decode state.
pub enum CoverState {
    Absent,
    Decoding {
        generation: u64,
        token: u64,
    },
    /// Cancelled after leaving the visible rows; keeps its reservation until the pool
    /// answers this attempt, so the cancel is sent once and the bytes stay bounded.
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
                CoverState::Absent | CoverState::Cancelling { .. } | CoverState::Ready { .. } | CoverState::Failed => {
                    None
                }
            })
            .collect()
    }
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
