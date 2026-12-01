use super::*;
use crate::fixture;

fn fixture_model(n: usize) -> Model {
    let calendar = fixture::calendar();
    let items = fixture::library(n, &calendar);
    Model::new(Source::Fixture, calendar, items)
}

fn engine_model() -> Model {
    Model::new(Source::Engine, fixture::calendar(), Vec::new())
}

fn decode_jobs(fx: &[GalleryEffect]) -> Vec<(i64, u64)> {
    fx.iter()
        .filter_map(|e| match e {
            GalleryEffect::Decode(j) => Some((j.id, j.generation)),
            _ => None,
        })
        .collect()
}

fn thumbnail_requests(fx: &[GalleryEffect]) -> Vec<(Vec<i64>, u64)> {
    fx.iter()
        .filter_map(|e| match e {
            GalleryEffect::RequestThumbnails { ids, generation } => Some((ids.clone(), *generation)),
            _ => None,
        })
        .collect()
}

fn rgba_bytes(bytes: usize) -> Rgba {
    assert_eq!(bytes % 4, 0);
    Rgba {
        width: 1,
        height: (bytes / 4) as u32,
        pixels: vec![0; bytes],
    }
}

#[test]
fn large_5k_viewport_requests_and_settles_more_than_256_visible_tiles() {
    // 5K (5120 pt wide) at 1x holds ~27 columns per row; rows 1..18 on one day gives >400 visible
    // items, well past the 256-item engine chunk/overscan cap.
    let calendar = fixture::calendar();
    let day = calendar.today();
    let items: Vec<Item> = (1..=600).map(|id| Item { id, day }).collect();
    let mut m = Model::new(Source::Fixture, calendar, items);
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 5120.0,
            scale: 1.0,
        },
    );
    let visible = 1..18;
    let fx = step(&mut m, GalleryEvent::VisibleRows(visible.clone()));
    assert!(m.on_screen.len() > REQUEST_CHUNK, "visible={}", m.on_screen.len());
    assert_eq!(m.wanted, m.on_screen, "overscan drops once visible fills MAX_WANTED");

    let jobs = decode_jobs(&fx);
    assert_eq!(jobs.len(), m.on_screen.len());
    for (id, generation) in jobs {
        step(
            &mut m,
            GalleryEvent::Decoded(Decoded {
                id,
                generation,
                result: Ok(rgba_bytes(256 * 256 * 4)),
            }),
        );
    }
    assert!(m.settled());
    for id in &m.on_screen {
        assert_eq!(m.tiles[id].state, TileState::Ready);
    }

    // Engine source paces concurrent pending requests at REQUEST_CHUNK (256), then queues the
    // remaining visible tiles as completions arrive until every visible tile >256 settles.
    let mut em = engine_model();
    step(
        &mut em,
        GalleryEvent::Engine(EngineEvent::AuthChanged(ente_sync::auth::AuthState::SignedIn {
            user_id: 1,
            resumed: false,
        })),
    );
    let files: Vec<_> = (0..1_500)
        .map(|i| ente_store::File {
            id: i + 1,
            title: format!("{i}.jpg"),
            creation_time: 1_764_590_400_000_000 - i * 1_000,
            kind: "image".into(),
            width: None,
            height: None,
            visibility: "visible".into(),
        })
        .collect();
    step(
        &mut em,
        GalleryEvent::Resized {
            width: 5120.0,
            scale: 1.0,
        },
    );
    let fx = step(
        &mut em,
        GalleryEvent::Engine(EngineEvent::Timeline(files[..PAGE].to_vec())),
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, GalleryEffect::LoadTimeline { offset: 1000 }))
    );
    step(
        &mut em,
        GalleryEvent::Engine(EngineEvent::Timeline(files[PAGE..].to_vec())),
    );
    let fx = step(&mut em, GalleryEvent::VisibleRows(visible));
    assert!(em.on_screen.len() > REQUEST_CHUNK);

    let mut requested: HashSet<i64> = HashSet::new();
    let mut pending: Vec<(i64, u64)> = thumbnail_requests(&fx)
        .into_iter()
        .flat_map(|(ids, g)| ids.into_iter().map(move |id| (id, g)))
        .collect();
    assert_eq!(pending.len(), REQUEST_CHUNK);
    while let Some((id, generation)) = pending.pop() {
        requested.insert(id);
        let ready_fx = step(
            &mut em,
            GalleryEvent::Engine(EngineEvent::ThumbnailReady {
                id,
                generation,
                jpeg: Vec::new(),
            }),
        );
        for (ids, g) in thumbnail_requests(&ready_fx) {
            pending.extend(ids.into_iter().map(|next_id| (next_id, g)));
        }
        for (did, dgen) in decode_jobs(&ready_fx) {
            let dfx = step(
                &mut em,
                GalleryEvent::Decoded(Decoded {
                    id: did,
                    generation: dgen,
                    result: Ok(rgba_bytes(192 * 192 * 4)),
                }),
            );
            for (ids, g) in thumbnail_requests(&dfx) {
                pending.extend(ids.into_iter().map(|next_id| (next_id, g)));
            }
        }
    }
    assert_eq!(requested, em.on_screen);
    assert_eq!(em.loading(), 0);
}

#[test]
fn rest_and_late_idle_decodes_never_exceed_24_mib_when_visible_exceeds_budget() {
    let calendar = fixture::calendar();
    let day = calendar.today();
    let items: Vec<Item> = (1..=80).map(|id| Item { id, day }).collect();
    let mut m = Model::new(Source::Fixture, calendar, items);
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    let fx = step(&mut m, GalleryEvent::VisibleRows(2..9));
    let mut jobs = decode_jobs(&fx);
    assert!(m.on_screen.len() >= 30, "on_screen={}", m.on_screen.len());
    // Split completions: most finish before `Rest` (sum > 24 MiB), last two arrive after `Rest`.
    let tile_bytes = 1_024 * 1_024; // 1 MiB each
    let late = jobs.split_off(jobs.len() - 2);
    for &(id, generation) in &jobs {
        step(
            &mut m,
            GalleryEvent::Decoded(Decoded {
                id,
                generation,
                result: Ok(rgba_bytes(tile_bytes)),
            }),
        );
    }
    assert!(m.cache.bytes() > Budget::IDLE.bytes);

    step(&mut m, GalleryEvent::Rest);
    assert!(
        m.cache.bytes() <= Budget::IDLE.bytes,
        "at rest cache was {} bytes > {}",
        m.cache.bytes(),
        Budget::IDLE.bytes
    );
    assert_eq!(m.loading(), 2, "only genuinely in-flight decodes still count at rest");

    // Late decodes arriving while at rest (whether on-screen or overscan) stay within 24 MiB
    // and never trigger endless re-requests of evicted tiles.
    for &(id, generation) in &late {
        let fx = step(
            &mut m,
            GalleryEvent::Decoded(Decoded {
                id,
                generation,
                result: Ok(rgba_bytes(tile_bytes)),
            }),
        );
        assert!(decode_jobs(&fx).is_empty(), "must not churn evicted tiles while idle");
        assert!(
            m.cache.bytes() <= Budget::IDLE.bytes,
            "late decode pushed idle cache to {}",
            m.cache.bytes()
        );
    }
    assert!(m.settled());
}

#[test]
fn rejected_and_overloaded_batches_retry_on_wake_without_scroll() {
    let mut m = fixture_model(50);
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    let fx = step(&mut m, GalleryEvent::VisibleRows(0..4));
    let jobs = decode_jobs(&fx);
    let batch: Vec<i64> = jobs.iter().map(|&(id, _)| id).collect();
    let generation = jobs[0].1;

    // 1. Decode submission rejection schedules Wake -> ArmRetry -> WakeAfter -> RetryWake.
    let reject_fx = step(
        &mut m,
        GalleryEvent::Rejected {
            ids: batch.clone(),
            generation,
        },
    );
    assert!(reject_fx.iter().any(|e| matches!(e, GalleryEffect::Wake)));
    assert!(matches!(m.retry, RetryState::Arming { attempt: 0, .. }));

    let arm_fx = step(&mut m, GalleryEvent::ArmRetry { now: 10.0 });
    assert!(arm_fx.iter().any(|e| matches!(e, GalleryEffect::WakeAfter(_))));
    assert!(matches!(m.retry, RetryState::Waiting { attempt: 0, .. }));

    // Stale attempt ignored.
    assert!(step(&mut m, GalleryEvent::RetryWake { attempt: 99 }).is_empty());

    let wake_fx = step(&mut m, GalleryEvent::RetryWake { attempt: 0 });
    assert_eq!(decode_jobs(&wake_fx).len(), batch.len());

    // 2. Engine ThumbnailsOverloaded (both overflowed: true and false) retries without scroll.
    let mut em = engine_model();
    step(
        &mut em,
        GalleryEvent::Engine(EngineEvent::AuthChanged(ente_sync::auth::AuthState::SignedIn {
            user_id: 1,
            resumed: false,
        })),
    );
    let files: Vec<_> = (1..=20)
        .map(|id| ente_store::File {
            id,
            title: format!("{id}.jpg"),
            creation_time: 1_764_590_400_000_000 - id * 1_000,
            kind: "image".into(),
            width: None,
            height: None,
            visibility: "visible".into(),
        })
        .collect();
    step(&mut em, GalleryEvent::Engine(EngineEvent::Timeline(files)));
    step(
        &mut em,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    step(&mut em, GalleryEvent::VisibleRows(0..4));
    let over_fx = step(
        &mut em,
        GalleryEvent::Engine(EngineEvent::ThumbnailsOverloaded {
            generation: 0,
            ids: Vec::new(),
            overflowed: true,
        }),
    );
    assert!(over_fx.iter().any(|e| matches!(e, GalleryEffect::Wake)));
    step(&mut em, GalleryEvent::ArmRetry { now: 1.0 });
    let retry_fx = step(&mut em, GalleryEvent::RetryWake { attempt: 0 });
    assert!(!thumbnail_requests(&retry_fx).is_empty());
}

#[test]
fn visible_plus_prefetch_over_active_budget_settles_without_reload_loop() {
    // 256 px tiles estimate at 256 KiB, so visible + overscan admits prefetch tiles; if actual
    // decoded results exceed Budget::ACTIVE (48 MiB), evicted/overflowed prefetch tiles leave
    // `wanted` rather than triggering an infinite reload loop via `retry_idle`.
    let calendar = fixture::calendar();
    let day = calendar.today();
    let items: Vec<Item> = (1..=80).map(|id| Item { id, day }).collect();
    let mut m = Model::new(Source::Fixture, calendar, items);
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    let fx = step(&mut m, GalleryEvent::VisibleRows(2..8));
    let jobs = decode_jobs(&fx);
    assert!(
        jobs.len() > m.on_screen.len(),
        "expected overscan tiles alongside visible"
    );
    assert!(jobs.len() >= 30 && jobs.len() <= 55);

    // Each tile holds 1.5 MiB: visible (~30 tiles = 45 MiB) + overscan (>10 tiles) > 48 MiB.
    // Decode overscan BEFORE visible too, exercising eviction of prefetched tiles by visible ones.
    let overscan_jobs: Vec<_> = jobs
        .iter()
        .copied()
        .filter(|(id, _)| !m.on_screen.contains(id))
        .collect();
    let visible_jobs: Vec<_> = jobs
        .iter()
        .copied()
        .filter(|(id, _)| m.on_screen.contains(id))
        .collect();
    let tile_bytes = 1_536 * 1_024;
    for (id, generation) in overscan_jobs.into_iter().chain(visible_jobs) {
        let dfx = step(
            &mut m,
            GalleryEvent::Decoded(Decoded {
                id,
                generation,
                result: Ok(rgba_bytes(tile_bytes)),
            }),
        );
        assert!(decode_jobs(&dfx).is_empty(), "must never re-request evicted prefetch");
        assert!(
            !dfx.iter()
                .any(|e| matches!(e, GalleryEffect::Wake | GalleryEffect::WakeAfter(_))),
            "no retry wakes expected"
        );
    }
    assert!(m.cache.bytes() <= Budget::ACTIVE.bytes);
    for id in &m.on_screen {
        assert_eq!(m.tiles[id].state, TileState::Ready, "visible tile {id} stayed ready");
    }
    assert_eq!(m.loading(), 0);
    assert!(m.settled());
}
