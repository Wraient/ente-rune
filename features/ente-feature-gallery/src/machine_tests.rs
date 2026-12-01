use super::*;
use crate::fixture;
use ente_media::DecodeError;

fn fixture_model(n: usize) -> Model {
    let calendar = fixture::calendar();
    let items = fixture::library(n, &calendar);
    Model::new(Source::Fixture, calendar, items)
}

fn rgba(px: u32) -> Rgba {
    Rgba {
        width: px,
        height: px,
        pixels: vec![0; (px * px * 4) as usize],
    }
}

fn decode_jobs(fx: &[GalleryEffect]) -> Vec<(i64, u64)> {
    fx.iter()
        .filter_map(|e| match e {
            GalleryEffect::Decode(j) => Some((j.id, j.generation)),
            _ => None,
        })
        .collect()
}

fn rebuilds(fx: &[GalleryEffect]) -> usize {
    fx.iter().filter(|e| matches!(e, GalleryEffect::Rebuild)).count()
}

fn rows(m: &Model) -> &[Row] {
    match &m.layout {
        LayoutState::Measured(l) => &l.rows,
        LayoutState::Unmeasured => &[],
    }
}

/// Resized at the 1170×710 list width, then rows 0..5 reported visible.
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

fn finish_all(m: &mut Model, fx: &[GalleryEffect]) -> Vec<GalleryEffect> {
    let mut out = Vec::new();
    for (id, generation) in decode_jobs(fx) {
        out.extend(step(
            m,
            GalleryEvent::Decoded(Decoded {
                id,
                generation,
                result: Ok(rgba(64)),
            }),
        ));
    }
    out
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
fn visible_rows_request_their_tiles_first_then_overscan() {
    let (m, fx) = shown(1000);
    let jobs = decode_jobs(&fx);
    let visible: Vec<i64> = rows(&m)[0..5]
        .iter()
        .flat_map(Row::items)
        .map(|i| m.items[i].id)
        .collect();
    assert!(!visible.is_empty());
    assert_eq!(
        &jobs.iter().map(|j| j.0).collect::<Vec<_>>()[..visible.len()],
        &visible[..]
    );
    assert!(jobs.len() > visible.len(), "overscan rows are requested too");
    assert!(jobs.iter().all(|&(_, g)| g == 0));
    assert!(rebuilds(&fx) >= 1, "new tile handles need the view to bind them");
}

#[test]
fn the_same_range_again_requests_nothing() {
    let (mut m, _) = shown(1000);
    let fx = step(&mut m, GalleryEvent::VisibleRows(0..5));
    assert!(fx.is_empty(), "{fx:?}");
}

#[test]
fn decoded_pixels_are_painted_once_and_settle_the_tile() {
    let (mut m, fx) = shown(50);
    let (id, generation) = decode_jobs(&fx)[0];
    let out = step(
        &mut m,
        GalleryEvent::Decoded(Decoded {
            id,
            generation,
            result: Ok(rgba(32)),
        }),
    );
    assert!(
        matches!(out.as_slice(), [GalleryEffect::Paint { .. }]),
        "no view rebuild: {out:?}"
    );
    assert_eq!(m.tiles[&id].state, TileState::Ready);
    assert_eq!(m.cache.bytes(), 32 * 32 * 4);
    // A duplicate answer changes nothing.
    let again = step(
        &mut m,
        GalleryEvent::Decoded(Decoded {
            id,
            generation,
            result: Ok(rgba(32)),
        }),
    );
    assert!(again.is_empty());
}

#[test]
fn failures_settle_without_painting() {
    let (mut m, fx) = shown(50);
    let (id, generation) = decode_jobs(&fx)[0];
    let out = step(
        &mut m,
        GalleryEvent::Decoded(Decoded {
            id,
            generation,
            result: Err(DecodeError::TooLarge),
        }),
    );
    assert!(out.is_empty());
    assert_eq!(m.tiles[&id].state, TileState::Failed);
}

#[test]
fn everything_settles_once_wanted_tiles_decode() {
    let (mut m, fx) = shown(300);
    assert!(!m.settled());
    finish_all(&mut m, &fx);
    assert!(m.settled());
}

#[test]
fn a_fast_scroll_cancels_stale_work_with_a_new_generation() {
    let (mut m, fx) = shown(10_000);
    let first = decode_jobs(&fx);
    let far = rows(&m).len() / 2;
    let fx = step(&mut m, GalleryEvent::VisibleRows(far..far + 5));
    assert!(fx.iter().any(|e| matches!(e, GalleryEffect::DecodeGeneration(1))));
    let jobs = decode_jobs(&fx);
    assert!(!jobs.is_empty() && jobs.iter().all(|&(_, g)| g == 1));
    for (id, _) in &first {
        assert!(!m.tiles.contains_key(id), "stale tile {id} kept");
    }
    // A late answer for the old generation is ignored.
    let (id, g) = first[0];
    let late = step(
        &mut m,
        GalleryEvent::Decoded(Decoded {
            id,
            generation: g,
            result: Ok(rgba(8)),
        }),
    );
    assert!(late.is_empty());
}

#[test]
fn a_small_drift_lets_in_flight_work_finish() {
    let (mut m, _) = shown(10_000);
    let fx = step(&mut m, GalleryEvent::VisibleRows(1..6));
    assert!(!fx.iter().any(|e| matches!(e, GalleryEffect::DecodeGeneration(_))));
    assert_eq!(m.generation, 0);
    assert!(decode_jobs(&fx).iter().all(|&(_, g)| g == 0));
}

#[test]
fn the_decoded_cache_stays_within_budget_sparing_visible_tiles() {
    let (mut m, _) = shown(10_000);
    let tile_bytes = 400 * 400 * 4; // a 200 pt tile at 2x
    let total_rows = rows(&m).len();
    let mut start = 0;
    while start + 5 < total_rows && start < 600 {
        let fx = step(&mut m, GalleryEvent::VisibleRows(start..start + 5));
        for (id, generation) in decode_jobs(&fx) {
            step(
                &mut m,
                GalleryEvent::Decoded(Decoded {
                    id,
                    generation,
                    result: Ok(Rgba {
                        width: 400,
                        height: 400,
                        pixels: vec![0; tile_bytes],
                    }),
                }),
            );
        }
        assert!(
            m.cache.bytes() <= Budget::ACTIVE.bytes + m.wanted.len() * tile_bytes,
            "cache {} bytes over budget at row {start}",
            m.cache.bytes()
        );
        start += 3;
    }
    assert!(m.cache.peak_bytes() <= Budget::ACTIVE.bytes + MAX_WANTED * tile_bytes);
    let ready = m.tiles.values().filter(|t| t.state == TileState::Ready).count();
    assert_eq!(ready, m.cache.len(), "evicted tiles release their pixel handles");
    for id in &m.wanted {
        assert_eq!(m.tiles[id].state, TileState::Ready, "visible tile {id} evicted");
    }
    // At rest the cache strictly obeys the idle budget, sparing visible tiles that fit.
    step(&mut m, GalleryEvent::Rest);
    assert!(m.cache.bytes() <= Budget::IDLE.bytes);
    for id in &m.on_screen {
        assert_eq!(m.tiles[id].state, TileState::Ready, "on-screen tile {id} evicted");
    }
}

#[test]
fn a_larger_tile_size_redecodes_but_a_smaller_one_keeps_pixels() {
    let (mut m, fx) = shown(100);
    finish_all(&mut m, &fx);
    let ready = m.cache.len();
    assert!(ready > 0);
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1000.0,
            scale: 1.0,
        },
    );
    assert_eq!(m.cache.len(), ready, "narrower: same or smaller tiles");
    let fx = step(
        &mut m,
        GalleryEvent::Resized {
            width: 1000.0,
            scale: 2.0,
        },
    );
    assert!(!decode_jobs(&fx).is_empty(), "2x needs sharper pixels");
    assert_eq!(m.cache.len(), 0);
}

#[test]
fn target_px_rounds_up_to_64() {
    assert_eq!(target_px(199.8, 1.0), 256);
    assert_eq!(target_px(199.8, 2.0), 448);
    assert_eq!(target_px(114.25, 1.0), 128);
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

#[test]
fn engine_feed_shows_cache_then_syncs_then_reloads() {
    let mut m = engine_model();
    assert_eq!(m.feed, FeedState::Connecting);
    let fx = step(&mut m, signed_in());
    assert!(matches!(fx[0], GalleryEffect::LoadTimeline { offset: 0 }));
    // A full page asks for the next one.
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
fn engine_thumbnails_fetch_then_decode_and_ignore_stale_generations() {
    let mut m = engine_model();
    step(&mut m, signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(7, 1), file(6, 0)])),
    );
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    let fx = step(&mut m, GalleryEvent::VisibleRows(0..3));
    let requested: Vec<i64> = fx
        .iter()
        .flat_map(|e| match e {
            GalleryEffect::RequestThumbnails { ids, generation: 0 } => ids.clone(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(requested, vec![7, 6]);
    assert_eq!(m.tiles[&7].state, TileState::Fetching { generation: 0 });
    let stale = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailReady {
            id: 7,
            generation: 3,
            jpeg: vec![1],
        }),
    );
    assert!(stale.is_empty());
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailReady {
            id: 7,
            generation: 0,
            jpeg: vec![1, 2],
        }),
    );
    assert!(
        matches!(&fx[..], [GalleryEffect::Decode(Job { id: 7, source: JobSource::Encoded(b), .. })] if b == &vec![1, 2])
    );
    assert_eq!(m.tiles[&7].state, TileState::Decoding { generation: 0 });
}

#[test]
fn engine_errors_fail_only_the_phase_they_belong_to() {
    let mut m = engine_model();
    step(&mut m, signed_in());
    let media = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: "media",
            message: "x".into(),
        }),
    );
    assert!(media.is_empty());
    assert!(matches!(m.feed, FeedState::Loading { .. }));
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: "timeline",
            message: "disk".into(),
        }),
    );
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            operation: "timeline",
            ..
        }
    ));
    // A later sign-in (or retry) starts over.
    assert!(matches!(
        step(&mut m, signed_in())[0],
        GalleryEffect::LoadTimeline { offset: 0 }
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
    assert!(m.items.is_empty() && m.tiles.is_empty() && m.cache.is_empty());
    assert_eq!(rows(&m), &[Row::Title]);
    assert!(m.settled());
}

#[test]
fn a_rejected_decode_returns_the_tile_to_idle() {
    let (mut m, fx) = shown(20);
    let (id, generation) = decode_jobs(&fx)[0];
    step(
        &mut m,
        GalleryEvent::Rejected {
            ids: vec![id],
            generation,
        },
    );
    assert!(!m.tiles.contains_key(&id));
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
    let keys: HashSet<String> = (0..rows(&m).len()).map(|i| m.row_key(i)).collect();
    assert_eq!(keys.len(), rows(&m).len());
}

#[test]
fn a_larger_target_restarts_in_flight_decodes_under_a_new_generation() {
    let (mut m, fx) = shown(100);
    let (id, old) = decode_jobs(&fx)[0];
    let fx = step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 2.0,
        },
    );
    assert!(fx.iter().any(|e| matches!(e, GalleryEffect::DecodeGeneration(1))));
    let late = step(
        &mut m,
        GalleryEvent::Decoded(Decoded {
            id,
            generation: old,
            result: Ok(rgba(64)),
        }),
    );
    assert!(late.is_empty(), "a small decode from before the resize is not accepted");
    assert!(
        decode_jobs(&fx).iter().any(|&(i, g)| i == id && g == 1),
        "re-requested at the new size"
    );
}

#[test]
fn failed_tiles_are_forgotten_once_scrolled_away() {
    let (mut m, fx) = shown(10_000);
    let (id, generation) = decode_jobs(&fx)[0];
    step(
        &mut m,
        GalleryEvent::Decoded(Decoded {
            id,
            generation,
            result: Err(DecodeError::TooLarge),
        }),
    );
    let far = rows(&m).len() / 2;
    step(&mut m, GalleryEvent::VisibleRows(far..far + 5));
    assert!(!m.tiles.contains_key(&id));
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

fn fetch_requests(fx: &[GalleryEffect]) -> Vec<i64> {
    fx.iter()
        .flat_map(|e| match e {
            GalleryEffect::RequestThumbnails { ids, .. } => ids.clone(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn thumbnail_failed_marks_tile_failed_and_retries_after_sync_or_scroll() {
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
    assert_eq!(m.tiles[&7].state, TileState::Fetching { generation: 0 });

    // Stale generation failure leaves the active fetch alone.
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailFailed {
            id: 7,
            generation: 9,
            message: "old".into(),
        }),
    );
    assert_eq!(m.tiles[&7].state, TileState::Fetching { generation: 0 });

    // Matching generation failure marks the tile Failed so it does not spin or block settle.
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailFailed {
            id: 7,
            generation: 0,
            message: "network".into(),
        }),
    );
    assert_eq!(m.tiles[&7].state, TileState::Failed);
    let again = step(&mut m, GalleryEvent::VisibleRows(0..3));
    assert!(
        fetch_requests(&again).is_empty(),
        "failed tile stays failed until retry"
    );

    // Finish tile 6 so the screen can settle despite tile 7 failing.
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailReady {
            id: 6,
            generation: 0,
            jpeg: vec![1],
        }),
    );
    finish_all(&mut m, &fx);
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 2,
            trash: 0,
        })),
    );
    // When the synced timeline lands, failed tiles are cleared and retried.
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(7, 2), file(6, 1)])),
    );
    assert_eq!(fetch_requests(&fx), vec![7]);
    assert_eq!(m.tiles[&7].state, TileState::Fetching { generation: 0 });
}

#[test]
fn overloaded_thumbnails_return_to_idle_and_retry_when_earlier_ones_arrive() {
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

    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailsOverloaded {
            generation: 0,
            ids: vec![6],
            overflowed: false,
        }),
    );
    assert!(!m.tiles.contains_key(&6));
    assert_eq!(m.tiles[&7].state, TileState::Fetching { generation: 0 });
    assert_eq!(m.loading(), 3, "overloaded tile still counts as loading until retried");

    // When an earlier thumbnail finishes, the idle tile is requested again.
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailReady {
            id: 7,
            generation: 0,
            jpeg: vec![1],
        }),
    );
    assert_eq!(fetch_requests(&fx), vec![6]);

    // `overflowed: true` clears every Fetching tile of that generation.
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::ThumbnailsOverloaded {
            generation: 0,
            ids: vec![],
            overflowed: true,
        }),
    );
    assert!(!m.tiles.contains_key(&6) && !m.tiles.contains_key(&5));
    assert_eq!(m.tiles[&7].state, TileState::Decoding { generation: 0 });
}

#[test]
fn sync_with_skipped_items_reloads_timeline_when_sync_done_arrives() {
    let mut m = engine_model();
    step(&mut m, signed_in());
    // Empty cached library at startup, then sync skips one unreadable file and finishes.
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(Vec::new())));
    assert_eq!(m.feed, FeedState::Syncing);
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: "sync",
            message: "skipped 0 collections [] and 1 files [99] that could not be decrypted".into(),
        }),
    );
    assert!(!fx.is_empty());
    assert!(matches!(m.feed, FeedState::Failed { operation: "sync", .. }));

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
    assert!(fx.iter().any(|e| matches!(e, GalleryEffect::Rebuild)));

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
    assert!(m.items.is_empty() && m.tiles.is_empty() && m.cache.is_empty());
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            operation: "logout",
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

    // Recovers only once the pool reports ready.
    let fx = step(&mut m, GalleryEvent::DecoderReady);
    assert_eq!(m.feed, FeedState::Live);
    assert!(!decode_jobs(&fx).is_empty());
}
