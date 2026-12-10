//! Thumbnail answers through the production call site (issue #134): consumer-identity
//! routing (the gallery timeline and the albums overview share one engine queue, so the
//! gallery steps only its own owner's answers) and burst saturation (no visible tile
//! moves toward failure under a full-window answer burst).
//!
//! Fixture and unlinked galleries have no owner and accept everything they are fed.
#![forbid(unsafe_code)]

use super::*;
use crate::fixture;
use crate::machine::{Model, TileState};
use crate::services::Services;
use ente_sync::Event as EngineEvent;
use ente_sync::auth::AuthState;
use rune::Waker;

fn timeline_file(id: i64) -> ente_store::File {
    ente_store::File {
        owner_id: 0,
        id,
        title: format!("{id}.jpg"),
        creation_time: 1_764_590_400_000_000,
        kind: "image".into(),
        width: None,
        height: None,
        visibility: "visible".into(),
    }
}

#[test]
fn foreign_thumbnail_owner_answers_are_ignored_at_handle() {
    // The albums overview shares the engine queue: its answers carry its own owner and
    // must not step this gallery's tiles, even naming a live attempt.
    use ente_sync::{Config, Engine};
    let dir = tempfile::tempdir().expect("temporary profile");
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    let engine = Engine::start(config, std::sync::Arc::new(|| ())).expect("engine starts");
    let handle = engine.handle();
    let foreign = handle.thumb_owner();
    let mut gallery = Gallery::library(fixture::calendar()).with_manual_decoder();
    let waker: Waker = std::sync::Arc::new(|| {});
    gallery.start(&waker);
    gallery.link_engine(handle.clone());
    let mine = gallery.services.thumb_owner().expect("linked");
    assert_ne!(mine, foreign);
    gallery.handle(
        GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedIn {
            user_id: 1,
            resumed: true,
        })),
        None,
    );
    gallery.handle(
        GalleryEvent::Engine(EngineEvent::Timeline(vec![timeline_file(1)])),
        None,
    );
    gallery.handle(
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
        None,
    );
    let rows = match &gallery.model.layout {
        machine::LayoutState::Measured(l) => l.rows.len(),
        machine::LayoutState::Unmeasured => panic!("resized gallery measures"),
    };
    gallery.handle(GalleryEvent::VisibleRows(0..rows), None);
    let (id, generation, token) = gallery
        .model
        .tiles
        .iter()
        .filter_map(|(id, tile)| match &tile.state {
            TileState::Requested { generation, token, .. } => Some((*id, *generation, *token)),
            _ => None,
        })
        .next()
        .expect("the visible tile is requested");
    let jpeg = ente_media::synthetic::jpeg(id as u64);
    // A foreign owner's answer for the live attempt changes nothing and paints no frame.
    assert!(!gallery.handle(
        GalleryEvent::Engine(EngineEvent::ThumbnailReady {
            id,
            generation,
            token,
            jpeg: jpeg.clone(),
            owner: foreign,
        }),
        None,
    ));
    assert!(
        matches!(
            gallery.model.tiles.get(&id).map(|tile| &tile.state),
            Some(TileState::Requested { .. })
        ),
        "the live attempt survives the foreign answer"
    );
    // The own owner's answer advances the tile to its decode.
    gallery.handle(
        GalleryEvent::Engine(EngineEvent::ThumbnailReady {
            id,
            generation,
            token,
            jpeg,
            owner: mine,
        }),
        None,
    );
    assert!(
        matches!(
            gallery.model.tiles.get(&id).map(|tile| &tile.state),
            Some(TileState::Decoding { .. })
        ),
        "the live attempt consumes its own answer"
    );
    engine.shutdown().expect("engine stops");
}

#[test]
fn burst_of_300_ready_answers_never_moves_a_visible_tile_toward_failed() {
    use std::sync::Arc;

    // Same day so all 300 items sit in 60 tile rows (62 rows total) and are visible at once.
    let batch_files: Vec<ente_store::File> = (1..=300)
        .map(|id| ente_store::File {
            owner_id: 0,
            id,
            title: format!("{id}.jpg"),
            creation_time: 1_764_590_400_000_000,
            kind: "image".into(),
            width: None,
            height: None,
            visibility: "visible".into(),
        })
        .collect();
    let jpeg = ente_media::synthetic::jpeg(1);

    // Route Decode/DecodeGeneration/Paint through real Services + ManualDecodePool while stubbing
    // only the network Engine's RequestThumbnails queue.
    fn dispatch(
        model: &mut Model,
        services: &mut Services,
        pending_fetches: &mut Vec<(i64, u64, u64)>,
        event: GalleryEvent,
    ) {
        let mut queue = vec![event];
        while let Some(ev) = queue.pop() {
            let mut local = Vec::new();
            for fx in step(model, ev) {
                match fx {
                    machine::GalleryEffect::RequestThumbnails { requests, generation } => {
                        pending_fetches.extend(requests.into_iter().map(|r| (r.id, generation, r.token)));
                    }
                    machine::GalleryEffect::CancelThumbnails { .. }
                    | machine::GalleryEffect::LoadTimeline { .. }
                    | machine::GalleryEffect::Sync { .. } => {}
                    other => local.push(other),
                }
            }
            let (_, more) = services.run(local, model.now, None);
            queue.extend(more);
        }
    }

    // Listed edges are 160 px at 0.75x and 256 px at 1.25x under the 16 px
    // budget step; only the latter's 300 x 256 px burst exceeds the pool.
    for (scale, expect_full) in [(0.75f32, false), (1.25f32, true)] {
        let waker: Waker = Arc::new(|| {});
        let mut model = Model::new(Source::Engine, fixture::calendar(), Vec::new());
        let mut services = Services::new();
        services.set_executor_factory(|wake| Ok(ente_media::ManualDecodePool::new(512, wake)));
        for ev in services.start(&waker) {
            dispatch(&mut model, &mut services, &mut Vec::new(), ev);
        }
        let mut pending_fetches = Vec::new();
        dispatch(
            &mut model,
            &mut services,
            &mut pending_fetches,
            GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedIn {
                user_id: 1,
                resumed: true,
            })),
        );
        dispatch(
            &mut model,
            &mut services,
            &mut pending_fetches,
            GalleryEvent::Engine(EngineEvent::Timeline(batch_files.clone())),
        );
        dispatch(
            &mut model,
            &mut services,
            &mut pending_fetches,
            GalleryEvent::Resized { width: 1063.0, scale },
        );
        dispatch(
            &mut model,
            &mut services,
            &mut pending_fetches,
            GalleryEvent::VisibleRows(0..62),
        );

        // Deliver all 300 ThumbnailReady answers in a burst before draining the pool.
        let mut sent = 0usize;
        while sent < 300 {
            let batch = std::mem::take(&mut pending_fetches);
            assert!(!batch.is_empty(), "stalled after {sent}/300 ready answers");
            for (id, generation, token) in batch {
                dispatch(
                    &mut model,
                    &mut services,
                    &mut pending_fetches,
                    GalleryEvent::Engine(EngineEvent::ThumbnailReady {
                        id,
                        generation,
                        token,
                        jpeg: jpeg.clone(),
                        owner: ente_sync::ThumbOwner::default(),
                    }),
                );
                sent += 1;
            }
        }

        let saw_backpressure = model
            .tiles
            .iter()
            .any(|(_, t)| matches!(t.state, TileState::Backoff { .. } | TileState::DecodeHeld { .. }));
        if !expect_full {
            assert!(
                !saw_backpressure,
                "160px burst of 300 (~29 MiB) should fit in pool without backpressure"
            );
        } else {
            assert!(
                saw_backpressure,
                "256px burst of 300 (75 MiB) should trigger DecodePool::Full"
            );
        }

        for _ in 0..20 {
            for (_, tile) in model.tiles.iter() {
                match &tile.state {
                    TileState::Failed => panic!("visible tile failed after burst"),
                    TileState::Requested { attempt, .. }
                    | TileState::DecodeHeld { attempt, .. }
                    | TileState::Decoding { attempt, .. }
                    | TileState::Deferred { attempt }
                    | TileState::Backoff { attempt, .. } => {
                        assert_eq!(*attempt, 0, "pool backpressure incremented attempt: {:?}", tile.state);
                    }
                    TileState::Ready { .. } => {}
                }
            }
            services.drive_decodes();
            assert_eq!(services.decoding(), 0);
            for ev in services.drain() {
                dispatch(&mut model, &mut services, &mut pending_fetches, ev);
            }
            if model.loading() == 0 {
                break;
            }
            if let Some(due) = model.tiles.next_wake() {
                model.now = model.now.max(due);
                dispatch(&mut model, &mut services, &mut pending_fetches, GalleryEvent::Wake);
                let batch = std::mem::take(&mut pending_fetches);
                for (id, generation, token) in batch {
                    dispatch(
                        &mut model,
                        &mut services,
                        &mut pending_fetches,
                        GalleryEvent::Engine(EngineEvent::ThumbnailReady {
                            id,
                            generation,
                            token,
                            jpeg: jpeg.clone(),
                            owner: ente_sync::ThumbOwner::default(),
                        }),
                    );
                }
            }
        }

        assert_eq!(model.tiles.ready_count(), 300, "scale={scale}");
        assert_eq!(model.loading(), 0, "scale={scale}");
    }
}
