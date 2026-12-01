use ente_media::Rgba;
use ente_sync::Operation;

use super::*;
use crate::fixture;
use crate::tiles::{MAX_ATTEMPTS, MAX_PENDING, TileEffect, TileEvent, TileState, Tiles};

fn rgba(target_px: u32) -> Rgba {
    Rgba {
        width: target_px,
        height: target_px,
        pixels: vec![0; (target_px as usize) * (target_px as usize) * 4],
    }
}

fn fixture_model(n: usize) -> Model {
    let calendar = fixture::calendar();
    let items = fixture::library(n, &calendar);
    Model::new(Source::Fixture, calendar, items)
}

fn decode_jobs(fx: &[GalleryEffect]) -> Vec<(i64, u64)> {
    fx.iter()
        .filter_map(|e| match e {
            GalleryEffect::Decode(j) => Some((j.id, j.generation)),
            _ => None,
        })
        .collect()
}

fn rows(m: &Model) -> &[Row] {
    match &m.layout {
        LayoutState::Measured(l) => &l.rows,
        LayoutState::Unmeasured => &[],
    }
}

fn shown(n: usize) -> (Model, Vec<GalleryEffect>) {
    let mut m = fixture_model(n);
    let mut fx = step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    fx.extend(step(&mut m, GalleryEvent::VisibleRows(0..5)));
    (m, fx)
}

fn file(id: i64, micros: i64) -> File {
    File {
        id,
        title: format!("{id}.jpg"),
        creation_time: micros,
        kind: "image".into(),
        width: None,
        height: None,
        visibility: "visible".into(),
    }
}

fn engine_model() -> Model {
    Model::new(Source::Engine, fixture::calendar(), Vec::new())
}

fn signed_in() -> GalleryEvent {
    GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedIn {
        user_id: 1,
        resumed: true,
    }))
}

fn fetch_requests(fx: &[GalleryEffect]) -> Vec<i64> {
    fx.iter()
        .flat_map(|e| match e {
            GalleryEffect::RequestThumbnails { ids, .. } => ids.clone(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn nothing_is_requested_before_the_viewport_is_measured_and_reported() {
    let mut m = fixture_model(100);
    assert!(decode_jobs(&step(&mut m, GalleryEvent::VisibleRows(0..5))).is_empty());
    let fx = step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    assert!(
        !decode_jobs(&fx).is_empty(),
        "the remembered visible range is requested on measure"
    );
    assert!(!m.settled());
}

#[test]
fn a_pending_jump_scrolls_once_rows_exist() {
    let mut m = fixture_model(1000);
    m.jump = JumpState::Pending(0.5);
    assert!(step(&mut m, GalleryEvent::Frame).is_empty(), "no rows yet");
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    let fx = step(&mut m, GalleryEvent::Frame);
    let mid = rows(&m).len() / 2;
    assert!(matches!(&fx[..], [GalleryEffect::ScrollTo { key }] if *key == m.row_key(mid)));
    assert!(step(&mut m, GalleryEvent::Frame).is_empty(), "one-shot");
}

#[test]
fn row_keys_are_unique() {
    let (m, _) = shown(10_000);
    let keys: std::collections::HashSet<String> = (0..rows(&m).len()).map(|i| m.row_key(i)).collect();
    assert_eq!(keys.len(), rows(&m).len());
}

#[test]
fn target_px_rounds_up_to_64() {
    assert_eq!(target_px(199.8, 1.0), 256);
    assert_eq!(target_px(199.8, 2.0), 448);
    assert_eq!(target_px(114.25, 1.0), 128);
}

#[test]
fn signed_out_settles_without_a_measured_grid() {
    let mut m = engine_model();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedOut)),
    );
    assert!(matches!(m.layout, LayoutState::Unmeasured));
    assert!(m.settled());
}

#[test]
fn engine_feed_shows_cache_then_syncs_then_reloads() {
    let mut m = engine_model();
    assert_eq!(m.feed, FeedState::Connecting);
    let fx = step(&mut m, signed_in());
    assert!(matches!(fx[0], GalleryEffect::LoadTimeline { offset: 0 }));
    let page: Vec<File> = (0..PAGE as i64)
        .map(|i| file(5000 - i, 1_700_000_000_000_000 - i * 1_000_000))
        .collect();
    let fx = step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(page)));
    assert!(matches!(fx.as_slice(), [GalleryEffect::LoadTimeline { offset: 1000 }]));
    assert!(m.items.is_empty(), "items swap in when the list is complete");
    let fx = step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(vec![file(1, 0)])));
    assert!(fx.iter().any(|e| matches!(e, GalleryEffect::Sync)));
    assert_eq!(m.items.len(), 1001);
    assert_eq!(m.feed, FeedState::Syncing);
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 2,
            trash: 0,
        })),
    );
    assert!(matches!(fx.as_slice(), [GalleryEffect::LoadTimeline { offset: 0 }]));
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(9, 10), file(8, 5)])),
    );
    assert_eq!(m.feed, FeedState::Live);
    assert_eq!(m.items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![9, 8]);
}

#[test]
fn engine_errors_fail_only_the_phase_they_belong_to_and_retry_is_explicit() {
    for op in [Operation::Engine, Operation::Resume, Operation::ResumeReplica] {
        let mut c = engine_model();
        step(
            &mut c,
            GalleryEvent::Engine(EngineEvent::Error {
                operation: op,
                message: "connect failed".into(),
            }),
        );
        assert!(matches!(
            c.feed,
            FeedState::Failed {
                phase: FailedPhase::Connect,
                ..
            }
        ));
    }

    let mut m = engine_model();
    step(&mut m, signed_in());
    let media = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: Operation::Media,
            message: "x".into(),
        }),
    );
    assert!(media.is_empty());
    assert!(matches!(m.feed, FeedState::Loading { .. }));
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: Operation::Timeline,
            message: "disk".into(),
        }),
    );
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            phase: FailedPhase::CachedTimeline,
            ..
        }
    ));
    // Re-signing in restarts cached load.
    assert!(matches!(
        step(&mut m, signed_in())[0],
        GalleryEffect::LoadTimeline { offset: 0 }
    ));

    // RetrySync distinguishes Sync failure from post-SyncDone SyncedTimeline failure.
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(vec![file(1, 10)])));
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: Operation::SyncWorker,
            message: "worker".into(),
        }),
    );
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            phase: FailedPhase::Sync,
            ..
        }
    ));
    let sync_retry = step(&mut m, GalleryEvent::RetrySync);
    assert!(matches!(sync_retry[0], GalleryEffect::Sync));
    assert_eq!(m.feed, FeedState::Syncing);
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: Operation::Sync,
            message: "net".into(),
        }),
    );
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            phase: FailedPhase::Sync,
            ..
        }
    ));
    step(&mut m, GalleryEvent::RetrySync);
    assert_eq!(m.feed, FeedState::Syncing);

    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 1,
            trash: 0,
        })),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: Operation::Timeline,
            message: "db locked".into(),
        }),
    );
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            phase: FailedPhase::SyncedTimeline,
            ..
        }
    ));
    let tl_retry = step(&mut m, GalleryEvent::RetrySync);
    assert!(matches!(tl_retry[0], GalleryEffect::LoadTimeline { offset: 0 }));
    assert!(matches!(
        m.feed,
        FeedState::Loading {
            purpose: Purpose::Synced,
            offset: 0,
            ..
        }
    ));
}

#[test]
fn signing_out_clears_items_tiles_and_pixels() {
    let mut m = engine_model();
    step(&mut m, signed_in());
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(vec![file(7, 1)])));
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    step(&mut m, GalleryEvent::VisibleRows(0..3));
    assert!(!m.tiles.is_empty());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedOut)),
    );
    assert_eq!(m.feed, FeedState::SignedOut);
    assert!(m.items.is_empty() && m.tiles.is_empty());
    assert_eq!(m.tiles.reserved, 0);
    assert_eq!(rows(&m), &[Row::Title]);
    assert!(m.settled());
}

#[test]
fn thumbnail_failed_marks_tile_failed_and_retries_after_sync() {
    let mut m = engine_model();
    step(&mut m, signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(7, 2), file(6, 1)])),
    );
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    step(&mut m, GalleryEvent::VisibleRows(0..3));
    assert!(matches!(
        m.tiles.get(&7).map(|t| t.state),
        Some(TileState::Requested { generation: 0, .. })
    ));

    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailFailed {
            id: 7,
            generation: 9,
            message: "old".into(),
        }),
    );
    assert!(matches!(
        m.tiles.get(&7).map(|t| t.state),
        Some(TileState::Requested { generation: 0, .. })
    ));

    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailFailed {
            id: 7,
            generation: 0,
            message: "network".into(),
        }),
    );
    assert_eq!(m.tiles.get(&7).map(|t| t.state), Some(TileState::Failed));
    assert!(fetch_requests(&step(&mut m, GalleryEvent::VisibleRows(0..3))).is_empty());

    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 2,
            trash: 0,
        })),
    );
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(7, 2), file(6, 1)])),
    );
    assert_eq!(fetch_requests(&fx), vec![7]);
}

#[test]
fn sync_with_skipped_items_reloads_timeline_when_sync_done_arrives() {
    let mut m = engine_model();
    step(&mut m, signed_in());
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(Vec::new())));
    assert_eq!(m.feed, FeedState::Syncing);
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: Operation::Sync,
            message: "skipped 1 file".into(),
        }),
    );
    assert!(!fx.is_empty());
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            phase: FailedPhase::Sync,
            ..
        }
    ));

    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 1,
            trash: 0,
        })),
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, GalleryEffect::LoadTimeline { offset: 0 }))
    );
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(vec![file(10, 5)])));
    assert_eq!(m.feed, FeedState::Live);
    assert_eq!(m.items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![10]);
}

#[test]
fn sign_out_failed_clears_library_and_reports_logout_failure() {
    let mut m = engine_model();
    step(&mut m, signed_in());
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(vec![file(7, 1)])));
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignOutFailed)),
    );
    assert!(m.items.is_empty() && m.tiles.is_empty() && m.tiles.reserved == 0);
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            phase: FailedPhase::Logout,
            ..
        }
    ));
    assert!(m.settled());
}

#[test]
fn decoder_unavailable_is_terminal_and_stops_thumbnail_requests() {
    let mut m = fixture_model(50);
    let fx = step(&mut m, GalleryEvent::DecoderUnavailable("thread spawn failed".into()));
    assert!(fx.iter().any(|e| matches!(e, GalleryEffect::Rebuild)));
    assert!(matches!(m.feed, FeedState::DecoderUnavailable(_)));
    assert!(m.settled());
    assert_eq!(m.loading(), 0);

    let fx = step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    assert!(decode_jobs(&fx).is_empty());
    let fx = step(&mut m, GalleryEvent::VisibleRows(0..5));
    assert!(decode_jobs(&fx).is_empty());

    let fx = step(&mut m, GalleryEvent::DecoderReady);
    assert_eq!(m.feed, FeedState::Live);
    assert!(!decode_jobs(&fx).is_empty());
}

#[test]
fn scenario_5k_visible_admits_past_256_in_bounded_batches_and_settles() {
    // 380 sharp 192px visible tiles = 56_033_280 bytes (> 48 MiB ACTIVE ring cap).
    let mut tiles = Tiles::new(Source::Engine);
    let visible: Vec<i64> = (1..=380).collect();
    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring: (381..=500).collect(),
            target_px: 192,
        },
    );
    assert_eq!(tiles.window.len(), 380);
    let mut queue: Vec<_> = fx
        .into_iter()
        .flat_map(|e| match e {
            TileEffect::RequestThumbnails { ids, .. } => ids,
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(queue.len(), MAX_PENDING);
    while let Some(id) = queue.pop() {
        for e in tiles.step(
            0.0,
            TileEvent::ThumbReady {
                id,
                generation: tiles.generation,
                jpeg: vec![1],
            },
        ) {
            match e {
                TileEffect::RequestThumbnails { ids, .. } => queue.extend(ids),
                TileEffect::Decode(j) => {
                    for de in tiles.step(
                        0.0,
                        TileEvent::Decoded {
                            id: j.id,
                            generation: j.generation,
                            result: Ok(rgba(192)),
                        },
                    ) {
                        if let TileEffect::RequestThumbnails { ids, .. } = de {
                            queue.extend(ids);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let expected_bytes = 380 * 192 * 192 * 4;
    assert_eq!(
        (tiles.entries.len(), tiles.reserved, tiles.pending()),
        (380, expected_bytes, 0)
    );
    assert!(
        visible
            .iter()
            .all(|id| matches!(tiles.get(id).map(|t| t.state), Some(TileState::Ready { .. })))
    );
    tiles.step(1.0, TileEvent::Rest);
    assert_eq!((tiles.entries.len(), tiles.reserved), (380, expected_bytes));
}

#[test]
fn scenario_overscan_ping_pong_never_loops() {
    // 40 visible @ 512px = 40 MiB and 40 ring candidates -> ring_cap = 8 (exact 48 MiB cap).
    let mut tiles = Tiles::new(Source::Fixture);
    let (visible, ring): (Vec<i64>, Vec<i64>) = ((1..=40).collect(), (41..=80).collect());
    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring: ring.clone(),
            target_px: 512,
        },
    );
    assert_eq!((tiles.window.len(), tiles.reserved), (48, 16 * 1024 * 1024));
    let mut queue: Vec<_> = fx
        .into_iter()
        .filter_map(|e| match e {
            TileEffect::Decode(j) => Some(j),
            _ => None,
        })
        .collect();
    let mut decoded_count = 0usize;
    while let Some(job) = queue.pop() {
        decoded_count += 1;
        assert!(decoded_count <= 48, "overscan ping-pong emitted extra decodes");
        for e in tiles.step(
            0.0,
            TileEvent::Decoded {
                id: job.id,
                generation: job.generation,
                result: Ok(rgba(512)),
            },
        ) {
            if let TileEffect::Decode(next) = e {
                queue.push(next);
            }
        }
    }
    assert_eq!(
        (decoded_count, tiles.reserved, tiles.pending()),
        (48, 48 * 1024 * 1024, 0)
    );
    let rep = tiles.step(
        1.0,
        TileEvent::Viewport {
            visible,
            ring,
            target_px: 512,
        },
    );
    assert!(
        !rep.iter()
            .any(|e| matches!(e, TileEffect::Decode(_) | TileEffect::RequestThumbnails { .. }))
    );
    assert!(tiles.step(2.0, TileEvent::Wake).is_empty());
}

#[test]
fn scenario_overload_backoff_recovers_or_fails_after_max_attempts() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1, 2],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let fx = tiles.step(
        0.0,
        TileEvent::Overloaded {
            generation: 0,
            ids: vec![1, 2],
            overflowed: false,
        },
    );
    let due = fx
        .iter()
        .find_map(|e| match e {
            TileEffect::WakeAt(t) => Some(*t),
            _ => None,
        })
        .expect("backoff schedules WakeAt");
    assert!((due - 0.05).abs() < 1e-9);
    assert!(
        !tiles
            .step(due - 0.01, TileEvent::Wake)
            .iter()
            .any(|e| matches!(e, TileEffect::RequestThumbnails { .. }))
    );
    let retry = tiles.step(due, TileEvent::Wake);
    assert!(
        retry
            .iter()
            .any(|e| matches!(e, TileEffect::RequestThumbnails { ids, .. } if ids == &vec![1, 2]))
    );

    // Fetch success keeps attempt == 1 across ThumbReady -> DecodeRejected (CR r4753451712).
    tiles.step(
        due,
        TileEvent::ThumbReady {
            id: 2,
            generation: 0,
            jpeg: vec![1],
        },
    );
    assert!(matches!(
        tiles.get(&2).map(|e| e.state),
        Some(TileState::Decoding { attempt: 1, .. })
    ));
    tiles.step(
        due,
        TileEvent::DecodeRejected {
            generation: 0,
            ids: vec![2],
        },
    );
    assert!(
        matches!(tiles.get(&2).map(|e| e.state), Some(TileState::Backoff { attempt: 2, due: next }) if (next - (due + 0.1)).abs() < 1e-9)
    );

    tiles.step(
        due,
        TileEvent::ThumbReady {
            id: 1,
            generation: 0,
            jpeg: vec![1],
        },
    );
    tiles.step(
        due,
        TileEvent::Decoded {
            id: 1,
            generation: 0,
            result: Ok(rgba(64)),
        },
    );
    let mut t = tiles.next_wake().expect("tile 2 due");
    tiles.step(t, TileEvent::Wake);
    for _ in 2..=MAX_ATTEMPTS {
        tiles.step(
            t,
            TileEvent::Overloaded {
                generation: 0,
                ids: vec![2],
                overflowed: false,
            },
        );
        if let Some(next_due) = tiles.next_wake() {
            t = next_due;
            tiles.step(t, TileEvent::Wake);
        }
    }
    assert_eq!(tiles.get(&2).map(|e| e.state), Some(TileState::Failed));
    assert!(tiles.next_wake().is_none());
    assert_eq!(tiles.pending(), 0);
}

#[test]
fn scenario_rest_drops_ring_and_keeps_visible_within_idle_budget() {
    let mut tiles = Tiles::new(Source::Engine);
    let visible: Vec<i64> = (1..=10).collect();
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring: (11..=50).collect(),
            target_px: 256,
        },
    );
    assert_eq!((tiles.window.len(), tiles.reserved), (50, 50 * 256 * 256 * 4));
    for id in 1..=12 {
        tiles.step(
            0.0,
            TileEvent::ThumbReady {
                id,
                generation: 0,
                jpeg: vec![1],
            },
        );
        tiles.step(
            0.0,
            TileEvent::Decoded {
                id,
                generation: 0,
                result: Ok(rgba(256)),
            },
        );
    }
    let fx = tiles.step(1.0, TileEvent::Rest);
    assert_eq!(tiles.activity, Activity::Resting);
    assert_eq!((tiles.reserved, tiles.entries.len()), (10 * 256 * 256 * 4, 10));
    assert!(
        fx.iter()
            .any(|e| matches!(e, TileEffect::CancelThumbnails { generation: 1 }))
    );
    assert!(
        visible
            .iter()
            .all(|id| matches!(tiles.get(id).map(|t| t.state), Some(TileState::Ready { .. })))
    );
    assert!(tiles.step(2.0, TileEvent::Wake).is_empty());
}
