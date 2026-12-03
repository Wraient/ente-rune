use super::*;

fn token_of(tiles: &Tiles, id: i64) -> u64 {
    match tiles.get(&id).map(|t| t.state) {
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
fn overflowed_overload_defers_unlisted_attempts_without_charging_them() {
    // The notice list truncates at 256: explicitly named rejections are charged, but an
    // attempt the notice does not name — e.g. a healthy in-flight fetch — must only defer,
    // never march toward Failed for someone else's overload.
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1, 2, 3],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let tokens: Vec<u64> = [1, 2, 3].iter().map(|&id| token_of(&tiles, id)).collect();
    let now = 1.0;
    tiles.step(
        now,
        TileEvent::Overloaded {
            generation: 0,
            requests: vec![
                TileToken {
                    id: 2,
                    token: tokens[1],
                },
                TileToken {
                    id: 3,
                    token: tokens[2],
                },
            ],
            overflowed: true,
            // Covers every admitted token: unlisted tile 1 predates the notice, so it
            // defers instead of charging a retry.
            watermark: tokens[2],
        },
    );
    assert!(
        matches!(
            tiles.get(&1).map(|t| t.state),
            Some(TileState::Backoff { attempt: 0, .. })
        ),
        "unlisted tile 1 must defer without consuming a retry: {:?}",
        tiles.get(&1).map(|t| t.state)
    );
    for id in [2, 3] {
        assert!(
            matches!(
                tiles.get(&id).map(|t| t.state),
                Some(TileState::Backoff { attempt: 1, .. })
            ),
            "listed tile {id} must be charged: {:?}",
            tiles.get(&id).map(|t| t.state)
        );
    }
    // All three still retry from the same Backoff: nothing is stuck and nothing was failed.
    let due = tiles.next_wake().expect("backoff armed");
    let fx = tiles.step(due, TileEvent::Wake);
    let requested: Vec<i64> = fx
        .iter()
        .flat_map(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => requests.iter().map(|r| r.id).collect(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(requested.len(), 3);
}

#[test]
fn stale_fetch_failure_after_readmit_does_not_fail_new_request() {
    // A drop → re-admit while the old fetch is still running mints a fresh token, so the
    // old fetch's late failure must not mark the new request Failed.
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let old_token = token_of(&tiles, 1);
    // Drop tile 1, then re-admit before its old fetch answers.
    tiles.step(
        1.0,
        TileEvent::Viewport {
            visible: vec![2],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let fx = tiles.step(
        2.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let new_token = token_of(&tiles, 1);
    assert_ne!(old_token, new_token, "re-admission must mint a fresh token");
    assert!(
        fx.iter().any(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => {
                requests.iter().any(|r| r.id == 1 && r.token == new_token)
            }
            _ => false,
        }),
        "the re-admission must re-request with the new token: {fx:?}"
    );
    let reserved = tiles.reserved();
    // The old fetch fails late: no Backoff, no Failed, reservation kept.
    assert!(
        tiles
            .step(
                3.0,
                TileEvent::ThumbFailed {
                    id: 1,
                    generation: 0,
                    token: old_token
                }
            )
            .is_empty()
    );
    assert!(
        matches!(tiles.get(&1).map(|t| t.state), Some(TileState::Requested { token, .. }) if token == new_token),
        "the old failure must not disturb the new attempt: {:?}",
        tiles.get(&1).map(|t| t.state)
    );
    assert_eq!(tiles.reserved(), reserved);
    // The new fetch failing does fail the tile.
    tiles.step(
        4.0,
        TileEvent::ThumbFailed {
            id: 1,
            generation: 0,
            token: new_token,
        },
    );
    assert_eq!(tiles.get(&1).map(|t| t.state), Some(TileState::Failed));
}

#[test]
fn stale_decode_result_after_readmit_is_ignored_and_newer_delivers() {
    // A drop → re-admit while the old decode is still running: the old decode's result
    // (either outcome) is discarded and the newer decode delivers normally.
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let old_token = token_of(&tiles, 1);
    tiles.step(
        1.0,
        TileEvent::ThumbReady {
            id: 1,
            generation: 0,
            token: old_token,
            jpeg: vec![1],
        },
    );
    let fx = tiles.step(
        2.0,
        TileEvent::Viewport {
            visible: vec![2],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    assert!(
        fx.iter().any(|e| match e {
            TileEffect::CancelDecodes { requests } => requests.iter().any(|r| r.id == 1 && r.token == old_token),
            _ => false,
        }),
        "dropping a Decoding tile must cancel its decode by token: {fx:?}"
    );
    // Re-admit, complete the new fetch, start the new decode.
    tiles.step(
        3.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let new_token = token_of(&tiles, 1);
    assert_ne!(old_token, new_token);
    let fx = tiles.step(
        4.0,
        TileEvent::ThumbReady {
            id: 1,
            generation: 0,
            token: new_token,
            jpeg: vec![2],
        },
    );
    assert!(
        fx.iter().any(|e| match e {
            TileEffect::Decode(job) => job.id == 1 && job.token == new_token,
            _ => false,
        }),
        "the new fetch must start a decode with the new token: {fx:?}"
    );
    let reserved = tiles.reserved();
    // The old decode errors late: ignored, still Decoding, reservation kept.
    assert!(
        tiles
            .step(
                5.0,
                TileEvent::Decoded {
                    id: 1,
                    generation: 0,
                    token: old_token,
                    result: Err(ente_media::DecodeError::Malformed("old".into())),
                }
            )
            .is_empty()
    );
    assert!(
        matches!(tiles.get(&1).map(|t| t.state), Some(TileState::Decoding { token, .. }) if token == new_token),
        "the old decode result must not disturb the new attempt: {:?}",
        tiles.get(&1).map(|t| t.state)
    );
    assert_eq!(tiles.reserved(), reserved);
    // The new decode succeeds: Ready + Paint.
    let fx = tiles.step(
        6.0,
        TileEvent::Decoded {
            id: 1,
            generation: 0,
            token: new_token,
            result: Ok(rgba(64)),
        },
    );
    assert!(matches!(tiles.get(&1).map(|t| t.state), Some(TileState::Ready { .. })));
    assert!(fx.iter().any(|e| matches!(e, TileEffect::Paint { .. })));
}

#[test]
fn resize_keeps_in_flight_fetches_and_redoes_only_decodes() {
    // Fetched bytes are resolution-independent (`media::thumbnail` takes no size), so a
    // target_px change keeps in-flight fetches: zero fetch cancels, no generation bump, no
    // DecodeGeneration. Only wrong-resolution decodes and pixels are redone.
    let mut tiles = Tiles::new(Source::Engine);
    let visible: Vec<i64> = (1..=8).collect();
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let tokens: Vec<u64> = visible.iter().map(|&id| token_of(&tiles, id)).collect();
    for &id in &[1, 2] {
        let token = token_of(&tiles, id);
        tiles.step(
            0.1,
            TileEvent::ThumbReady {
                id,
                generation: 0,
                token,
                jpeg: vec![1],
            },
        );
        tiles.step(
            0.2,
            TileEvent::Decoded {
                id,
                generation: 0,
                token,
                result: Ok(rgba(64)),
            },
        );
    }
    let decoding_token = token_of(&tiles, 3);
    tiles.step(
        0.3,
        TileEvent::ThumbReady {
            id: 3,
            generation: 0,
            token: decoding_token,
            jpeg: vec![1],
        },
    );
    // Resize 64 -> 128 px with the same window while all 8 fetches are unresolved.
    let fx = tiles.step(
        1.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring: Vec::new(),
            target_px: 128,
        },
    );
    assert_eq!(tiles.generation(), 0, "resize must not bump the generation");
    assert!(
        !fx.iter()
            .any(|e| matches!(e, TileEffect::CancelThumbnails { .. } | TileEffect::DecodeGeneration(_))),
        "resize must cancel no fetch and move no generation: {fx:?}"
    );
    // Kept fetches (4..=8) are never re-requested and keep their tokens.
    let requested: Vec<(i64, u64)> = fx
        .iter()
        .flat_map(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => requests.iter().map(|r| (r.id, r.token)).collect(),
            _ => Vec::new(),
        })
        .collect();
    assert!(
        requested.iter().all(|(id, _)| ![4, 5, 6, 7, 8].contains(id)),
        "in-flight fetches must not restart on resize: {requested:?}"
    );
    for (&id, &token) in visible.iter().zip(&tokens) {
        if (4..=8).contains(&id) {
            assert_eq!(
                token_of_opt(&tiles, id),
                Some(token),
                "kept tile {id} must retain its attempt token across resize"
            );
        }
    }
    // The wrong-resolution decode cancels by its old token; dropped Ready tiles and the
    // dropped decode re-request with fresh tokens.
    let mut cancelled: Vec<(i64, u64)> = fx
        .iter()
        .flat_map(|e| match e {
            TileEffect::CancelDecodes { requests } => requests.iter().map(|r| (r.id, r.token)).collect(),
            _ => Vec::new(),
        })
        .collect();
    cancelled.sort_unstable();
    assert_eq!(cancelled, vec![(3, decoding_token)]);
    let mut wanted = requested.clone();
    wanted.sort_unstable();
    assert_eq!(
        wanted.len(),
        3,
        "only the dropped decode and pixels re-request: {requested:?}"
    );
    assert!(wanted.iter().all(|(id, _)| [1, 2, 3].contains(id)));
    assert!(
        wanted.iter().all(|(_, token)| !tokens.contains(token)),
        "re-admissions must mint fresh tokens: {wanted:?}"
    );
    assert_eq!(
        tiles.reserved(),
        8 * 128 * 128 * 4,
        "reservations must be re-costed, never double-counted"
    );
    // The old decode's late answer is ignored; the re-fetch decodes at the new size.
    let new_token = token_of(&tiles, 3);
    let fx = tiles.step(
        3.0,
        TileEvent::ThumbReady {
            id: 3,
            generation: 0,
            token: new_token,
            jpeg: vec![2],
        },
    );
    assert!(
        fx.iter().any(|e| match e {
            TileEffect::Decode(job) => job.id == 3 && job.token == new_token && job.target_px == 128,
            _ => false,
        }),
        "the re-fetch must decode at the new target_px: {fx:?}"
    );
    // The old decode answers after the new fetch completed: still ignored (pins the token
    // check — a state-only check would accept it now that the tile is Decoding again).
    let old_decode = tiles.step(
        4.0,
        TileEvent::Decoded {
            id: 3,
            generation: 0,
            token: decoding_token,
            result: Ok(rgba(64)),
        },
    );
    assert!(old_decode.is_empty(), "stale decode must be ignored: {old_decode:?}");
    assert!(matches!(tiles.get(&3).map(|t| t.state), Some(TileState::Decoding { token, .. }) if token == new_token));
    tiles.step(
        5.0,
        TileEvent::Decoded {
            id: 3,
            generation: 0,
            token: new_token,
            result: Ok(rgba(128)),
        },
    );
    assert!(matches!(tiles.get(&3).map(|t| t.state), Some(TileState::Ready { .. })));
}

#[test]
fn rest_dropping_decoding_tile_cancels_decode_by_token() {
    // A ring tile mid-decode dropped by Rest cancels by (id, token); after re-admit the
    // old decode's answer is ignored and the new decode delivers.
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: vec![2],
            target_px: 64,
        },
    );
    for id in [1, 2] {
        tiles.step(
            0.1,
            TileEvent::ThumbReady {
                id,
                generation: 0,
                token: token_of(&tiles, id),
                jpeg: vec![1],
            },
        );
    }
    let old_token = token_of(&tiles, 2);
    let fx = tiles.step(1.0, TileEvent::Rest);
    assert!(
        fx.iter().any(|e| match e {
            TileEffect::CancelDecodes { requests } => requests.iter().any(|r| r.id == 2 && r.token == old_token),
            _ => false,
        }),
        "Rest dropping a Decoding tile must cancel its decode by token: {fx:?}"
    );
    assert!(tiles.get(&2).is_none());
    // Re-admit the ring: fresh token, new fetch, new decode.
    tiles.step(
        2.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: vec![2],
            target_px: 64,
        },
    );
    let new_token = token_of(&tiles, 2);
    assert_ne!(old_token, new_token);
    tiles.step(
        3.0,
        TileEvent::ThumbReady {
            id: 2,
            generation: 0,
            token: new_token,
            jpeg: vec![2],
        },
    );
    assert!(
        tiles
            .step(
                4.0,
                TileEvent::Decoded {
                    id: 2,
                    generation: 0,
                    token: old_token,
                    result: Ok(rgba(64)),
                }
            )
            .is_empty(),
        "the old decode result must never deliver to the re-admitted tile"
    );
    assert!(matches!(
        tiles.get(&2).map(|t| t.state),
        Some(TileState::Decoding { token, .. }) if token == new_token
    ));
    tiles.step(
        5.0,
        TileEvent::Decoded {
            id: 2,
            generation: 0,
            token: new_token,
            result: Ok(rgba(64)),
        },
    );
    assert!(matches!(tiles.get(&2).map(|t| t.state), Some(TileState::Ready { .. })));
}

#[test]
fn resize_with_clear_failed_retries_visible_failed_tiles() {
    // A synced reload that also changes size retries still-visible Failed tiles like the
    // same-size path, while ring Failed entries stay Failed and healthy fetches are kept.
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: vec![2],
            target_px: 64,
        },
    );
    for id in [1, 2] {
        tiles.step(
            0.1,
            TileEvent::ThumbFailed {
                id,
                generation: 0,
                token: token_of(&tiles, id),
            },
        );
    }
    assert_eq!(tiles.get(&1).map(|t| t.state), Some(TileState::Failed));
    assert_eq!(tiles.get(&2).map(|t| t.state), Some(TileState::Failed));
    let fx = tiles.step(
        0.2,
        TileEvent::TimelineViewport {
            visible: vec![1, 3],
            ring: vec![2],
            target_px: 128,
            clear_failed: true,
        },
    );
    assert_eq!(tiles.generation(), 0, "resize must not bump the generation");
    let requested: Vec<i64> = fx
        .iter()
        .flat_map(|e| match e {
            TileEffect::RequestThumbnails { requests, .. } => requests.iter().map(|r| r.id).collect(),
            _ => Vec::new(),
        })
        .collect();
    assert!(
        requested.contains(&1),
        "visible Failed tile must retry at the new size: {requested:?}"
    );
    assert!(requested.contains(&3), "new visible tile must request: {requested:?}");
    assert!(
        !requested.contains(&2),
        "ring Failed tile must stay Failed: {requested:?}"
    );
    assert!(
        matches!(
            tiles.get(&1).map(|t| t.state),
            Some(TileState::Requested { attempt: 0, .. })
        ),
        "visible Failed tile restarts at attempt 0"
    );
    assert_eq!(tiles.get(&2).map(|t| t.state), Some(TileState::Failed));
    assert!(
        !fx.iter().any(|e| matches!(
            e,
            TileEffect::CancelThumbnails { .. } | TileEffect::CancelDecodes { .. } | TileEffect::DecodeGeneration(_)
        )),
        "no in-flight work existed, so resize emits no cancel: {fx:?}"
    );
}

#[test]
fn answers_require_current_generation_and_token() {
    // Neither dimension alone suffices: a current-token answer at a stale generation and a
    // current-generation answer with a stale token are both no-ops.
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
    let reserved = tiles.reserved();
    // Right token, stale (future) generation: ignored.
    assert!(
        tiles
            .step(
                1.0,
                TileEvent::ThumbReady {
                    id: 1,
                    generation: 1,
                    token,
                    jpeg: vec![1]
                }
            )
            .is_empty()
    );
    assert!(
        tiles
            .step(
                1.0,
                TileEvent::ThumbFailed {
                    id: 1,
                    generation: 1,
                    token
                }
            )
            .is_empty()
    );
    assert!(
        tiles
            .step(
                1.0,
                TileEvent::Decoded {
                    id: 1,
                    generation: 1,
                    token,
                    result: Ok(rgba(64))
                }
            )
            .is_empty()
    );
    // Right generation, stale token: ignored, no Backoff, no Failed.
    assert!(
        tiles
            .step(
                1.0,
                TileEvent::ThumbFailed {
                    id: 1,
                    generation: 0,
                    token: u64::MAX
                }
            )
            .is_empty()
    );
    assert!(
        tiles
            .step(
                1.0,
                TileEvent::Decoded {
                    id: 1,
                    generation: 0,
                    token: u64::MAX,
                    result: Ok(rgba(64))
                }
            )
            .is_empty()
    );
    assert!(
        tiles
            .step(
                1.0,
                TileEvent::Overloaded {
                    generation: 0,
                    requests: vec![TileToken { id: 1, token: u64::MAX }],
                    overflowed: false,
                    watermark: 0,
                }
            )
            .is_empty()
    );
    assert!(matches!(
        tiles.get(&1).map(|t| t.state),
        Some(TileState::Requested { token: t, .. }) if t == token
    ));
    assert_eq!(tiles.reserved(), reserved);
    assert!(tiles.next_wake().is_none(), "stale answers must not arm a timer");
    // Right generation and right token still progresses.
    tiles.step(
        2.0,
        TileEvent::ThumbReady {
            id: 1,
            generation: 0,
            token,
            jpeg: vec![1],
        },
    );
    assert!(matches!(
        tiles.get(&1).map(|t| t.state),
        Some(TileState::Decoding { token: t, .. }) if t == token
    ));
    // A decode with the live token but a wrong generation is ignored in Decoding too.
    let wrong_gen = tiles.step(
        2.0,
        TileEvent::Decoded {
            id: 1,
            generation: 1,
            token,
            result: Ok(rgba(64)),
        },
    );
    assert!(wrong_gen.is_empty(), "wrong-generation decode must emit nothing");
    assert!(matches!(
        tiles.get(&1).map(|t| t.state),
        Some(TileState::Decoding { token: t, .. }) if t == token
    ));
    let fx = tiles.step(
        3.0,
        TileEvent::Decoded {
            id: 1,
            generation: 0,
            token,
            result: Ok(rgba(64)),
        },
    );
    assert!(matches!(tiles.get(&1).map(|t| t.state), Some(TileState::Ready { .. })));
    assert!(fx.iter().any(|e| matches!(e, TileEffect::Paint { .. })));
}

fn token_of_opt(tiles: &Tiles, id: i64) -> Option<u64> {
    match tiles.get(&id).map(|t| t.state) {
        Some(TileState::Requested { token, .. } | TileState::Decoding { token, .. }) => Some(token),
        _ => None,
    }
}

#[test]
fn stale_truncated_overload_does_not_defer_the_replacement_attempt() {
    // A stale truncated notice names only the old token; the replacement postdates the
    // covered range, so it must stay Requested instead of deferring the old batch.
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![7],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let old_token = token_of(&tiles, 7);
    tiles.step(
        1.0,
        TileEvent::Viewport {
            visible: vec![8],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    tiles.step(
        2.0,
        TileEvent::Viewport {
            visible: vec![7],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let new_token = token_of(&tiles, 7);
    assert_ne!(old_token, new_token, "re-admission must mint a fresh token");
    let fx = tiles.step(
        3.0,
        TileEvent::Overloaded {
            generation: 0,
            requests: vec![TileToken {
                id: 7,
                token: old_token,
            }],
            overflowed: true,
            watermark: old_token,
        },
    );
    assert!(
        matches!(tiles.get(&7).map(|t| t.state), Some(TileState::Requested { token, .. }) if token == new_token),
        "a stale truncated notice must not defer the replacement attempt: {:?}",
        tiles.get(&7).map(|t| t.state)
    );
    assert!(fx.is_empty(), "a stale notice must defer nothing: {fx:?}");
    // A thousand more stale notices stay quiet instead of marching it toward Failed.
    for _ in 0..1000 {
        let again = tiles.step(
            3.0,
            TileEvent::Overloaded {
                generation: 0,
                requests: vec![TileToken {
                    id: 7,
                    token: old_token,
                }],
                overflowed: true,
                watermark: old_token,
            },
        );
        assert!(
            matches!(tiles.get(&7).map(|t| t.state), Some(TileState::Requested { token, .. }) if token == new_token)
        );
        assert!(again.is_empty(), "a stale notice must emit nothing: {again:?}");
    }
    assert!(tiles.next_wake().is_none());
    let fx = tiles.step(
        4.0,
        TileEvent::ThumbReady {
            id: 7,
            generation: 0,
            token: new_token,
            jpeg: vec![1],
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, TileEffect::Decode(job) if job.id == 7 && job.token == new_token)),
        "the replacement's healthy fetch must still decode: {fx:?}"
    );
}
