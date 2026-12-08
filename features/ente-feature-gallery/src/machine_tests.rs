use ente_sync::Operation;

use super::*;
use crate::fixture;
use crate::tiles::TileState;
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

pub(super) fn file(id: i64, micros: i64) -> ente_store::File {
    ente_store::File {
        id,
        title: format!("{id}.jpg"),
        creation_time: micros,
        kind: "image".into(),
        width: None,
        height: None,
        visibility: "visible".into(),
    }
}

pub(super) fn engine_model() -> Model {
    Model::new(Source::Engine, fixture::calendar(), Vec::new())
}

pub(super) fn signed_in() -> GalleryEvent {
    GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedIn {
        user_id: 1,
        resumed: true,
    }))
}

fn fetch_requests(fx: &[GalleryEffect]) -> Vec<i64> {
    fx.iter()
        .flat_map(|e| match e {
            GalleryEffect::RequestThumbnails { requests, .. } => requests.iter().map(|r| r.id).collect(),
            _ => Vec::new(),
        })
        .collect()
}

fn token_of(m: &Model, id: i64) -> u64 {
    match m.tiles.get(&id).map(|t| t.state.clone()) {
        Some(TileState::Requested { token, .. } | TileState::Decoding { token, .. }) => token,
        other => panic!("tile {id} has no in-flight token: {other:?}"),
    }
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
fn target_px_tracks_displayed_pixels_in_16_px_steps() {
    assert_eq!((target_px(199.8, 1.0), target_px(199.8, 2.0)), (208, 400));
    assert_eq!(target_px(114.25, 1.0), 128);
    assert_eq!(target_px(180.0, 5.0), 720, "never above the official 720 px source");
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
    let page: Vec<ente_store::File> = (0..PAGE as i64)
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
            operation: Operation::MediaWorker,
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
    assert_eq!(m.tiles.reserved(), 0);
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
        m.tiles.get(&7).map(|t| t.state.clone()),
        Some(TileState::Requested { generation: 0, .. })
    ));

    let tok7 = token_of(&m, 7);
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailFailed {
            id: 7,
            generation: 9,
            token: tok7,
            message: "old".into(),
        }),
    );
    assert!(matches!(
        m.tiles.get(&7).map(|t| t.state.clone()),
        Some(TileState::Requested { generation: 0, .. })
    ));

    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailFailed {
            id: 7,
            generation: 0,
            token: tok7,
            message: "network".into(),
        }),
    );
    assert_eq!(m.tiles.get(&7).map(|t| t.state.clone()), Some(TileState::Failed));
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
    assert!(m.items.is_empty() && m.tiles.is_empty() && m.tiles.reserved() == 0);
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
fn timeline_prune_cancels_removed_decode_by_id_without_generation_churn() {
    let mut m = engine_model();
    step(&mut m, signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(7, 3), file(6, 2), file(5, 1)])),
    );
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    step(&mut m, GalleryEvent::VisibleRows(0..3));
    // Move tile 7 into Decoding (in decode pool) and give tile 6 an overload retry so its attempt is 1.
    let (tok7, tok6) = (token_of(&m, 7), token_of(&m, 6));
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailReady {
            id: 7,
            generation: 0,
            token: tok7,
            jpeg: vec![1],
        }),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailsOverloaded {
            generation: 0,
            requests: vec![TileToken { id: 6, token: tok6 }],
            overflowed: false,
            watermark: 0,
        }),
    );
    m.now = m.tiles.next_wake().expect("tile 6 backoff");
    step(&mut m, GalleryEvent::Wake);
    assert!(matches!(
        m.tiles.get(&7).map(|t| t.state.clone()),
        Some(TileState::Decoding { generation: 0, .. })
    ));
    assert!(matches!(
        m.tiles.get(&6).map(|t| t.state.clone()),
        Some(TileState::Requested {
            generation: 0,
            attempt: 1,
            ..
        })
    ));

    // Sync deletes tile 7 while 7 is Decoding and 5, 6 remain Requested.
    let tok7 = token_of(&m, 7);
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
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(6, 2), file(5, 1)])),
    );
    // Issue #18: only the removed decode is cancelled, by id; retained tiles keep
    // their fetch at the same generation, so nothing is re-requested.
    assert_eq!(m.tiles.generation(), 0);
    assert!(m.tiles.get(&7).is_none(), "deleted tile must be removed");
    assert_eq!(m.tiles.reserved(), 2 * m.tiles.cost);
    let mut cancelled = Vec::new();
    for e in &fx {
        if let GalleryEffect::CancelDecodes { requests } = e {
            cancelled.extend(requests.iter().copied());
        }
    }
    assert_eq!(
        cancelled,
        [TileToken { id: 7, token: tok7 }],
        "pruning a Decoding tile must cancel exactly its decode: {fx:?}"
    );
    assert!(
        !fx.iter().any(|e| matches!(
            e,
            GalleryEffect::CancelThumbnails { .. } | GalleryEffect::DecodeGeneration(_)
        )),
        "pruning a Decoding tile must not cancel upstream fetches or bump the generation: {fx:?}"
    );
    assert!(matches!(
        m.tiles.get(&6).map(|t| t.state.clone()),
        Some(TileState::Requested {
            generation: 0,
            attempt: 1,
            ..
        })
    ));
    assert!(
        !fx.iter().any(|e| matches!(e, GalleryEffect::RequestThumbnails { .. })),
        "retained tiles must not be re-requested: {fx:?}"
    );
}

#[test]
fn wake_at_effect_preserves_backoff_deadline() {
    let mut m = engine_model();
    step(&mut m, signed_in());
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(vec![file(1, 1)])));
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    step(&mut m, GalleryEvent::VisibleRows(0..3));
    m.now = 1.25;
    let tok1 = token_of(&m, 1);
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailsOverloaded {
            generation: 0,
            requests: vec![TileToken { id: 1, token: tok1 }],
            overflowed: false,
            watermark: 0,
        }),
    );
    let due = fx
        .iter()
        .find_map(|e| match e {
            GalleryEffect::WakeAt(due) => Some(*due),
            _ => None,
        })
        .expect("GalleryEffect::WakeAt must keep the deadline");
    assert!((due - 1.30).abs() < 1e-9);
}

#[test]
fn synced_reload_does_not_request_failed_tile_that_moved_out_of_window_or_churn_healthy_requests() {
    const DAY: i64 = 86_400 * 1_000_000;
    let mut m = engine_model();
    step(&mut m, signed_in());
    let initial: Vec<_> = (1i64..=25).rev().map(|id| file(id, id * DAY)).collect();
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(initial)));
    // Width 600 / scale 8 caps the target at 720 px: 10 visible tiles (25..16) leave room for
    // 14 ring tiles (15..2), and item 1 is already outside the window.
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 600.0,
            scale: 8.0,
        },
    );
    step(&mut m, GalleryEvent::VisibleRows(0..21));
    assert_eq!(m.tiles.window.len(), 24);
    let (tok2, tok3, tok17) = (token_of(&m, 2), token_of(&m, 3), token_of(&m, 17));
    for (id, token, message) in [(17, tok17, "visible"), (2, tok2, "tail"), (3, tok3, "ring")] {
        step(
            &mut m,
            GalleryEvent::Engine(EngineEvent::ThumbnailFailed {
                id,
                generation: 0,
                token,
                message: message.into(),
            }),
        );
    }
    assert_eq!(m.tiles.get(&17).map(|t| t.state.clone()), Some(TileState::Failed));
    assert_eq!(m.tiles.get(&2).map(|t| t.state.clone()), Some(TileState::Failed));

    // The synced prepend (26) shifts the window by one item: failed item 2 leaves it, ring-failed
    // item 3 stays, and synced clearing re-requests the still-visible failed item 17.
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 26,
            trash: 0,
        })),
    );
    let updated: Vec<_> = (1i64..=26).rev().map(|id| file(id, id * DAY)).collect();
    let fx = step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(updated)));

    let requested: Vec<i64> = fx
        .iter()
        .filter_map(|e| match e {
            GalleryEffect::RequestThumbnails { requests, .. } => Some(requests.as_slice()),
            _ => None,
        })
        .flatten()
        .map(|r| r.id)
        .collect();
    assert_eq!(
        requested,
        vec![26, 17],
        "only new tile 26 and cleared visible tile 17 should request, without requesting the evicted tail or the ring-failed tile or re-requesting healthy tiles: {fx:?}"
    );
    assert!(
        !fx.iter().any(|e| matches!(
            e,
            GalleryEffect::CancelThumbnails { .. } | GalleryEffect::DecodeGeneration(_)
        )),
        "synced reload that evicts only a non-in-flight Failed tile must not churn generations: {fx:?}"
    );
    assert_eq!(m.tiles.generation(), 0);
    assert!(m.tiles.get(&2).is_none());
    assert_eq!(m.tiles.get(&3).map(|t| t.state.clone()), Some(TileState::Failed));
    assert!(matches!(
        m.tiles.get(&15).map(|t| t.state.clone()),
        Some(TileState::Requested {
            generation: 0,
            attempt: 0,
            ..
        })
    ));
}

#[test]
fn reloading_timeline_at_rest_does_not_restart_ring_prefetch() {
    const DAY: i64 = 86_400 * 1_000_000;
    let mut m = engine_model();
    step(&mut m, signed_in());
    // 20 items on one day => date header row 0 + 5 photo rows (items 20..1).
    let initial: Vec<_> = (1i64..=20).rev().map(|id| file(id, DAY)).collect();
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(initial)));
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 600.0,
            scale: 1.0,
        },
    );
    // Title row 0 + date header row 1 + first photo row 2 are visible; later photo rows are in the ring.
    step(&mut m, GalleryEvent::VisibleRows(0..3));
    assert_eq!(
        m.tiles.window.len(),
        20,
        "active window should include all 20 items via ring"
    );

    step(&mut m, GalleryEvent::Rest);
    let vis_len = m.tiles.window.len();
    assert!(
        vis_len > 0 && vis_len < 20,
        "rest must keep only visible row ({vis_len})"
    );
    // Complete visible tiles so none remain in-flight when an older tile leaves the visible row.
    let generation = m.tiles.generation();
    let px = m.tiles.target_px;
    for id in m.tiles.window.clone() {
        let token = token_of(&m, id);
        step(
            &mut m,
            GalleryEvent::Engine(EngineEvent::ThumbnailReady {
                id,
                generation,
                token,
                jpeg: vec![1],
            }),
        );
        step(
            &mut m,
            GalleryEvent::Decoded(Decoded {
                id,
                generation,
                token,
                result: Ok(ente_media::Rgba {
                    width: px,
                    height: px,
                    pixels: vec![0; (px as usize) * (px as usize) * 4],
                }),
            }),
        );
        assert!(
            matches!(m.tiles.get(&id).map(|t| t.state.clone()), Some(TileState::Ready { .. })),
            "tile {id} must finish decoding before the reload"
        );
    }

    // Synced timeline reload while at rest must keep ring_cap = 0 and request only new visible tile 21.
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 21,
            trash: 0,
        })),
    );
    let synced_reload: Vec<_> = (1i64..=21).rev().map(|id| file(id, DAY)).collect();
    let fx = step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(synced_reload)));
    let synced_reqs: Vec<i64> = fx
        .iter()
        .filter_map(|e| match e {
            GalleryEffect::RequestThumbnails { requests, .. } => Some(requests.as_slice()),
            _ => None,
        })
        .flatten()
        .map(|r| r.id)
        .collect();
    assert_eq!(synced_reqs, vec![21]);
    assert_eq!(m.tiles.window.len(), vis_len);
}

#[test]
fn refresh_date_bumps_layout_version_and_rebuilds_only_when_day_changes() {
    let (mut m, _) = shown(10);
    let LayoutState::Measured(l) = &m.layout else {
        panic!("expected measured layout");
    };
    let initial_version = l.version;
    // Same UTC day as fixture::calendar() (2026-12-01).
    let same_day = step(
        &mut m,
        GalleryEvent::RefreshDate("2026-12-01T23:59:59Z".parse().unwrap()),
    );
    assert!(same_day.is_empty());

    // Midnight passes to 2026-12-02: version increments and view rebuilds.
    let next_day = step(
        &mut m,
        GalleryEvent::RefreshDate("2026-12-02T00:00:00Z".parse().unwrap()),
    );
    assert!(next_day.iter().any(|e| matches!(e, GalleryEffect::Rebuild)));
    let LayoutState::Measured(l) = &m.layout else {
        panic!("expected measured layout");
    };
    assert_eq!(l.version, initial_version + 1);
    assert_eq!(m.calendar.today(), jiff::civil::date(2026, 12, 2));
}
