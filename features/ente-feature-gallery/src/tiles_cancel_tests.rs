use super::*;

fn token_of(tiles: &Tiles, id: i64) -> u64 {
    match tiles.get(&id).map(|t| t.state.clone()) {
        Some(TileState::Requested { token, .. } | TileState::Decoding { token, .. }) => token,
        other => panic!("tile {id} has no in-flight token: {other:?}"),
    }
}

fn rgba(target_px: u32) -> Rgba {
    Rgba {
        width: target_px,
        height: target_px,
        pixels: vec![0; (target_px as usize) * (target_px as usize) * 4],
    }
}

#[test]
fn window_shift_keeps_retained_attempt_and_cancels_only_dropped_by_id() {
    let mut tiles = Tiles::new(Source::Engine);
    let mut now = 0.0f64;
    // 300 visible tiles: 1..=256 request immediately, 257..=300 wait for capacity.
    tiles.step(
        now,
        TileEvent::Viewport {
            visible: (1..=300).collect(),
            ring: Vec::new(),
            target_px: 64,
        },
    );
    // Complete 1..=50 so 257..=300 are admitted.
    for id in 1..=50 {
        let generation = tiles.generation();
        let token = token_of(&tiles, id);
        tiles.step(
            now,
            TileEvent::ThumbReady {
                id,
                generation,
                token,
                jpeg: vec![1],
            },
        );
        tiles.step(
            now,
            TileEvent::Decoded {
                id,
                generation,
                token,
                result: Ok(rgba(64)),
            },
        );
    }
    // Fail tile 300 twice via Overloaded so its attempt reaches 2.
    for expected in 1u8..=2 {
        let generation = tiles.generation();
        tiles.step(
            now,
            TileEvent::Overloaded {
                generation,
                requests: vec![TileToken {
                    id: 300,
                    token: token_of(&tiles, 300),
                }],
                overflowed: false,
                watermark: 0,
            },
        );
        now = tiles.next_wake().expect("tile 300 backoff");
        tiles.step(now, TileEvent::Wake);
        assert!(matches!(
            tiles.get(&300).map(|t| t.state.clone()),
            Some(TileState::Requested { attempt, .. }) if attempt == expected
        ));
    }

    // Shift the window: in-flight tile 51 leaves while 20 new front tiles arrive.
    // Issue #18: no generation bump; only dropped tile 51 cancels, by (id, token).
    let tok51 = token_of(&tiles, 51);
    let mut next_visible: Vec<i64> = (1001..=1020).collect();
    next_visible.extend(52..=300);
    let fx = tiles.step(
        now,
        TileEvent::Viewport {
            visible: next_visible,
            ring: Vec::new(),
            target_px: 64,
        },
    );
    assert_eq!(tiles.generation(), 0, "window shift must not bump the generation (#18)");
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
        cancelled,
        vec![(51, tok51)],
        "only the dropped tile may cancel, with its attempt token"
    );
    assert!(
        !fx.iter().any(|e| matches!(e, TileEffect::DecodeGeneration(_))),
        "no Decoding tile left, so the pool generation must not move"
    );
    // Retained tile 300 keeps its in-flight fetch and its hard-won attempt count.
    assert!(
        matches!(
            tiles.get(&300).map(|t| t.state.clone()),
            Some(TileState::Requested {
                generation: 0,
                attempt: 2,
                ..
            })
        ),
        "retained tile 300 must keep Requested {{ attempt: 2 }}, got {:?}",
        tiles.get(&300).map(|t| t.state.clone())
    );
    // The window holds 269 tiles against MAX_PENDING 256: 249 retained Requested
    // (52..=300) plus 7 new ones; the rest stay Absent until completions free
    // capacity. The admitted batch must be exactly the first 7 new ids: dropping
    // the admission would still pass the cancel assertions above.
    let mut admitted: Vec<i64> = fx
        .iter()
        .flat_map(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => requests.iter().map(|r| r.id).collect(),
            _ => Vec::new(),
        })
        .collect();
    admitted.sort_unstable();
    assert_eq!(
        admitted,
        (1001..=1007).collect::<Vec<_>>(),
        "only the first 7 new tiles fit under MAX_PENDING: {fx:?}"
    );
    for id in 1008..=1020 {
        assert!(tiles.get(&id).is_none(), "tile {id} must stay Absent past the cap");
    }
    assert!(tiles.get(&51).is_none());
}

#[test]
fn scenario_n_scrolls_keep_visible_in_flight_without_generation_churn() {
    for &source in &[Source::Engine, Source::Fixture] {
        let mut tiles = Tiles::new(source);
        let visible: Vec<i64> = (1..=20).collect();
        tiles.step(
            0.0,
            TileEvent::Viewport {
                visible: visible.clone(),
                ring: (1000..=1030).collect(),
                target_px: 128,
            },
        );
        let mut now = 0.0f64;
        for expected in 1u8..=2 {
            let cur_gen = tiles.generation();
            let token = token_of(&tiles, 10);
            let ev = if source == Source::Engine {
                TileEvent::Overloaded {
                    generation: cur_gen,
                    requests: vec![TileToken { id: 10, token }],
                    overflowed: false,
                    watermark: 0,
                }
            } else {
                TileEvent::DecodeRejected {
                    generation: cur_gen,
                    requests: vec![TileToken { id: 10, token }],
                }
            };
            tiles.step(now, ev);
            now = tiles.next_wake().expect("tile 10 in backoff");
            tiles.step(now, TileEvent::Wake);
            let got = match &tiles.get(&10).expect("tile 10").state {
                TileState::Requested { attempt, .. } | TileState::Decoding { attempt, .. } => *attempt,
                other => panic!("expected in-flight after wake, got {other:?}"),
            };
            assert_eq!(got, expected);
        }
        // Issue #18: 25 scrolls shift only the ring. No generation bump, no re-request
        // of visible tiles; tile 10 keeps attempt 2, the rest attempt 0, in flight.
        for scroll in 1i64..=25 {
            now += 0.016;
            let fx = tiles.step(
                now,
                TileEvent::Viewport {
                    visible: visible.clone(),
                    ring: (1000 + scroll..1030 + scroll).collect(),
                    target_px: 128,
                },
            );
            assert_eq!(tiles.generation(), 0, "scroll {scroll} must not bump the generation");
            let re_requested = fx.iter().any(|e| match e {
                TileEffect::RequestThumbnails { requests, .. } => requests.iter().any(|r| visible.contains(&r.id)),
                TileEffect::Decode(j) => visible.contains(&j.id),
                _ => false,
            });
            assert!(
                !re_requested,
                "scroll {scroll} must not re-request visible tiles: {fx:?}"
            );
            assert!(
                !fx.iter().any(|e| matches!(e, TileEffect::DecodeGeneration(_))),
                "scroll {scroll} must not move the decode generation"
            );
            for &id in &visible {
                let want = if id == 10 { 2 } else { 0 };
                match &tiles.get(&id).expect("visible").state {
                    TileState::Requested {
                        generation, attempt, ..
                    }
                    | TileState::Decoding {
                        generation, attempt, ..
                    } => {
                        assert_eq!(
                            (*generation, *attempt),
                            (0, want),
                            "tile {id} drifted on scroll {scroll}"
                        );
                    }
                    other => panic!("scroll {scroll} left visible tile {id} in {other:?}"),
                }
            }
        }
        // A future-generation answer is stale and changes nothing.
        assert!(
            tiles
                .step(
                    now,
                    TileEvent::Decoded {
                        id: 1,
                        generation: 1,
                        token: u64::MAX,
                        result: Ok(rgba(128))
                    }
                )
                .is_empty()
        );
        for &id in &visible {
            let token = token_of(&tiles, id);
            if source == Source::Engine {
                tiles.step(
                    now,
                    TileEvent::ThumbReady {
                        id,
                        generation: 0,
                        token,
                        jpeg: vec![1],
                    },
                );
            }
            tiles.step(
                now,
                TileEvent::Decoded {
                    id,
                    generation: 0,
                    token,
                    result: Ok(rgba(128)),
                },
            );
            assert!(matches!(
                tiles.get(&id).map(|t| t.state.clone()),
                Some(TileState::Ready { .. })
            ));
        }
    }
}

#[test]
fn rest_and_scroll_reversal_keep_visible_in_flight_without_restart() {
    // Issue #18: Rest (or a scroll reversal) drops only ring tiles while visible fetches are
    // still in flight. Visible tiles must keep their fetch: no generation bump, no re-request.
    let mut tiles = Tiles::new(Source::Engine);
    let visible: Vec<i64> = (1..=8).collect();
    let ring: Vec<i64> = (9..=16).collect();
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring: ring.clone(),
            target_px: 64,
        },
    );
    assert_eq!(tiles.generation(), 0);
    assert!(
        visible.iter().all(|id| matches!(
            tiles.get(id).map(|t| t.state.clone()),
            Some(TileState::Requested { .. })
        )),
        "setup: all visible tiles must be in flight"
    );
    // Slow network: nothing has answered yet. Rest drops the prefetch ring.
    let mut want: Vec<(i64, u64)> = ring.iter().map(|&id| (id, token_of(&tiles, id))).collect();
    want.sort_unstable();
    let fx = tiles.step(1.0, TileEvent::Rest);
    assert_eq!(
        tiles.generation(),
        0,
        "Rest must not bump generation while visible fetches are in flight (#18)"
    );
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
        "only the dropped ring may cancel, with its attempt tokens"
    );
    let re_requested: Vec<i64> = fx
        .iter()
        .flat_map(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => requests.iter().map(|r| r.id).collect(),
            _ => Vec::new(),
        })
        .collect();
    assert!(
        re_requested.iter().all(|id| !visible.contains(id)),
        "visible tiles must keep their in-flight fetch, not restart: {re_requested:?}"
    );
    for id in &visible {
        assert!(
            matches!(
                tiles.get(id).map(|t| t.state.clone()),
                Some(TileState::Requested {
                    generation: 0,
                    attempt: 0,
                    ..
                })
            ),
            "visible tile {id} lost its in-flight fetch: {:?}",
            tiles.get(id).map(|t| t.state.clone())
        );
    }
    assert!(
        !fx.iter().any(|e| matches!(e, TileEffect::DecodeGeneration(_))),
        "ring-only drop must not bump the decode generation: {fx:?}"
    );
    // Scroll reversal: back to active with the ring — visible tiles still untouched.
    let fx = tiles.step(
        2.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring: ring.clone(),
            target_px: 64,
        },
    );
    assert_eq!(tiles.generation(), 0, "scroll reversal must not bump generation (#18)");
    let re_requested: Vec<i64> = fx
        .iter()
        .flat_map(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => requests.iter().map(|r| r.id).collect(),
            _ => Vec::new(),
        })
        .collect();
    assert!(
        re_requested.iter().all(|id| !visible.contains(id)),
        "scroll reversal must not restart visible tiles: {re_requested:?}"
    );
}

#[test]
fn repeated_rest_and_same_viewport_stay_quiet_and_keep_attempts() {
    // Regression scan for #18: repeated window churn must not bump the generation,
    // re-request, arm a timer, or move a tile toward Failed.
    let mut tiles = Tiles::new(Source::Engine);
    let visible: Vec<i64> = (1..=8).collect();
    let ring: Vec<i64> = (9..=16).collect();
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring: ring.clone(),
            target_px: 64,
        },
    );
    for i in 0..1000 {
        let now = i as f64 * 0.016;
        let fx = tiles.step(now, TileEvent::Rest);
        assert!(
            !fx.iter().any(|e| matches!(
                e,
                TileEffect::RequestThumbnails { .. } | TileEffect::DecodeGeneration(_)
            )),
            "Rest #{i} must be silent for visible tiles: {fx:?}"
        );
        let fx = tiles.step(
            now,
            TileEvent::Viewport {
                visible: visible.clone(),
                ring: ring.clone(),
                target_px: 64,
            },
        );
        let visible_requested = fx.iter().any(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => requests.iter().any(|r| visible.contains(&r.id)),
            _ => false,
        });
        assert!(
            !visible_requested && !fx.iter().any(|e| matches!(e, TileEffect::DecodeGeneration(_))),
            "re-scroll #{i} must never re-request visible tiles or move the generation: {fx:?}"
        );
    }
    assert_eq!(tiles.generation(), 0);
    assert!(tiles.next_wake().is_none(), "churn must not arm a timer");
    for id in &visible {
        assert!(
            matches!(
                tiles.get(id).map(|t| t.state.clone()),
                Some(TileState::Requested { attempt: 0, .. })
            ),
            "tile {id} must still be Requested at attempt 0"
        );
    }
    // And the same failure a thousand times ends Failed and quiet, never looping.
    for _ in 0..1000 {
        let token = match tiles.get(&1).map(|t| t.state.clone()) {
            Some(TileState::Requested { token, .. } | TileState::Decoding { token, .. }) => token,
            // Once Failed the token no longer matters: the answer is ignored anyway.
            _ => u64::MAX,
        };
        tiles.step(
            0.0,
            TileEvent::Overloaded {
                generation: 0,
                requests: vec![TileToken { id: 1, token }],
                overflowed: false,
                watermark: 0,
            },
        );
        if let Some(due) = tiles.next_wake() {
            tiles.step(due, TileEvent::Wake);
        }
    }
    assert_eq!(tiles.get(&1).map(|t| t.state.clone()), Some(TileState::Failed));
    assert!(tiles.next_wake().is_none());
    assert!(tiles.step(9999.0, TileEvent::Wake).is_empty());
}

#[test]
fn empty_and_decode_only_clear_still_fence_the_engine_generation() {
    // A dropped same-generation cancel can leave queued/running engine work the gallery no
    // longer names. The next Clear may carry no live entries at all, so every Clear — even
    // an empty or decode-only one — must still bump the generation and fence it at the
    // engine and the pool.
    let mut tiles = Tiles::new(Source::Engine);
    let fx = tiles.step(0.0, TileEvent::Clear);
    assert_eq!(tiles.generation(), 1, "even an empty Clear must bump the generation");
    assert!(
        fx.iter().any(|e| matches!(
            e,
            TileEffect::CancelThumbnails { requests, generation }
                if requests.is_empty() && *generation == 1
        )),
        "empty Clear must still fence the engine with an empty cancel: {fx:?}"
    );
    assert!(
        fx.iter().any(|e| matches!(e, TileEffect::DecodeGeneration(1))),
        "empty Clear must still move the pool generation: {fx:?}"
    );

    // Decode-only Clear: no Requested entry is dropped, but the engine may still own queued
    // work from a dropped cancel, so the (empty) engine fence still goes out.
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let token = token_of(&tiles, 1);
    tiles.step(
        1.0,
        TileEvent::ThumbReady {
            id: 1,
            generation: 0,
            token,
            jpeg: vec![1],
        },
    );
    assert!(
        matches!(tiles.get(&1).map(|t| t.state.clone()), Some(TileState::Decoding { .. })),
        "setup: tile 1 must be Decoding, not Requested"
    );
    let fx = tiles.step(2.0, TileEvent::Clear);
    assert_eq!(tiles.generation(), 1);
    assert!(
        fx.iter().any(|e| matches!(
            e,
            TileEffect::CancelThumbnails { requests, generation }
                if requests.is_empty() && *generation == 1
        )),
        "decode-only Clear must still fence the engine: {fx:?}"
    );
    assert!(
        fx.iter().any(|e| matches!(e, TileEffect::DecodeGeneration(1))),
        "decode-only Clear must still move the pool generation: {fx:?}"
    );
}
