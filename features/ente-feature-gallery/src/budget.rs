//! Decoded-thumbnail budget and target-size policy (PLAN D6, issue #10).
//!
//! The budget bounds decoded RGBA, not the visible set: a visible tile's sharp
//! size is fixed by the window (`tile pt × device scale`), and the official app
//! shows a stored thumbnail of at most 720 px for the same tile
//! (`web/packages/gallery/services/upload/thumbnail.ts:14`,
//! `maxThumbnailDimension`; `web/apps/photos/src/components/FileList.tsx:1289-1305`
//! draws it with `object-fit: cover` at the tile's CSS size, and
//! `web/packages/gallery/services/download-core.ts:129-172` requests no
//! DPR-scaled variant). Decoding below the displayed edge would therefore be
//! blurrier than Electron, so a viewport whose visible tiles need more than
//! [`ente_media::ACTIVE_BYTES`] gets exactly their bytes and closes the prefetch
//! ring. The cap scales with the window, never with scroll history: the visible
//! set is the rows the viewport reports, and its decoded bytes are exactly the
//! tiles drawn on screen.
//!
//! [`target_px`] rounds the displayed edge up to [`TARGET_STEP`] so a live resize
//! does not re-decode every visible tile: Rune re-fires `on_layout_tx` on moves
//! or resizes past half a point (`crates/rune/src/el/layout_watch.rs:109` at rev
//! `45e2375`). Below the official source edge the step never decodes under the
//! displayed edge; above it the cap intentionally stops at the source resolution,
//! which no tile can out-detail.

use ente_media::ACTIVE_BYTES;

/// Most tiles one window may name (the metadata entry bound from PR #4).
pub const ENTRY_BUDGET: usize = 4096;

/// The official app's stored thumbnail is at most this many pixels on its long
/// edge (`web/packages/gallery/services/upload/thumbnail.ts:14`,
/// `maxThumbnailDimension = 720`). A square decode target above it cannot show
/// more detail than Electron's source.
pub const OFFICIAL_THUMB_EDGE: u32 = 720;

/// Device-pixel step for decoded edges. A live window resize re-fires layout on
/// every change past half a point, so this is the reuse grain: at most one
/// re-decode per step of displayed growth, and at most `TARGET_STEP - 1` device
/// pixels above the displayed edge while below the official source cap.
pub const TARGET_STEP: u32 = 16;

/// Whether the gallery is actively scrolling/prefetching or at rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Active,
    Resting,
}

/// The decoded edge for a tile shown at `tile_pt` points and `scale` device
/// pixels per point: the next whole device pixel covering the display, rounded
/// up to [`TARGET_STEP`] and never above [`OFFICIAL_THUMB_EDGE`].
pub fn target_px(tile_pt: f32, scale: f32) -> u32 {
    let display = (tile_pt * scale.max(0.5))
        .ceil()
        .max(1.0)
        .min(OFFICIAL_THUMB_EDGE as f32) as u32;
    display.div_ceil(TARGET_STEP) * TARGET_STEP
}

/// Decoded RGBA bytes for a square [`target_px`] edge.
pub fn pixel_cost(target_px: u32) -> usize {
    let side = target_px.max(1) as usize;
    side.saturating_mul(side).saturating_mul(4).max(1)
}

/// One window's decoded-byte plan.
///
/// `cap` is the most the active working set may reserve; `ring` is how many
/// prefetch tiles fit under it after the visible set. On a high-DPI or very
/// large window `visible_bytes` can exceed [`ACTIVE_BYTES`]; the cap then equals
/// the visible set exactly and the ring is zero, so no visible tile waits for
/// bytes and no prefetched tile is decoded off screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveBudget {
    pub cap: usize,
    pub ring: usize,
}

impl ActiveBudget {
    /// Plans `visible_count` visible tiles costing `visible_bytes` in total, with
    /// one tile costing `cost`. `cost` is never zero (a window has at least one
    /// tile before it is planned); `max(1)` keeps a malformed zero from dividing.
    pub fn plan(activity: Activity, visible_bytes: usize, cost: usize, visible_count: usize) -> Self {
        let cap = match activity {
            Activity::Active => ACTIVE_BYTES.max(visible_bytes),
            Activity::Resting => visible_bytes,
        };
        let ring = match activity {
            Activity::Active => {
                (cap.saturating_sub(visible_bytes) / cost.max(1)).min(ENTRY_BUDGET.saturating_sub(visible_count))
            }
            Activity::Resting => 0,
        };
        Self { cap, ring }
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
