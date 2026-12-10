//! Budget and target policy tests (PLAN D6, issue #10): 1080p, 4K and 5K/6K/8K
//! layouts, plus a dense 5K scroll journey where no visible tile may disappear.

use std::collections::VecDeque;
use std::ops::Range;

use ente_media::{Decoded, Rgba};
use ente_sync::Event as EngineEvent;

use super::*;
use crate::layout::Grid;
use crate::machine::{GalleryEffect, GalleryEvent, LayoutState, Model, Source, step};
use crate::tiles::TileState;
use crate::{Item, fixture};

const ACTIVE_LIMIT: usize = 48 * 1024 * 1024;

/// One screen: list width in points (window minus rail and card inset), device
/// scale, and the list height the viewport reports (window minus the 76 pt top
/// bar). The dense library puts every item on one day, so the visible rows are
/// the worst case for a screen: date row plus full tile rows.
struct Screen {
    width: f32,
    scale: f32,
    height: f32,
    columns: usize,
    target: u32,
    visible: usize,
}

fn dense(height: f32, width: f32, scale: f32, items: usize) -> (Model, Range<usize>) {
    let calendar = fixture::calendar();
    let day = calendar.today();
    let items: Vec<Item> = (1..=items as i64)
        .map(|id| Item {
            owner_id: 0,
            id,
            creation_time: id,
            day,
            kind: crate::FileKind::Image,
        })
        .collect();
    let mut model = Model::new(Source::Engine, calendar, items);
    step(&mut model, GalleryEvent::Resized { width, scale });
    let range = visible_range(&model, height);
    (model, range)
}

/// The rows intersecting `offset..offset + height` (Rune's `visible_range`).
fn rows_between(model: &Model, offset: f32, height: f32) -> Range<usize> {
    let LayoutState::Measured(layout) = &model.layout else {
        panic!("layout must be measured");
    };
    let mut top = 0.0;
    let mut start = None;
    let mut end = 0;
    for (i, row) in layout.rows.iter().enumerate() {
        let bottom = top + row.height(&layout.grid);
        if start.is_none() && bottom > offset {
            start = Some(i);
        }
        if top >= offset + height {
            break;
        }
        end = i + 1;
        top = bottom;
    }
    start.unwrap_or(end)..end
}

fn visible_range(model: &Model, height: f32) -> Range<usize> {
    rows_between(model, 0.0, height)
}

struct Harness {
    model: Model,
}

impl Harness {
    fn at(screen: &Screen, items: usize) -> (Self, Range<usize>) {
        let (model, range) = dense(screen.height, screen.width, screen.scale, items);
        (Self { model }, range)
    }

    /// Feeds one event through the real gallery step and answers every fetch and
    /// decode it emits. Returns the ids asked to fetch by this event, before they
    /// were answered.
    fn pump(&mut self, event: GalleryEvent) -> Vec<i64> {
        let mut queue = VecDeque::from([event]);
        let mut fetched = Vec::new();
        let mut dispatched = 0usize;
        while let Some(event) = queue.pop_front() {
            dispatched += 1;
            assert!(dispatched <= 20_000, "pump did not quiesce; last={event:?}");
            for effect in step(&mut self.model, event) {
                match effect {
                    GalleryEffect::RequestThumbnails { requests, generation } => {
                        for request in requests {
                            fetched.push(request.id);
                            queue.push_back(GalleryEvent::Engine(EngineEvent::ThumbnailReady {
                                id: request.id,
                                generation,
                                token: request.token,
                                jpeg: vec![1],
                                owner: ente_sync::ThumbOwner::default(),
                            }));
                        }
                    }
                    GalleryEffect::Decode(job) => {
                        queue.push_back(GalleryEvent::Decoded(Decoded {
                            id: job.id,
                            generation: job.generation,
                            token: job.token,
                            result: Ok(Rgba {
                                width: 1,
                                height: 1,
                                pixels: vec![0; 4],
                            }),
                        }));
                    }
                    GalleryEffect::LoadTimeline { .. }
                    | GalleryEffect::Sync { .. }
                    | GalleryEffect::CancelThumbnails { .. }
                    | GalleryEffect::CancelDecodes { .. }
                    | GalleryEffect::DecodeGeneration(_)
                    | GalleryEffect::Paint { .. }
                    | GalleryEffect::ScrollTo { .. }
                    | GalleryEffect::WakeAt(_)
                    | GalleryEffect::Rebuild => {}
                }
            }
        }
        fetched
    }

    fn visible_ids(&mut self, range: Range<usize>) -> Vec<i64> {
        let LayoutState::Measured(layout) = &self.model.layout else {
            panic!("layout must be measured");
        };
        range
            .flat_map(|r| layout.rows[r].items())
            .map(|i| self.model.items[i].id)
            .collect()
    }

    fn ready(&self, ids: &[i64]) -> bool {
        ids.iter().all(|id| {
            matches!(
                self.model.tiles.get(id).map(|t| &t.state),
                Some(TileState::Ready { .. })
            )
        })
    }

    fn present(&self, ids: &[i64]) -> bool {
        ids.iter().all(|id| self.model.tiles.get(id).is_some())
    }

    fn cap(&self) -> usize {
        ACTIVE_LIMIT.max(self.model.tiles.visible_bytes)
    }
}

const FHD: Screen = Screen {
    width: 1824.0,
    scale: 1.0,
    height: 1004.0,
    columns: 9,
    target: 208,
    visible: 45,
};
const UHD2: Screen = Screen {
    width: 1824.0,
    scale: 2.0,
    height: 1004.0,
    columns: 9,
    target: 400,
    visible: 45,
};
const FIVE_K2: Screen = Screen {
    width: 2464.0,
    scale: 2.0,
    height: 1364.0,
    columns: 13,
    target: 368,
    visible: 91,
};
const SIX_K2: Screen = Screen {
    width: 2912.0,
    scale: 2.0,
    height: 1616.0,
    columns: 15,
    target: 384,
    visible: 120,
};

#[test]
fn target_px_never_decodes_below_the_displayed_edge_or_above_the_official_source() {
    for screen in [&FHD, &UHD2, &FIVE_K2, &SIX_K2] {
        let grid = Grid::for_width(screen.width);
        assert_eq!(grid.columns, screen.columns, "columns at width {}", screen.width);
        assert_eq!(target_px(grid.tile, screen.scale), screen.target);
        let display = (grid.tile * screen.scale).ceil() as u32;
        let target = target_px(grid.tile, screen.scale);
        assert!(target >= display, "target {target} < displayed {display}");
        assert!(
            target - display < TARGET_STEP,
            "target {target} is more than one step above displayed {display}"
        );
        assert!(target <= OFFICIAL_THUMB_EDGE);
    }
    // Above the official source edge the decode stops at 720: the official tile
    // draws from a max-720 source (`thumbnail.ts:14`), so more pixels cannot show
    // more detail in a 5x tile.
    assert_eq!(target_px(180.0, 5.0), OFFICIAL_THUMB_EDGE);
}

#[test]
fn five_k_at_two_x_fits_the_active_budget_with_a_full_grid() {
    let (mut harness, range) = Harness::at(&FIVE_K2, 400);
    let visible = harness.visible_ids(range.clone());
    assert_eq!(visible.len(), FIVE_K2.visible, "7 tile rows x 13 columns");
    let cost = pixel_cost(FIVE_K2.target);
    let visible_bytes = visible.len() * cost;
    // Literal: 91 tiles at 368 x 368 RGBA = 49_294_336 bytes, below 48 MiB.
    assert_eq!((cost, visible_bytes), (368 * 368 * 4, 49_294_336));
    assert!(visible_bytes < ACTIVE_LIMIT, "a dense 5K grid must fit PLAN D6");

    harness.pump(GalleryEvent::VisibleRows(range));
    assert_eq!(harness.model.tiles.visible_bytes, visible_bytes);
    assert!(harness.present(&visible));
    assert_eq!(harness.model.tiles.window.len(), visible.len() + 1, "one ring tile");
    assert_eq!(harness.model.tiles.reserved(), visible_bytes + cost, "one ring tile");
    assert!(harness.model.tiles.reserved() <= ACTIVE_LIMIT);
    assert!(harness.ready(&visible));
}

#[test]
fn six_k_at_two_x_scales_the_cap_to_the_visible_set_and_closes_the_ring() {
    let (mut harness, range) = Harness::at(&SIX_K2, 400);
    let visible = harness.visible_ids(range.clone());
    assert_eq!(visible.len(), SIX_K2.visible, "8 tile rows x 15 columns");
    let cost = pixel_cost(SIX_K2.target);
    let visible_bytes = visible.len() * cost;
    assert_eq!(visible_bytes, 120 * 384 * 384 * 4);
    assert!(visible_bytes > ACTIVE_LIMIT);

    harness.pump(GalleryEvent::VisibleRows(range));
    // The cap is exactly the visible set: every on-screen tile is admitted at its
    // displayed resolution and no ring tile is decoded off screen.
    assert_eq!(
        ActiveBudget::plan(Activity::Active, visible_bytes, cost, visible.len()),
        ActiveBudget {
            cap: visible_bytes,
            ring: 0
        }
    );
    assert_eq!(harness.model.tiles.visible_bytes, visible_bytes);
    assert_eq!(harness.model.tiles.reserved(), visible_bytes);
    assert_eq!(
        harness.model.tiles.window.len(),
        visible.len(),
        "no ring id is even listed when the visible set exceeds the active budget"
    );
    assert!(harness.model.tiles.reserved() <= harness.cap());
    assert!(harness.present(&visible));
    assert!(harness.ready(&visible));
}

#[test]
fn visible_tiles_that_fit_keep_the_active_budget_and_fill_the_ring() {
    for screen in [&FHD, &UHD2] {
        let (mut harness, range) = Harness::at(screen, 400);
        let visible = harness.visible_ids(range.clone());
        assert_eq!(visible.len(), screen.visible);
        harness.pump(GalleryEvent::VisibleRows(range));
        assert_eq!(
            harness.model.tiles.visible_bytes,
            visible.len() * pixel_cost(screen.target)
        );
        assert!(harness.model.tiles.visible_bytes < ACTIVE_LIMIT);
        // The ring fills the remainder of the active budget; nothing is left out.
        assert_eq!(
            harness.model.tiles.reserved() / pixel_cost(screen.target),
            ACTIVE_LIMIT / pixel_cost(screen.target),
            "{} px",
            screen.target
        );
        assert!(harness.model.tiles.reserved() <= ACTIVE_LIMIT);
        assert!(harness.ready(&visible));
    }
}

#[test]
fn rest_drops_the_scaled_ring_and_keeps_exactly_the_visible_set() {
    let (mut harness, range) = Harness::at(&FHD, 400);
    let visible = harness.visible_ids(range.clone());
    harness.pump(GalleryEvent::VisibleRows(range));
    assert!(harness.model.tiles.len() > visible.len(), "the ring filled");
    let visible_bytes = harness.model.tiles.visible_bytes;
    harness.pump(GalleryEvent::Rest);
    assert_eq!(harness.model.tiles.reserved(), visible_bytes);
    assert_eq!(harness.model.tiles.len(), visible.len());
    assert!(harness.ready(&visible));
    assert!(harness.model.tiles.reserved() <= visible_bytes);
}

#[test]
fn five_k_scroll_journey_never_drops_or_re_requests_a_visible_tile() {
    let (mut harness, first) = Harness::at(&FIVE_K2, 600);
    let mut range = first;
    harness.pump(GalleryEvent::VisibleRows(range.clone()));
    let mut before = harness.visible_ids(range.clone());
    assert!(harness.ready(&before));
    let grid = match &harness.model.layout {
        LayoutState::Measured(layout) => layout.grid,
        LayoutState::Unmeasured => panic!("layout must be measured"),
    };
    let row = grid.tile_row();

    // Scroll one tile row (13 tiles) at a time for twelve rows, through the ring
    // and past it. Every still-visible tile must keep its pixels and must not be
    // fetched again; every entering tile must become Ready without a gap.
    for step in 1..=12 {
        range = rows_between(&harness.model, step as f32 * row, FIVE_K2.height);
        let after = harness.visible_ids(range.clone());
        let overlap: Vec<i64> = after.iter().copied().filter(|id| before.contains(id)).collect();
        assert!(overlap.len() >= 78, "one 13-column row leaves per step");

        let fetched = harness.pump(GalleryEvent::VisibleRows(range.clone()));
        assert!(
            overlap.iter().all(|id| !fetched.contains(id)),
            "a retained visible tile was fetched again: {fetched:?}"
        );
        assert!(harness.present(&after), "a visible tile disappeared");
        assert!(harness.ready(&after), "a visible tile never settled");
        assert!(
            harness.model.tiles.reserved() <= harness.cap(),
            "reserved {} > cap {}",
            harness.model.tiles.reserved(),
            harness.cap()
        );
        // A scrolled 5K viewport has no title/date rows left: eight tile rows
        // (104 tiles) need 56_336_384 bytes at the displayed 368 px edge, below
        // one 5120x2880 window framebuffer (58_982_400 bytes). The cap is exactly
        // that visible set; no ring tile is decoded off screen.
        assert!(
            harness.model.tiles.reserved() <= 56_336_384,
            "the active set must stay below one window framebuffer"
        );
        before = after;
    }
}
