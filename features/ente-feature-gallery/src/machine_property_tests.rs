use std::collections::{HashMap, HashSet};

use ente_media::{DecodeError, MAX_ENCODED_BYTES};

use super::followup_tests::{Rng, TestOracle, drive_and_check, rgba, token_of};
use super::*;

fn random_window(
    rng: &mut Rng,
    large_seed: bool,
    vary_target_px: bool,
    keep_px: Option<u32>,
    near_start: Option<i64>,
    base_px: u32,
) -> (Vec<i64>, Vec<i64>, u32) {
    let target_px = if let Some(px) = keep_px.filter(|_| rng.range(2) == 0) {
        px
    } else if vary_target_px {
        [64u32, 128, 192, 256][rng.range(4)]
    } else {
        base_px
    };
    let start = match near_start {
        Some(prev) => (prev + (rng.range(7) as i64) - 3).max(1),
        None => (rng.range(200) as i64) + 1,
    };
    let count = if large_seed && rng.range(2) == 0 {
        (rng.range(341) as i64) + 260
    } else {
        (rng.range(36) as i64) + 4
    };
    let visible: Vec<i64> = (start..start + count).collect();
    let ring: Vec<i64> = (1..=60)
        .flat_map(|d| [start + count + d - 1, start - d])
        .filter(|&id| id >= 1)
        .collect();
    (visible, ring, target_px)
}

/// Mostly tiny payloads; one in eight is a worst-case 4 MiB thumbnail so the 32 MiB retained
/// budget and its overflow path are exercised across windows and scrolls.
fn payload(rng: &mut Rng) -> Vec<u8> {
    if rng.range(8) == 0 {
        vec![1; MAX_ENCODED_BYTES]
    } else {
        vec![1]
    }
}

fn run_property_suite(vary_target_px: bool) {
    for &source in &[Source::Engine, Source::Fixture] {
        for seed in 0..48u64 {
            let mut rng = Rng(seed.wrapping_mul(0x517c_c1b7_2722_0a95).wrapping_add(1));
            let base_px = [64u32, 128, 192, 256, 448][rng.range(5)];
            let large_seed = seed % 3 == 0;
            let mut tiles = Tiles::new(source);
            let mut oracle = TestOracle::new();
            let mut now = 0.0f64;
            let mut last_vp: Option<(Vec<i64>, Vec<i64>, u32)> = None;

            for step_idx in 0..100 {
                now += 0.02;
                let choice = rng.range(16);
                match choice {
                    0..=2 => {
                        let (visible, ring, target_px) =
                            random_window(&mut rng, large_seed, vary_target_px, None, None, base_px);
                        last_vp = Some((visible.clone(), ring.clone(), target_px));
                        let pre_gen = tiles.generation();
                        drive_and_check(
                            &mut tiles,
                            now,
                            TileEvent::Viewport {
                                visible,
                                ring,
                                target_px,
                            },
                            &mut oracle,
                        );
                        if tiles.generation() > pre_gen && !tiles.window.is_empty() {
                            let active_id = tiles.window[rng.range(tiles.window.len())];
                            // The current token, if the tile is still in flight: the stale
                            // generation must dominate even when the token matches.
                            let stale_token = token_of(&tiles, active_id).unwrap_or(u64::MAX);
                            let stale_ev = if rng.range(2) == 0 {
                                TileEvent::ThumbReady {
                                    id: active_id,
                                    generation: pre_gen,
                                    token: stale_token,
                                    jpeg: vec![1],
                                }
                            } else {
                                TileEvent::Overloaded {
                                    generation: pre_gen,
                                    requests: vec![TileToken {
                                        id: active_id,
                                        token: stale_token,
                                    }],
                                    overflowed: rng.range(2) == 0,
                                    watermark: 0,
                                }
                            };
                            let before_states: HashMap<i64, TileState> =
                                tiles.iter().map(|(&id, t)| (id, t.state.clone())).collect();
                            let stale_fx = drive_and_check(&mut tiles, now, stale_ev, &mut oracle);
                            assert!(
                                stale_fx.is_empty(),
                                "older-gen answer after cancel must emit nothing: {stale_fx:?}"
                            );
                            let after_states: HashMap<i64, TileState> =
                                tiles.iter().map(|(&id, t)| (id, t.state.clone())).collect();
                            assert_eq!(after_states, before_states, "older-gen answer changed tile state");
                        }
                    }
                    3 => {
                        // 7. Repeated identical Active Viewport (without crossing a pending Backoff due)
                        //    emits no Request or Decode.
                        if let Some((v, r, px)) = &last_vp {
                            let was_active = !oracle.after_rest;
                            let backoff_became_due = tiles.next_wake().is_some_and(|d| d <= now);
                            let has_deferred = tiles.iter().any(|(_, t)| matches!(t.state, TileState::Deferred { .. }));
                            let fx = drive_and_check(
                                &mut tiles,
                                now,
                                TileEvent::Viewport {
                                    visible: v.clone(),
                                    ring: r.clone(),
                                    target_px: *px,
                                },
                                &mut oracle,
                            );
                            if was_active && !backoff_became_due && !has_deferred {
                                assert!(
                                    !fx.iter().any(|e| matches!(
                                        e,
                                        TileEffect::RequestThumbnails { .. } | TileEffect::Decode(_)
                                    )),
                                    "invariant 7 failed on step {step_idx}: {fx:?}"
                                );
                            }
                        }
                    }
                    4 => {
                        drive_and_check(&mut tiles, now, TileEvent::Rest, &mut oracle);
                    }
                    5 => {
                        if let Some(due) = tiles.next_wake() {
                            now = now.max(due);
                        }
                        drive_and_check(&mut tiles, now, TileEvent::Wake, &mut oracle);
                    }
                    6..=8 => {
                        let req_id = tiles.window.iter().copied().find(|id| {
                            tiles
                                .get(id)
                                .is_some_and(|t| matches!(t.state, TileState::Requested { .. }))
                        });
                        let dec_id = tiles.window.iter().copied().find(|id| {
                            tiles
                                .get(id)
                                .is_some_and(|t| matches!(t.state, TileState::Decoding { .. }))
                        });
                        if let Some(id) = dec_id {
                            let generation = tiles.generation();
                            let token = token_of(&tiles, id).expect("decoding tile holds its token");
                            let target_px = oracle.target_px.max(1);
                            let result = if rng.range(5) == 0 {
                                Err(DecodeError::Malformed("bad".into()))
                            } else {
                                Ok(rgba(target_px))
                            };
                            drive_and_check(
                                &mut tiles,
                                now,
                                TileEvent::Decoded {
                                    id,
                                    generation,
                                    token,
                                    result,
                                },
                                &mut oracle,
                            );
                        } else if let Some(id) = req_id {
                            let generation = tiles.generation();
                            let token = token_of(&tiles, id).expect("requested tile holds its token");
                            let ev = if rng.range(6) == 0 {
                                TileEvent::ThumbFailed { id, generation, token }
                            } else {
                                TileEvent::ThumbReady {
                                    id,
                                    generation,
                                    token,
                                    jpeg: payload(&mut rng),
                                }
                            };
                            drive_and_check(&mut tiles, now, ev, &mut oracle);
                        }
                    }
                    9 => {
                        let req_tokens: Vec<TileToken> = tiles
                            .window
                            .iter()
                            .copied()
                            .filter(|id| {
                                tiles
                                    .get(id)
                                    .is_some_and(|t| matches!(t.state, TileState::Requested { .. }))
                            })
                            .take(4)
                            .map(|id| TileToken {
                                id,
                                token: token_of(&tiles, id).expect("requested tile holds its token"),
                            })
                            .collect();
                        let overflowed = rng.range(2) == 0;
                        // The notice is built after every current admission, so it covers them
                        // all: any unlisted Requested attempt predates it and still defers.
                        let watermark = tiles
                            .iter()
                            .filter_map(|(_, t)| match &t.state {
                                TileState::Requested { token, .. } => Some(*token),
                                _ => None,
                            })
                            .max()
                            .unwrap_or(0);
                        let ev = if source == Source::Engine && !req_tokens.is_empty() {
                            TileEvent::Overloaded {
                                generation: tiles.generation(),
                                requests: req_tokens,
                                overflowed,
                                watermark,
                            }
                        } else {
                            let dec_tokens: Vec<TileToken> = tiles
                                .window
                                .iter()
                                .copied()
                                .filter(|id| {
                                    tiles
                                        .get(id)
                                        .is_some_and(|t| matches!(t.state, TileState::Decoding { .. }))
                                })
                                .take(2)
                                .map(|id| TileToken {
                                    id,
                                    token: token_of(&tiles, id).expect("decoding tile holds its token"),
                                })
                                .collect();
                            match rng.range(3) {
                                0 => TileEvent::DecodeFull {
                                    generation: tiles.generation(),
                                    requests: dec_tokens,
                                },
                                1 => TileEvent::DecodeRejected {
                                    generation: tiles.generation(),
                                    requests: dec_tokens,
                                },
                                _ => TileEvent::Dropped {
                                    id: 0,
                                    generation: tiles.generation(),
                                    token: u64::MAX,
                                    reason: ente_media::DropReason::Cancelled,
                                },
                            }
                        };
                        drive_and_check(&mut tiles, now, ev, &mut oracle);
                    }
                    10 => {
                        // 6. Stale generation answer (older after cancel or future) changes nothing.
                        let stale_gen = if tiles.generation() > 0 && rng.range(4) != 0 {
                            rng.range(tiles.generation() as usize) as u64
                        } else {
                            tiles.generation() + 1 + (rng.range(3) as u64)
                        };
                        let target_id = if !tiles.window.is_empty() && rng.range(2) == 0 {
                            tiles.window[rng.range(tiles.window.len())]
                        } else {
                            (rng.range(600) as i64) + 1
                        };
                        // Keep a live token when the target is in-flight, so the probe fails
                        // on the generation alone — a token-only check must not pass it.
                        let stale_token = match tiles.get(&target_id).map(|t| t.state.clone()) {
                            Some(TileState::Requested { token, .. } | TileState::Decoding { token, .. }) => token,
                            _ => u64::MAX,
                        };
                        let stale_ev = match rng.range(4) {
                            0 => TileEvent::Decoded {
                                id: target_id,
                                generation: stale_gen,
                                token: stale_token,
                                result: Ok(rgba(64)),
                            },
                            1 => TileEvent::ThumbReady {
                                id: target_id,
                                generation: stale_gen,
                                token: stale_token,
                                jpeg: vec![1],
                            },
                            2 => TileEvent::Overloaded {
                                generation: stale_gen,
                                requests: vec![TileToken {
                                    id: target_id,
                                    token: stale_token,
                                }],
                                overflowed: rng.range(2) == 0,
                                watermark: 0,
                            },
                            _ => TileEvent::ThumbFailed {
                                id: target_id,
                                generation: stale_gen,
                                token: stale_token,
                            },
                        };
                        let before_reserved = tiles.reserved();
                        let before_len = tiles.len();
                        let before_wake = tiles.next_wake();
                        let before_states: HashMap<i64, TileState> =
                            tiles.iter().map(|(&id, t)| (id, t.state.clone())).collect();
                        let stale_fx = drive_and_check(&mut tiles, now, stale_ev, &mut oracle);
                        assert!(stale_fx.is_empty(), "stale generation must emit nothing: {stale_fx:?}");
                        assert_eq!(tiles.len(), before_len);
                        assert_eq!(tiles.reserved(), before_reserved);
                        assert_eq!(tiles.next_wake(), before_wake);
                        let after_states: HashMap<i64, TileState> =
                            tiles.iter().map(|(&id, t)| (id, t.state.clone())).collect();
                        assert_eq!(after_states, before_states, "stale generation changed tile state");
                    }
                    11 => {
                        let req_tokens: Vec<TileToken> = tiles
                            .window
                            .iter()
                            .copied()
                            .filter(|id| {
                                tiles
                                    .get(id)
                                    .is_some_and(|t| matches!(t.state, TileState::Requested { .. }))
                            })
                            .take(3)
                            .map(|id| TileToken {
                                id,
                                token: token_of(&tiles, id).expect("requested tile holds its token"),
                            })
                            .collect();
                        if !req_tokens.is_empty() {
                            let generation = tiles.generation();
                            drive_and_check(
                                &mut tiles,
                                now,
                                TileEvent::RequestFailed {
                                    generation,
                                    requests: req_tokens,
                                },
                                &mut oracle,
                            );
                        }
                    }
                    12..=13 => {
                        let keep_px = (oracle.target_px > 0).then_some(oracle.target_px);
                        let near = (!oracle.visible.is_empty() && rng.range(2) == 0)
                            .then(|| *oracle.visible.iter().min().unwrap_or(&1));
                        let (visible, ring, target_px) =
                            random_window(&mut rng, large_seed, vary_target_px, keep_px, near, base_px);
                        let clear_failed = rng.range(2) == 0;
                        last_vp = (!oracle.after_rest).then(|| (visible.clone(), ring.clone(), target_px));
                        drive_and_check(
                            &mut tiles,
                            now,
                            TileEvent::TimelineViewport {
                                visible,
                                ring,
                                target_px,
                                clear_failed,
                            },
                            &mut oracle,
                        );
                    }
                    14 => {
                        let mut present: HashSet<i64> =
                            tiles.window.iter().copied().filter(|_| rng.range(4) != 0).collect();
                        present.insert(601 + (rng.range(10) as i64));
                        last_vp = None;
                        drive_and_check(
                            &mut tiles,
                            now,
                            TileEvent::Retain {
                                present,
                                clear_failed: rng.range(2) == 0,
                            },
                            &mut oracle,
                        );
                    }
                    _ => {
                        if rng.range(3) == 0 {
                            last_vp = None;
                            drive_and_check(&mut tiles, now, TileEvent::Clear, &mut oracle);
                        }
                    }
                }
            }

            // 8. Quiescence: deliver all pending work and fire all backoff timers in window order.
            for _ in 0..200 {
                let generation = tiles.generation();
                let target_px = oracle.target_px.max(1);
                let reqs: Vec<i64> = tiles
                    .window
                    .iter()
                    .copied()
                    .filter(|id| {
                        tiles
                            .get(id)
                            .is_some_and(|t| matches!(t.state, TileState::Requested { .. }))
                    })
                    .collect();
                if !reqs.is_empty() {
                    for id in reqs {
                        let token = token_of(&tiles, id).expect("requested tile holds its token");
                        drive_and_check(
                            &mut tiles,
                            now,
                            TileEvent::ThumbReady {
                                id,
                                generation,
                                token,
                                jpeg: payload(&mut rng),
                            },
                            &mut oracle,
                        );
                    }
                    continue;
                }
                let decs: Vec<i64> = tiles
                    .window
                    .iter()
                    .copied()
                    .filter(|id| {
                        tiles
                            .get(id)
                            .is_some_and(|t| matches!(t.state, TileState::Decoding { .. }))
                    })
                    .collect();
                if !decs.is_empty() {
                    for id in decs {
                        let token = token_of(&tiles, id).expect("decoding tile holds its token");
                        drive_and_check(
                            &mut tiles,
                            now,
                            TileEvent::Decoded {
                                id,
                                generation,
                                token,
                                result: Ok(rgba(target_px)),
                            },
                            &mut oracle,
                        );
                    }
                    continue;
                }
                let held: Vec<i64> = tiles
                    .window
                    .iter()
                    .copied()
                    .filter(|id| {
                        tiles
                            .get(id)
                            .is_some_and(|t| matches!(t.state, TileState::DecodeHeld { .. }))
                    })
                    .collect();
                if !held.is_empty() {
                    // Liveness is assumed here: the machine only retries held payloads on
                    // decode outcomes. `thumb_saturation_tests` pins the real ManualDecodePool
                    // path (delivered results and token-scoped dropped outcomes).
                    let generation = tiles.generation();
                    drive_and_check(
                        &mut tiles,
                        now,
                        TileEvent::Dropped {
                            id: 0,
                            generation,
                            token: u64::MAX,
                            reason: ente_media::DropReason::Cancelled,
                        },
                        &mut oracle,
                    );
                    continue;
                }
                let deferred: Vec<i64> = tiles
                    .window
                    .iter()
                    .copied()
                    .filter(|id| {
                        tiles
                            .get(id)
                            .is_some_and(|t| matches!(t.state, TileState::Deferred { .. }))
                    })
                    .collect();
                if !deferred.is_empty() {
                    // Admission-only step; the same liveness assumption as the held branch.
                    let generation = tiles.generation();
                    drive_and_check(
                        &mut tiles,
                        now,
                        TileEvent::Dropped {
                            id: 0,
                            generation,
                            token: u64::MAX,
                            reason: ente_media::DropReason::Cancelled,
                        },
                        &mut oracle,
                    );
                    continue;
                }
                if let Some(due) = tiles.next_wake() {
                    now = now.max(due) + 0.001;
                    drive_and_check(&mut tiles, now, TileEvent::Wake, &mut oracle);
                    continue;
                }
                break;
            }

            for id in &oracle.visible {
                assert!(
                    matches!(
                        tiles.get(id).map(|t| t.state.clone()),
                        Some(TileState::Ready { .. } | TileState::Failed)
                    ),
                    "visible tile {id} not settled (seed={seed}, source={source:?})"
                );
            }
            assert!(
                !tiles.iter().any(|(_, t)| matches!(t.state, TileState::Backoff { .. })),
                "backoff tile left at quiescence"
            );
            assert!(
                !tiles.iter().any(|(_, t)| matches!(t.state, TileState::Deferred { .. })),
                "deferred tile left at quiescence"
            );
            assert!(
                !tiles
                    .iter()
                    .any(|(_, t)| matches!(t.state, TileState::DecodeHeld { .. })),
                "held payload left at quiescence"
            );
            assert_eq!(tiles.retained_encoded_bytes(), 0);
            assert!(tiles.next_wake().is_none());
            assert_eq!(tiles.pending(), 0);
            assert!(tiles.step(now + 5.0, TileEvent::Wake).is_empty());
        }
    }
}

#[test]
fn property_tests_over_random_event_sequences_hold_all_8_invariants() {
    run_property_suite(false);
    run_property_suite(true);
}

#[test]
fn target_px_change_keeps_in_flight_fetches_and_redoes_decodes() {
    // Fetched bytes are resolution-independent, so a resize keeps in-flight fetches (no
    // re-request, same token) and only redoes decodes with fresh tokens — no generation bump.
    let mut tiles = Tiles::new(Source::Engine);
    let mut oracle = TestOracle::new();
    drive_and_check(
        &mut tiles,
        0.0,
        TileEvent::Viewport {
            visible: vec![1, 2],
            ring: Vec::new(),
            target_px: 64,
        },
        &mut oracle,
    );
    assert_eq!(oracle.stays.get(&1).copied(), Some(1));
    let tok2_ready = token_of(&tiles, 2).expect("tile 2 requested");
    drive_and_check(
        &mut tiles,
        0.05,
        TileEvent::ThumbReady {
            id: 2,
            generation: 0,
            token: tok2_ready,
            jpeg: vec![1],
        },
        &mut oracle,
    );
    let (tok1, tok2) = (
        token_of(&tiles, 1).expect("tile 1 requested"),
        token_of(&tiles, 2).expect("tile 2 decoding"),
    );
    let fx = drive_and_check(
        &mut tiles,
        0.1,
        TileEvent::Viewport {
            visible: vec![1, 2],
            ring: Vec::new(),
            target_px: 128,
        },
        &mut oracle,
    );
    assert_eq!(tiles.generation(), 0, "resize must not bump the generation");
    assert!(
        !fx.iter()
            .any(|e| matches!(e, TileEffect::CancelThumbnails { .. } | TileEffect::DecodeGeneration(_))),
        "resize must cancel no fetch and move no generation: {fx:?}"
    );
    assert_eq!(token_of(&tiles, 1), Some(tok1), "the kept fetch retains its token");
    assert_eq!(oracle.stays.get(&1), None, "the kept fetch is not re-requested");
    let tok2_new = token_of(&tiles, 2).expect("the dropped decode re-requests");
    assert_ne!(tok2_new, tok2, "the redone decode mints a fresh token");
    assert!(
        fx.iter().any(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => requests.iter().any(|r| r.id == 2 && r.token == tok2_new),
            _ => false,
        }),
        "only the dropped decode re-requests: {fx:?}"
    );
}
