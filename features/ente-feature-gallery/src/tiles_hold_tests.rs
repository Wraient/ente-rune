//! Held-payload behaviour after decode-pool backpressure (issue #17): strict byte budget,
//! immediate cancellation, bounded retries and a drive-to-silence probe.

use super::*;

fn token_of(tiles: &Tiles, id: i64) -> u64 {
    match tiles.get(&id).map(|t| &t.state) {
        Some(
            TileState::Requested { token, .. }
            | TileState::DecodeHeld { token, .. }
            | TileState::Decoding { token, .. },
        ) => *token,
        other => panic!("tile {id} has no in-flight token: {other:?}"),
    }
}

fn request_tokens(fx: &[TileEffect]) -> Vec<TileToken> {
    fx.iter()
        .flat_map(|effect| match effect {
            TileEffect::RequestThumbnails { requests, .. } => requests.clone(),
            _ => Vec::new(),
        })
        .collect()
}

fn ready(tiles: &mut Tiles, id: i64, payload: Vec<u8>) {
    tiles.step(
        0.0,
        TileEvent::ThumbReady {
            id,
            generation: tiles.generation(),
            token: token_of(tiles, id),
            jpeg: payload,
        },
    );
}

fn full(tiles: &mut Tiles, id: i64) -> Vec<TileEffect> {
    tiles.step(
        0.0,
        TileEvent::DecodeFull {
            generation: tiles.generation(),
            requests: vec![TileToken {
                id,
                token: token_of(tiles, id),
            }],
        },
    )
}

#[test]
fn retained_encoded_bytes_stop_at_the_budget_and_overflow_fails_after_the_cap() {
    const PAYLOAD: usize = 1024 * 1024;
    let overflow = MAX_RETAINED_ENCODED_BYTES / PAYLOAD + 1;
    let overflow_id = overflow as i64;
    let mut tiles = Tiles::new(Source::Engine);
    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: (1..=overflow as i64).collect(),
            ring: Vec::new(),
            target_px: 64,
        },
    );
    assert_eq!(request_tokens(&fx).len(), overflow);
    for id in 1..=overflow as i64 {
        ready(&mut tiles, id, vec![0; PAYLOAD]);
    }
    // The first 32 payloads fit the budget as `Decoding`; the 33rd overflows at fetch time and
    // releases its reservation with a counted attempt, then refetches only on its wake.
    assert_eq!(
        tiles.retained_encoded_bytes(),
        MAX_RETAINED_ENCODED_BYTES,
        "retained bytes must stop exactly at the budget"
    );
    assert!(
        matches!(
            tiles.get(&overflow_id).map(|t| &t.state),
            Some(TileState::Backoff { attempt: 1, .. })
        ),
        "the overflow payload is dropped and counted: {:?}",
        tiles.get(&overflow_id).map(|t| &t.state)
    );
    assert_eq!(
        tiles.reserved(),
        (overflow - 1) * 64 * 64 * 4,
        "the overflow tile's decoded-pixel reservation is released"
    );
    for id in 1..=overflow as i64 - 1 {
        let fx = full(&mut tiles, id);
        assert!(
            !fx.iter().any(|e| matches!(e, TileEffect::RequestThumbnails { .. })),
            "holding must never re-request the engine: {fx:?}"
        );
    }
    assert_eq!(tiles.held_count(), overflow - 1);
    assert_eq!(tiles.retained_encoded_bytes(), MAX_RETAINED_ENCODED_BYTES);

    // Persistent budget saturation is bounded: each overflow refetch spends an attempt and
    // the tile reaches Failed instead of refetching forever.
    let mut refetches = 0usize;
    while let Some(due) = tiles.next_wake() {
        tiles.step(due, TileEvent::Wake);
        let fx = tiles.step(
            due,
            TileEvent::ThumbReady {
                id: overflow_id,
                generation: 0,
                token: token_of(&tiles, overflow_id),
                jpeg: vec![0; PAYLOAD],
            },
        );
        assert!(
            !fx.iter().any(|e| matches!(e, TileEffect::Decode(_))),
            "an over-budget payload must not be decoded or retained: {fx:?}"
        );
        refetches += 1;
        assert!(refetches <= usize::from(MAX_ATTEMPTS) + 1, "overflow loop never ends");
    }
    assert_eq!(
        refetches,
        usize::from(MAX_ATTEMPTS),
        "the overflow refetch is a counted attempt, bounded by MAX_ATTEMPTS"
    );
    assert_eq!(tiles.get(&overflow_id).map(|t| &t.state), Some(&TileState::Failed));
    assert_eq!(tiles.retained_encoded_bytes(), MAX_RETAINED_ENCODED_BYTES);
    assert!(tiles.next_wake().is_none(), "Failed is terminal with no armed timer");

    // The held budget itself still releases to capacity signals.
    let fx = tiles.step(0.0, TileEvent::DecodeCapacity { slots: overflow - 1 });
    assert_eq!(
        fx.iter().filter(|e| matches!(e, TileEffect::Decode(_))).count(),
        overflow - 1,
        "one freed slot retries one held payload"
    );
    assert_eq!(
        tiles.retained_encoded_bytes(),
        MAX_RETAINED_ENCODED_BYTES,
        "a retried payload stays in the tile budget until its answer is applied"
    );
    assert_eq!(tiles.held_count(), 0);
    assert!(!fx.iter().any(|e| matches!(e, TileEffect::RequestThumbnails { .. })));
    let jobs: Vec<(i64, u64)> = fx
        .iter()
        .filter_map(|e| match e {
            TileEffect::Decode(job) => Some((job.id, job.token)),
            _ => None,
        })
        .collect();
    for (id, token) in jobs {
        tiles.step(
            0.0,
            TileEvent::Decoded {
                id,
                generation: 0,
                token,
                result: Ok(Rgba {
                    width: 64,
                    height: 64,
                    pixels: vec![0; 64 * 64 * 4],
                }),
            },
        );
    }
    assert_eq!(tiles.retained_encoded_bytes(), 0);
}

#[test]
fn scroll_away_and_clear_release_retained_bytes_immediately() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    ready(&mut tiles, 1, vec![0; 100]);
    full(&mut tiles, 1);
    assert_eq!(tiles.retained_encoded_bytes(), 100);

    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![2],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    assert_eq!(
        tiles.retained_encoded_bytes(),
        0,
        "scroll-away drops held bytes at once"
    );
    assert!(tiles.get(&1).is_none());
    assert_eq!(tiles.reserved(), 64 * 64 * 4, "only tile 2 keeps its reservation");

    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![3],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    ready(&mut tiles, 3, vec![0; 128]);
    full(&mut tiles, 3);
    assert_eq!(tiles.retained_encoded_bytes(), 128);
    tiles.step(0.0, TileEvent::Clear);
    assert_eq!(tiles.retained_encoded_bytes(), 0);
    assert_eq!(tiles.reserved(), 0);
    assert!(tiles.is_empty());

    // A decoding payload leaving through a same-size scroll must be released with its cancel.
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![6],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    ready(&mut tiles, 6, vec![0; 48]);
    assert_eq!(tiles.retained_encoded_bytes(), 48);
    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![7],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    assert_eq!(tiles.retained_encoded_bytes(), 0);
    assert!(
        fx.iter().any(|e| matches!(e, TileEffect::CancelDecodes { .. })),
        "the dropped decode keeps its token cancel: {fx:?}"
    );

    // A decoding payload leaving through a resize must be released with its cancel.
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![4],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    ready(&mut tiles, 4, vec![0; 64]);
    assert_eq!(tiles.retained_encoded_bytes(), 64);
    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![5],
            ring: Vec::new(),
            target_px: 128,
        },
    );
    assert_eq!(tiles.retained_encoded_bytes(), 0);
    assert!(
        fx.iter().any(|e| matches!(e, TileEffect::CancelDecodes { .. })),
        "the dropped decode keeps its token cancel: {fx:?}"
    );
}

#[test]
fn drive_to_silence_under_a_thousand_saturations() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 192,
        },
    );
    ready(&mut tiles, 1, vec![0; 256]);
    full(&mut tiles, 1);
    let token = token_of(&tiles, 1);

    for round in 0..1000 {
        let fx = tiles.step(
            0.0,
            TileEvent::DecodeFull {
                generation: 0,
                requests: vec![TileToken { id: 1, token }],
            },
        );
        assert!(fx.is_empty(), "round {round}: saturation must stay quiet: {fx:?}");
    }
    assert!(
        matches!(
            tiles.get(&1).map(|t| &t.state),
            Some(TileState::DecodeHeld { token: t, attempt: 0, .. }) if *t == token
        ),
        "saturating does not spend an attempt or lose the payload"
    );
    assert_eq!(tiles.retained_encoded_bytes(), 256);
    assert_eq!(tiles.pending(), 1);
    assert!(
        tiles.next_wake().is_none(),
        "a held payload arms no timer: silence is reached without a wake loop"
    );

    // One capacity signal and one result finish the tile; no fetch, no timer.
    let fx = tiles.step(0.0, TileEvent::DecodeCapacity { slots: 1 });
    assert!(fx.iter().any(|e| matches!(e, TileEffect::Decode(_))));
    tiles.step(
        0.0,
        TileEvent::Decoded {
            id: 1,
            generation: 0,
            token,
            result: Ok(Rgba {
                width: 192,
                height: 192,
                pixels: vec![0; 192 * 192 * 4],
            }),
        },
    );
    assert_eq!(tiles.pending(), 0);
    assert_eq!(tiles.retained_encoded_bytes(), 0);
    assert!(tiles.next_wake().is_none());
    assert!(tiles.step(1.0, TileEvent::Wake).is_empty());
}

#[test]
fn retry_held_is_bounded_by_the_reported_slots() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1, 2, 3],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    for id in 1..=3 {
        ready(&mut tiles, id, vec![0; 16]);
        full(&mut tiles, id);
    }
    assert_eq!(tiles.held_count(), 3);

    let fx = tiles.step(0.0, TileEvent::DecodeCapacity { slots: 2 });
    let retried: Vec<i64> = fx
        .iter()
        .filter_map(|e| match e {
            TileEffect::Decode(job) => Some(job.id),
            _ => None,
        })
        .collect();
    assert_eq!(retried, vec![1, 2], "window order, never more than the freed slots");
    assert_eq!(tiles.held_count(), 1);

    let fx = tiles.step(0.0, TileEvent::DecodeCapacity { slots: 1 });
    assert_eq!(fx.iter().filter(|e| matches!(e, TileEffect::Decode(_))).count(), 1);
    assert_eq!(tiles.held_count(), 0);

    // No repeated submission of an already-retried tile.
    assert!(
        tiles
            .step(0.0, TileEvent::DecodeCapacity { slots: 1 })
            .iter()
            .all(|e| !matches!(e, TileEffect::Decode(_)))
    );
}

#[test]
fn a_resize_keeps_the_held_payload_and_reuses_its_attempt_token() {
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
    ready(&mut tiles, 1, vec![0; 64]);
    full(&mut tiles, 1);
    assert_eq!(tiles.retained_encoded_bytes(), 64);

    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 128,
        },
    );
    assert!(
        !fx.iter().any(|e| matches!(e, TileEffect::RequestThumbnails { .. })),
        "a resize must not refetch a held payload: {fx:?}"
    );
    assert_eq!(tiles.retained_encoded_bytes(), 64);
    assert_eq!(
        tiles.get(&1).map(|t| t.state.clone()),
        Some(TileState::DecodeHeld {
            generation: 0,
            token,
            attempt: 0,
            bytes: 128 * 128 * 4,
            source: JobSource::from(vec![0; 64]),
        })
    );

    let fx = tiles.step(0.0, TileEvent::DecodeCapacity { slots: 1 });
    let job = fx
        .iter()
        .find_map(|e| match e {
            TileEffect::Decode(job) => Some(job),
            _ => None,
        })
        .expect("held payload retries after the resize");
    assert_eq!((job.token, job.target_px), (token, 128));
}

#[test]
fn an_oversized_payload_fails_without_holding_or_decoding() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let fx = tiles.step(
        0.0,
        TileEvent::ThumbReady {
            id: 1,
            generation: 0,
            token: token_of(&tiles, 1),
            jpeg: vec![0; MAX_ENCODED_BYTES + 1],
        },
    );
    assert!(!fx.iter().any(|e| matches!(e, TileEffect::Decode(_))));
    assert_eq!(tiles.get(&1).map(|t| &t.state), Some(&TileState::Failed));
    assert_eq!(tiles.retained_encoded_bytes(), 0);
    assert_eq!(tiles.reserved(), 0);
    assert_eq!(tiles.pending(), 0);
}

#[test]
fn a_rejected_decode_releases_its_retained_payload() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    ready(&mut tiles, 1, vec![0; 96]);
    assert_eq!(tiles.retained_encoded_bytes(), 96);
    tiles.step(
        0.0,
        TileEvent::DecodeRejected {
            generation: 0,
            requests: vec![TileToken {
                id: 1,
                token: token_of(&tiles, 1),
            }],
        },
    );
    assert_eq!(
        tiles.retained_encoded_bytes(),
        0,
        "a rejected decode can never answer, so its payload must be released"
    );
    assert!(matches!(
        tiles.get(&1).map(|t| &t.state),
        Some(TileState::Backoff { attempt: 1, .. })
    ));
}

#[test]
fn a_resize_dropping_a_decoding_payload_releases_its_retained_bytes() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    ready(&mut tiles, 1, vec![0; 80]);
    assert_eq!(tiles.retained_encoded_bytes(), 80);
    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 128,
        },
    );
    assert_eq!(
        tiles.retained_encoded_bytes(),
        0,
        "the wrong-resolution decode and its payload are dropped"
    );
    assert!(
        fx.iter().any(|e| matches!(e, TileEffect::CancelDecodes { .. })),
        "the dropped decode is cancelled by token: {fx:?}"
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, TileEffect::RequestThumbnails { requests, .. }
            if requests.iter().any(|r| r.id == 1))),
        "the re-admitted tile fetches again: {fx:?}"
    );
}
