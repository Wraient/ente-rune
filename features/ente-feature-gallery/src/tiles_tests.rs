use ente_media::Rgba;

use super::*;

fn rgba(target_px: u32) -> Rgba {
    Rgba {
        width: target_px,
        height: target_px,
        pixels: vec![0; (target_px as usize) * (target_px as usize) * 4],
    }
}

fn token_of_opt(tiles: &Tiles, id: i64) -> Option<u64> {
    match tiles.get(&id).map(|t| t.state.clone()) {
        Some(TileState::Requested { token, .. } | TileState::Decoding { token, .. }) => Some(token),
        _ => None,
    }
}

fn token_of(tiles: &Tiles, id: i64) -> u64 {
    token_of_opt(tiles, id).unwrap_or_else(|| panic!("tile {id} has no in-flight token"))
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
            TileEffect::RequestThumbnails { requests, generation } => {
                requests.into_iter().map(|r| (r.id, generation, r.token)).collect()
            }
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(queue.len(), MAX_PENDING);
    const MAX_FETCH_ANSWERS: usize = MAX_PENDING * 8;
    let mut answered = 0usize;
    while let Some((id, generation, token)) = queue.pop() {
        answered += 1;
        assert!(
            answered <= MAX_FETCH_ANSWERS,
            "fetch driver did not quiesce after {answered} answers; queue={}",
            queue.len()
        );
        for e in tiles.step(
            0.0,
            TileEvent::ThumbReady {
                id,
                generation,
                token,
                jpeg: vec![1],
            },
        ) {
            match e {
                TileEffect::RequestThumbnails { requests, generation } => {
                    queue.extend(requests.into_iter().map(|r| (r.id, generation, r.token)));
                    assert!(
                        queue.len() <= MAX_PENDING,
                        "queue exceeded MAX_PENDING: {}",
                        queue.len()
                    );
                }
                TileEffect::Decode(j) => {
                    for de in tiles.step(
                        0.0,
                        TileEvent::Decoded {
                            id: j.id,
                            generation: j.generation,
                            token: j.token,
                            result: Ok(rgba(192)),
                        },
                    ) {
                        if let TileEffect::RequestThumbnails { requests, generation } = de {
                            queue.extend(requests.into_iter().map(|r| (r.id, generation, r.token)));
                            assert!(
                                queue.len() <= MAX_PENDING,
                                "queue exceeded MAX_PENDING: {}",
                                queue.len()
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let expected_bytes = 380 * 192 * 192 * 4;
    assert_eq!(
        (tiles.len(), tiles.reserved(), tiles.pending()),
        (380, expected_bytes, 0)
    );
    assert!(
        visible
            .iter()
            .all(|id| matches!(tiles.get(id).map(|t| t.state.clone()), Some(TileState::Ready { .. })))
    );
    tiles.step(1.0, TileEvent::Rest);
    assert_eq!((tiles.len(), tiles.reserved()), (380, expected_bytes));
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
    assert_eq!((tiles.window.len(), tiles.reserved()), (48, 48 * 1024 * 1024));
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
                token: job.token,
                result: Ok(rgba(512)),
            },
        ) {
            if let TileEffect::Decode(next) = e {
                queue.push(next);
            }
        }
    }
    assert_eq!(
        (decoded_count, tiles.reserved(), tiles.pending()),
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
            requests: [1, 2]
                .iter()
                .map(|&id| TileToken {
                    id,
                    token: token_of(&tiles, id),
                })
                .collect(),
            overflowed: false,
            watermark: 0,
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
            .any(|e| matches!(e, TileEffect::RequestThumbnails { requests, .. } if requests.iter().map(|r| r.id).collect::<Vec<_>>() == vec![1, 2]))
    );

    // Fetch success keeps attempt == 1 across ThumbReady -> DecodeRejected (CR r4753451712).
    tiles.step(
        due,
        TileEvent::ThumbReady {
            id: 2,
            generation: 0,
            token: token_of(&tiles, 2),
            jpeg: vec![1],
        },
    );
    assert!(matches!(
        tiles.get(&2).map(|e| e.state.clone()),
        Some(TileState::Decoding { attempt: 1, .. })
    ));
    tiles.step(
        due,
        TileEvent::DecodeRejected {
            generation: 0,
            requests: vec![TileToken {
                id: 2,
                token: token_of(&tiles, 2),
            }],
        },
    );
    assert!(
        matches!(tiles.get(&2).map(|e| e.state.clone()), Some(TileState::Backoff { attempt: 2, due: next }) if (next - (due + 0.1)).abs() < 1e-9)
    );

    tiles.step(
        due,
        TileEvent::ThumbReady {
            id: 1,
            generation: 0,
            token: token_of(&tiles, 1),
            jpeg: vec![1],
        },
    );
    tiles.step(
        due,
        TileEvent::Decoded {
            id: 1,
            generation: 0,
            token: token_of(&tiles, 1),
            result: Ok(rgba(64)),
        },
    );
    let mut t = tiles.next_wake().expect("tile 2 due");
    tiles.step(t, TileEvent::Wake);
    for round in 2..=MAX_ATTEMPTS {
        tiles.step(
            t,
            TileEvent::Overloaded {
                generation: 0,
                // Once Failed the token no longer matters: the answer is ignored anyway.
                requests: vec![TileToken {
                    id: 2,
                    token: token_of_opt(&tiles, 2).unwrap_or(u64::MAX),
                }],
                overflowed: false,
                watermark: 0,
            },
        );
        if round < MAX_ATTEMPTS {
            assert!(
                matches!(tiles.get(&2).map(|e| e.state.clone()), Some(TileState::Backoff { attempt, .. }) if attempt == round + 1),
                "tile 2 must back off toward the cap, not fail early"
            );
            t = tiles.next_wake().expect("tile 2 must retry below the cap");
            tiles.step(t, TileEvent::Wake);
            assert!(
                matches!(tiles.get(&2).map(|e| e.state.clone()), Some(TileState::Requested { attempt, .. }) if attempt == round + 1)
            );
        }
    }
    assert_eq!(tiles.get(&2).map(|e| e.state.clone()), Some(TileState::Failed));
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
    assert_eq!((tiles.window.len(), tiles.reserved()), (50, 50 * 256 * 256 * 4));
    for id in 1..=12 {
        let token = token_of(&tiles, id);
        tiles.step(
            0.0,
            TileEvent::ThumbReady {
                id,
                generation: 0,
                token,
                jpeg: vec![1],
            },
        );
        tiles.step(
            0.0,
            TileEvent::Decoded {
                id,
                generation: 0,
                token,
                result: Ok(rgba(256)),
            },
        );
    }
    // Tiles 13..=50 are still Requested (in flight); 1..=12 are Ready.
    let mut want: Vec<(i64, u64)> = (13..=50).map(|id| (id, token_of(&tiles, id))).collect();
    want.sort_unstable();
    let fx = tiles.step(1.0, TileEvent::Rest);
    assert_eq!(tiles.activity, Activity::Resting);
    assert_eq!(tiles.generation(), 0, "Rest must not bump the generation (#18)");
    assert_eq!((tiles.reserved(), tiles.len()), (10 * 256 * 256 * 4, 10));
    let mut cancelled: Vec<(i64, u64)> = fx
        .iter()
        .flat_map(|e| match e {
            TileEffect::CancelThumbnails { requests, generation } => {
                assert_eq!(*generation, 0);
                requests.iter().map(|r| (r.id, r.token)).collect()
            }
            _ => Vec::new(),
        })
        .collect();
    cancelled.sort_unstable();
    assert_eq!(
        cancelled, want,
        "only dropped ring fetches may cancel, with their attempt tokens, never visible tiles"
    );
    assert!(
        !fx.iter().any(|e| matches!(e, TileEffect::DecodeGeneration(_))),
        "no Decoding tile left the window, so the pool generation must not move: {fx:?}"
    );
    assert!(
        visible
            .iter()
            .all(|id| matches!(tiles.get(id).map(|t| t.state.clone()), Some(TileState::Ready { .. })))
    );
    assert!(tiles.step(2.0, TileEvent::Wake).is_empty());
}

#[test]
fn decode_full_holds_the_payload_and_retries_without_incrementing_attempt_or_refetching() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 192,
        },
    );
    let token = token_of(&tiles, 1);
    tiles.step(
        0.0,
        TileEvent::ThumbReady {
            id: 1,
            generation: 0,
            token,
            jpeg: vec![7; 64],
        },
    );
    assert!(matches!(
        tiles.get(&1).map(|t| t.state.clone()),
        Some(TileState::Decoding { token: t, attempt: 0, .. }) if t == token
    ));
    let fx = tiles.step(
        0.0,
        TileEvent::DecodeFull {
            generation: 0,
            requests: vec![TileToken { id: 1, token }],
        },
    );
    assert!(
        matches!(
            tiles.get(&1).map(|t| t.state.clone()),
            Some(TileState::DecodeHeld { token: t, attempt: 0, .. }) if t == token
        ),
        "DecodeFull must hold the payload without spending an attempt: {:?}",
        tiles.get(&1).map(|t| t.state.clone())
    );
    assert_eq!(tiles.retained_encoded_bytes(), 64);
    assert_eq!(tiles.held_count(), 1);
    assert!(tiles.next_wake().is_none(), "holding must not arm a timer");
    assert!(
        !fx.iter().any(|e| matches!(e, TileEffect::RequestThumbnails { .. })),
        "a full pool must not trigger another engine fetch: {fx:?}"
    );

    // Repeated backpressure while already held changes nothing and stays quiet.
    for _ in 0..1000 {
        let fx = tiles.step(
            0.0,
            TileEvent::DecodeFull {
                generation: 0,
                requests: vec![TileToken { id: 1, token }],
            },
        );
        assert!(fx.is_empty(), "held tile must stay quiet under repeated Full: {fx:?}");
    }
    assert_eq!(tiles.retained_encoded_bytes(), 64);
    assert!(tiles.next_wake().is_none());

    // One freed decode slot retries the held payload with the same token, no fetch.
    let fx = tiles.step(
        0.0,
        TileEvent::Dropped {
            id: 0,
            generation: 0,
            token: u64::MAX,
            reason: ente_media::DropReason::Cancelled,
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, TileEffect::Decode(job) if job.id == 1 && job.token == token)),
        "capacity must retry the held decode: {fx:?}"
    );
    assert!(
        !fx.iter().any(|e| matches!(e, TileEffect::RequestThumbnails { .. })),
        "retry must not re-request the engine: {fx:?}"
    );
    assert_eq!(
        tiles.retained_encoded_bytes(),
        64,
        "a retried payload stays counted until its decode answer is applied"
    );
    assert!(matches!(
        tiles.get(&1).map(|t| t.state.clone()),
        Some(TileState::Decoding { token: t, attempt: 0, .. }) if t == token
    ));
    // A second dropped outcome must not submit the in-flight tile again.
    let fx = tiles.step(
        0.0,
        TileEvent::Dropped {
            id: 0,
            generation: 0,
            token: u64::MAX,
            reason: ente_media::DropReason::Cancelled,
        },
    );
    assert!(!fx.iter().any(|e| matches!(e, TileEffect::Decode(_))), "{fx:?}");

    tiles.step(
        0.0,
        TileEvent::Decoded {
            id: 1,
            generation: 0,
            token,
            result: Ok(rgba(192)),
        },
    );
    assert_eq!(tiles.ready_count(), 1);
    assert_eq!(tiles.pending(), 0);
    assert_eq!(tiles.retained_encoded_bytes(), 0);
    assert!(tiles.next_wake().is_none());
}

#[test]
fn synced_reload_resets_visible_failed_only_and_keeps_ring_failed() {
    let mut tiles = Tiles::new(Source::Engine);
    let visible = vec![1];
    let ring = vec![2];
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring: ring.clone(),
            target_px: 64,
        },
    );
    let mut now = 0.0f64;
    for _ in 0..=crate::tiles::MAX_ATTEMPTS {
        let generation = tiles.generation();
        let requests: Vec<TileToken> = [1, 2]
            .iter()
            .filter_map(|&id| token_of_opt(&tiles, id).map(|token| TileToken { id, token }))
            .collect();
        tiles.step(now, TileEvent::RequestFailed { generation, requests });
        if let Some(due) = tiles.next_wake() {
            now = due;
            tiles.step(now, TileEvent::Wake);
        }
    }
    assert_eq!(tiles.get(&1).map(|t| t.state.clone()), Some(TileState::Failed));
    assert_eq!(tiles.get(&2).map(|t| t.state.clone()), Some(TileState::Failed));

    let fx = tiles.step(
        now + 0.1,
        TileEvent::TimelineViewport {
            visible,
            ring,
            target_px: 64,
            clear_failed: true,
        },
    );
    let requested: Vec<i64> = fx
        .iter()
        .flat_map(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => requests.iter().map(|r| r.id).collect(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(requested, vec![1], "only visible Failed tile may restart");
    assert_eq!(
        tiles.get(&1).map(|t| t.state.clone()),
        Some(TileState::Requested {
            generation: tiles.generation(),
            token: token_of(&tiles, 1),
            attempt: 0,
            bytes: 64 * 64 * 4,
        }),
        "visible Failed tile must restart at attempt 0"
    );
    assert_eq!(
        tiles.get(&2).map(|t| t.state.clone()),
        Some(TileState::Failed),
        "ring Failed tile must stay Failed across synced reload"
    );
}

#[test]
fn retain_resets_visible_failed_only_and_keeps_ring_failed() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: vec![2],
            target_px: 64,
        },
    );
    let generation = tiles.generation();
    let failed = |tiles: &Tiles, id: i64| TileToken {
        id,
        token: token_of_opt(tiles, id).unwrap_or(u64::MAX),
    };
    tiles.step(
        0.0,
        TileEvent::ThumbFailed {
            id: 1,
            generation,
            token: failed(&tiles, 1).token,
        },
    );
    tiles.step(
        0.0,
        TileEvent::ThumbFailed {
            id: 2,
            generation,
            token: failed(&tiles, 2).token,
        },
    );
    assert_eq!(tiles.get(&1).map(|t| t.state.clone()), Some(TileState::Failed));
    assert_eq!(tiles.get(&2).map(|t| t.state.clone()), Some(TileState::Failed));

    let present: std::collections::HashSet<i64> = [1, 2].into_iter().collect();
    let fx = tiles.step(
        0.1,
        TileEvent::Retain {
            present,
            clear_failed: true,
        },
    );
    let requested: Vec<i64> = fx
        .iter()
        .flat_map(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => requests.iter().map(|r| r.id).collect(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(requested, vec![1]);
    assert!(matches!(
        tiles.get(&1).map(|t| t.state.clone()),
        Some(TileState::Requested { attempt: 0, .. })
    ));
    assert_eq!(tiles.get(&2).map(|t| t.state.clone()), Some(TileState::Failed));
}

#[test]
fn synced_reload_at_rest_stays_resting_and_skips_ring_prefetch() {
    for &source in &[Source::Engine, Source::Fixture] {
        for &clear_failed in &[false, true] {
            let mut tiles = Tiles::new(source);
            tiles.step(
                0.0,
                TileEvent::Viewport {
                    visible: vec![1, 2],
                    ring: vec![10, 11],
                    target_px: 64,
                },
            );
            let generation = tiles.generation();
            for id in [1, 2] {
                if source == Source::Engine {
                    tiles.step(
                        0.01,
                        TileEvent::ThumbReady {
                            id,
                            generation,
                            token: token_of(&tiles, id),
                            jpeg: vec![1],
                        },
                    );
                }
                tiles.step(
                    0.02,
                    TileEvent::Decoded {
                        id,
                        generation,
                        token: token_of(&tiles, id),
                        result: Ok(rgba(64)),
                    },
                );
            }
            tiles.step(0.03, TileEvent::Rest);
            assert!(tiles.get(&10).is_none());

            let fx = tiles.step(
                0.04,
                TileEvent::TimelineViewport {
                    visible: vec![1, 2, 3],
                    ring: vec![10, 11, 12],
                    target_px: 64,
                    clear_failed,
                },
            );
            let mut requested_or_decoded = Vec::new();
            for effect in &fx {
                match effect {
                    TileEffect::RequestThumbnails { requests, .. } => {
                        requested_or_decoded.extend(requests.iter().map(|r| r.id));
                    }
                    TileEffect::Decode(job) => requested_or_decoded.push(job.id),
                    _ => {}
                }
            }
            assert_eq!(
                requested_or_decoded,
                vec![3],
                "synced reload at rest ({source:?}, clear_failed={clear_failed}) must admit only visible tile 3, not ring"
            );
            assert_eq!(tiles.window, vec![1, 2, 3]);
            assert!(tiles.get(&10).is_none());
            assert!(tiles.get(&11).is_none());
            assert!(tiles.get(&12).is_none());
            assert!(tiles.reserved() <= 3 * 64 * 64 * 4);
        }
    }
}
