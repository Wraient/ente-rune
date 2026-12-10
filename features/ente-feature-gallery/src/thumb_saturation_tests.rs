//! Saturated-decoder fixture (issue #17): counts fake-engine fetches per tile.
//!
//! A real [`Services`] with a real [`ente_media::ManualDecodePool`] of one queued job stands in
//! for the decode pool; the fake engine answers every `RequestThumbnails` batch. Before issue
//! #17's fix, `DecodeFull` moved the tile to `Backoff` and dropped its fetched bytes, so every
//! backoff wake fetched the same thumbnail again. The fixed machine keeps the payload and retries
//! the decode when capacity frees, so each tile is fetched exactly once.

use std::collections::HashMap;
use std::sync::Arc;

use ente_media::ManualDecodePool;
use rune::Waker;

use crate::Item;
use crate::fixture;
use crate::machine::{GalleryEffect, GalleryEvent, LayoutState, Model, Source, TileState};
use crate::services::Services;

struct Harness {
    model: Model,
    services: Services,
    /// Fake-engine answers owed to the machine: `(id, generation, token)`.
    pending: Vec<(i64, u64, u64)>,
    fetches: HashMap<i64, usize>,
    total_fetches: usize,
}

impl Harness {
    fn new(tiles: i64) -> Self {
        Self::with_encoded_budget(tiles, None)
    }

    fn with_encoded_budget(tiles: i64, max_queued_bytes: Option<usize>) -> Self {
        let calendar = fixture::calendar();
        let day = calendar.today();
        let items = (1..=tiles)
            .map(|id| Item {
                owner_id: 0,
                id,
                creation_time: id,
                day,
                kind: crate::FileKind::Image,
            })
            .collect();
        let model = Model::new(Source::Engine, calendar, items);
        let mut services = Services::new();
        // One queued decode is the whole saturated pool: every other submit is `Full`.
        services.set_executor_factory(move |wake| match max_queued_bytes {
            Some(max_queued_bytes) => Ok(ManualDecodePool::with_limits(
                1,
                max_queued_bytes,
                ente_media::MAX_RESULT_BYTES,
                wake,
            )),
            None => Ok(ManualDecodePool::new(1, wake)),
        });
        let waker: Waker = Arc::new(|| {});
        let mut harness = Self {
            model,
            services,
            pending: Vec::new(),
            fetches: HashMap::new(),
            total_fetches: 0,
        };
        for event in harness.services.start(&waker) {
            harness.dispatch(event);
        }
        harness
    }

    /// Feeds one event through the real gallery `step` and services, capturing `RequestThumbnails`
    /// for the fake engine instead of sending them to a real one.
    fn dispatch(&mut self, event: GalleryEvent) {
        const MAX_DISPATCH_EVENTS: usize = 4096;
        let mut queue = vec![event];
        let mut dispatched = 0usize;
        while let Some(event) = queue.pop() {
            dispatched += 1;
            assert!(
                dispatched <= MAX_DISPATCH_EVENTS,
                "dispatch did not quiesce after {dispatched} events; last={event:?} \
                 pending={} decoding={} fetches={}",
                self.model.tiles.pending(),
                self.services.decoding(),
                self.total_fetches
            );
            let mut local = Vec::new();
            for effect in crate::machine::step(&mut self.model, event) {
                match effect {
                    GalleryEffect::RequestThumbnails { requests, generation } => {
                        for request in requests {
                            *self.fetches.entry(request.id).or_insert(0) += 1;
                            self.total_fetches += 1;
                            self.pending.push((request.id, generation, request.token));
                        }
                    }
                    GalleryEffect::CancelThumbnails { .. }
                    | GalleryEffect::LoadTimeline { .. }
                    | GalleryEffect::Sync { .. }
                    | GalleryEffect::ScrollTo { .. } => {}
                    other => local.push(other),
                }
            }
            let (_, more) = self.services.run(local, self.model.now, None);
            queue.extend(more);
        }
    }

    fn layout(&mut self) {
        self.dispatch(GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        });
        let rows = match &self.model.layout {
            LayoutState::Measured(layout) => layout.rows.len(),
            LayoutState::Unmeasured => panic!("layout must measure"),
        };
        self.dispatch(GalleryEvent::VisibleRows(0..rows));
    }

    fn answer_fetches(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for (id, generation, token) in pending {
            self.dispatch(GalleryEvent::Engine(ente_sync::Event::ThumbnailReady {
                id,
                generation,
                token,
                jpeg: ente_media::synthetic::jpeg(id as u64),
                owner: ente_sync::ThumbOwner::default(),
            }));
        }
    }

    fn run_decodes(&mut self) {
        const MAX_DECODE_DRIVES: usize = 1024;
        let mut drives = 0usize;
        while self.services.drive_decodes() > 0 {
            drives += 1;
            assert!(
                drives <= MAX_DECODE_DRIVES,
                "decode drive did not quiesce after {drives} rounds: pending={} decoding={} fetches={}",
                self.model.tiles.pending(),
                self.services.decoding(),
                self.total_fetches
            );
            for event in self.services.drain() {
                self.dispatch(event);
            }
        }
        for event in self.services.drain() {
            self.dispatch(event);
        }
    }

    fn settle(&mut self) {
        for _ in 0..64 {
            self.answer_fetches();
            self.run_decodes();
            if self.model.tiles.pending() == 0 {
                return;
            }
            if let Some(due) = self.model.tiles.next_wake() {
                self.model.now = self.model.now.max(due);
                self.dispatch(GalleryEvent::Wake);
            } else {
                assert!(
                    self.services.decoding() > 0,
                    "no wake, no decoder work, and {} tiles still pending (held payload stalled)",
                    self.model.tiles.pending()
                );
            }
        }
        panic!("gallery never settled");
    }
}

#[test]
fn saturated_decoder_fetches_each_tile_once() {
    let mut harness = Harness::new(8);
    harness.layout();
    harness.answer_fetches();
    harness.settle();

    assert_eq!(harness.model.tiles.ready_count(), 8);
    assert_eq!(harness.model.tiles.pending(), 0);
    assert!(
        harness.model.tiles.next_wake().is_none(),
        "settled gallery must not arm a backoff timer"
    );
    assert_eq!(
        harness.fetches.len(),
        8,
        "every visible tile must be fetched: {:?}",
        harness.fetches
    );
    assert_eq!(
        harness.total_fetches, 8,
        "each tile must be fetched exactly once under decoder saturation; fetches per tile: {:?}",
        harness.fetches
    );
    println!("fetches per tile: {:?}", harness.fetches);
    assert!(
        harness.fetches.values().all(|&n| n == 1),
        "per-tile fetch count: {:?}",
        harness.fetches
    );
}

#[test]
fn an_empty_executor_too_small_for_the_payload_terminalizes_the_tile() {
    // A 1-byte encoded budget is below every fetched thumbnail, even with nothing queued.
    let mut harness = Harness::with_encoded_budget(1, Some(1));
    harness.layout();
    harness.answer_fetches();

    assert_eq!(harness.fetches.len(), 1);
    assert_eq!(
        harness.model.tiles.pending(),
        0,
        "a permanent pool misfit must not leave the tile waiting for an answer"
    );
    assert_eq!(harness.model.tiles.held_count(), 0);
    assert!(
        matches!(harness.model.tiles.get(&1).map(|t| &t.state), Some(TileState::Failed)),
        "the tile takes the deterministic TooLarge path: {:?}",
        harness.model.tiles.get(&1).map(|t| &t.state)
    );
    assert!(
        harness.model.tiles.next_wake().is_none(),
        "Failed is terminal with no timer or refetch loop"
    );
}
