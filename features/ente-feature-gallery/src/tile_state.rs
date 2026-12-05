//! Per-tile states and byte accounting (docs/design/thumbnails.md).
//!
//! A fetched payload is kept in [`TileState::Decoding`] and, if the pool rejects the submit,
//! in [`TileState::DecodeHeld`] until capacity frees (issue #17). Both states reserve the
//! tile's decoded-pixel cost; both count toward [`MAX_RETAINED_ENCODED_BYTES`], the same total
//! the pool uses for queued+running bytes. A payload that arrives when the tile budget has no
//! room is dropped into [`TileState::Deferred`], which waits without a timer and without
//! spending an attempt for admission to start a fresh fetch when headroom returns.

use ente_media::{JobSource, MAX_QUEUED_ENCODED_BYTES};
use rune::Pixels;

use std::collections::{HashMap, HashSet};

pub const MAX_ATTEMPTS: u8 = 5;
/// `DropReason::Budget` outcomes allowed for one mounted tile. A budget drop
/// releases the attempt uncharged and leaves the tile `Deferred`, so without a bound an
/// executor that persistently drops the same item could drive fetch/decode forever. The count
/// resets on a successful decode and a re-mounted tile starts at zero.
pub const MAX_BUDGET_DROPS: u8 = 3;
pub const BACKOFF_BASE_SECS: f64 = 0.050;
pub const BACKOFF_CAP_SECS: f64 = 2.0;

/// Encoded payloads retained by tile states (`Decoding` and `DecodeHeld`) are bounded by the
/// pool's own queued+running total. A submitted payload is shared with the pool through an
/// `Arc`, so the pool's 32 MiB and this 32 MiB overlap: combined encoded memory is at most
/// 64 MiB, and no payload is counted twice in the same budget. Admission checks one worst-case
/// payload of headroom once per pass; that slack can seed several fetches in the same pass (up
/// to `MAX_PENDING`), and a payload that arrives over budget drops to `Deferred` uncharged.
pub const MAX_RETAINED_ENCODED_BYTES: usize = MAX_QUEUED_ENCODED_BYTES;

#[derive(Clone, Debug, PartialEq)]
pub enum TileState {
    Requested {
        generation: u64,
        token: u64,
        attempt: u8,
        bytes: usize,
    },
    /// Fetched payload kept while the decode pool is full (issue #17). Holds the same
    /// generation, token and attempt as the fetch that produced it, so a later decode
    /// answers exactly this attempt; decode outcomes retry it without another engine fetch.
    DecodeHeld {
        generation: u64,
        token: u64,
        attempt: u8,
        bytes: usize,
        source: JobSource,
    },
    Decoding {
        generation: u64,
        token: u64,
        attempt: u8,
        bytes: usize,
        /// The submitted payload. Shared with the pool job (`Arc`), so retaining it for a
        /// possible `DecodeFull` costs no second allocation and drops with the tile.
        source: JobSource,
    },
    /// Wanted in the window but not fetched because the retained budget has no room for a
    /// worst-case payload (or a held payload is waiting for decoder capacity). No reservation,
    /// no token and no timer: admission starts the fetch when headroom returns. A payload that
    /// overflowed the budget is dropped here without spending an attempt — local memory
    /// backpressure is not a fetch/decode rejection (review-checklist #9), and the admission
    /// gate prevents a refetch loop.
    Deferred {
        attempt: u8,
    },
    Backoff {
        attempt: u8,
        due: f64,
    },
    Ready {
        bytes: usize,
    },
    Failed,
}

impl TileState {
    pub fn reserved_bytes(&self) -> usize {
        match self {
            TileState::Requested { bytes, .. }
            | TileState::DecodeHeld { bytes, .. }
            | TileState::Decoding { bytes, .. }
            | TileState::Ready { bytes } => *bytes,
            TileState::Deferred { .. } | TileState::Backoff { .. } | TileState::Failed => 0,
        }
    }
}

pub struct Tile {
    pub pixels: Pixels,
    pub state: TileState,
    /// `DropReason::Budget` outcomes seen for this mounted item since its last successful
    /// decode. Bounded by [`MAX_BUDGET_DROPS`] so a persistently under-budget executor cannot
    /// refetch and decode the same tile forever; a new tile starts at zero.
    pub budget_drops: u8,
}

pub(super) fn pixel_cost(target_px: u32) -> usize {
    let side = target_px.max(1) as usize;
    side.saturating_mul(side).saturating_mul(4).max(1)
}

/// Ids that leave the window: outside `keep`, or still-visible `Failed` tiles cleared by a
/// synced reload. Pure: the removal and its cancels happen in `Tiles::remove_dropped`.
pub(super) fn ids_to_drop(
    entries: &HashMap<i64, Tile>,
    keep: &HashSet<i64>,
    visible: &HashSet<i64>,
    clear_failed: bool,
) -> Vec<i64> {
    entries
        .iter()
        .filter(|(id, tile)| {
            !keep.contains(id) || (clear_failed && visible.contains(id) && tile.state == TileState::Failed)
        })
        .map(|(id, _)| *id)
        .collect()
}

pub fn backoff_delay(attempt: u8) -> f64 {
    (BACKOFF_BASE_SECS * f64::from(1u32 << attempt)).min(BACKOFF_CAP_SECS)
}

pub fn backoff_defer(attempt: u8, now: f64) -> TileState {
    TileState::Backoff {
        attempt,
        due: now + backoff_delay(attempt),
    }
}

pub fn backoff_or_fail(attempt: u8, now: f64) -> TileState {
    if attempt >= MAX_ATTEMPTS {
        return TileState::Failed;
    }
    TileState::Backoff {
        attempt: attempt + 1,
        due: now + backoff_delay(attempt),
    }
}
