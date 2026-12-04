//! Held-payload behaviour after decode-pool backpressure (issue #17): strict byte budget,
//! immediate cancellation, bounded retries and a drive-to-silence probe.

use super::*;
use ente_media::DropReason;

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

fn rgba64() -> Rgba {
    Rgba {
        width: 64,
        height: 64,
        pixels: vec![0; 64 * 64 * 4],
    }
}

fn collect_effects(fx: Vec<TileEffect>, requests: &mut Vec<TileToken>, decodes: &mut Vec<(i64, u64)>) {
    for effect in fx {
        match effect {
            TileEffect::RequestThumbnails { requests: batch, .. } => requests.extend(batch),
            TileEffect::Decode(job) => decodes.push((job.id, job.token)),
            _ => {}
        }
    }
}

/// Answers every outstanding fetch with a worst-case payload. A bounded budget makes a gate
/// regression (a deferred payload that immediately re-requests) fail with the last request.
fn answer_requests(tiles: &mut Tiles, requests: &mut Vec<TileToken>, decodes: &mut Vec<(i64, u64)>, payload: usize) {
    const MAX_ANSWERED_REQUESTS: usize = 1024;
    let mut answered = 0usize;
    while !requests.is_empty() {
        let request = requests.remove(0);
        answered += 1;
        assert!(
            answered <= MAX_ANSWERED_REQUESTS,
            "request driver did not quiesce after {answered} answers: last={request:?} retained={} pending={}",
            tiles.retained_encoded_bytes(),
            tiles.pending()
        );
        let fx = tiles.step(
            0.0,
            TileEvent::ThumbReady {
                id: request.id,
                generation: tiles.generation(),
                token: request.token,
                jpeg: vec![0; payload],
            },
        );
        collect_effects(fx, requests, decodes);
    }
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

/// A dropped outcome for a token no tile owns: it frees one decode slot, so it retries
/// exactly one held payload without touching any tile state.
fn stale_drop(tiles: &mut Tiles) -> Vec<TileEffect> {
    tiles.step(
        0.0,
        TileEvent::Dropped {
            id: 0,
            generation: 0,
            token: u64::MAX,
            reason: DropReason::Cancelled,
        },
    )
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
fn retained_encoded_bytes_stop_at_the_budget_and_overflow_defers_uncharged() {
    const PAYLOAD: usize = 1024 * 1024;
    let total = MAX_RETAINED_ENCODED_BYTES / PAYLOAD;
    let overflow = total + 1;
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
    // The first 32 payloads fit as `Decoding`; the 33rd overflows at fetch time and drops to
    // `Deferred` without a reservation, a timer or an attempt.
    assert_eq!(
        tiles.retained_encoded_bytes(),
        MAX_RETAINED_ENCODED_BYTES,
        "retained bytes must stop exactly at the budget"
    );
    assert!(
        matches!(
            tiles.get(&overflow_id).map(|t| &t.state),
            Some(TileState::Deferred { attempt: 0 })
        ),
        "the overflow payload is dropped and deferred: {:?}",
        tiles.get(&overflow_id).map(|t| &t.state)
    );
    assert_eq!(
        tiles.reserved(),
        total * 64 * 64 * 4,
        "the deferred tile holds no decoded-pixel reservation"
    );
    assert!(tiles.next_wake().is_none(), "a deferred tile arms no timer");
    for id in 1..=total as i64 {
        let fx = full(&mut tiles, id);
        assert!(
            !fx.iter().any(|e| matches!(e, TileEffect::RequestThumbnails { .. })),
            "holding must never re-request the engine: {fx:?}"
        );
    }
    assert_eq!(tiles.held_count(), total);
    assert_eq!(tiles.retained_encoded_bytes(), MAX_RETAINED_ENCODED_BYTES);

    // Each token-scoped dropped outcome retries exactly one held payload. The gate stays
    // closed while the budget is full, so the deferred tile starts no new fetch.
    let mut fx = Vec::new();
    for _ in 0..total {
        fx.extend(stale_drop(&mut tiles));
    }
    assert_eq!(
        fx.iter().filter(|e| matches!(e, TileEffect::Decode(_))).count(),
        total,
        "one dropped outcome retries one held payload"
    );
    assert!(
        !fx.iter().any(|e| matches!(e, TileEffect::RequestThumbnails { .. })),
        "no new fetch while a worst-case payload has no headroom: {fx:?}"
    );
    assert!(
        matches!(
            tiles.get(&overflow_id).map(|t| &t.state),
            Some(TileState::Deferred { attempt: 0 })
        ),
        "the deferred tile waits without a timer"
    );
    assert_eq!(tiles.retained_encoded_bytes(), MAX_RETAINED_ENCODED_BYTES);

    // Applying the answers frees retained bytes. Once headroom exists, admission fetches the
    // deferred tile; it is never Failed and no attempt was spent.
    let jobs: Vec<(i64, u64)> = fx
        .iter()
        .filter_map(|e| match e {
            TileEffect::Decode(job) => Some((job.id, job.token)),
            _ => None,
        })
        .collect();
    let mut promoted = None;
    for (id, token) in jobs {
        let fx = tiles.step(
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
        if let Some(request) = request_tokens(&fx).into_iter().find(|r| r.id == overflow_id) {
            promoted = Some(request);
        }
    }
    let promoted = promoted.expect("deferred tile must be admitted once headroom returns");
    assert_eq!(tiles.retained_encoded_bytes(), 0);
    assert_eq!(
        tiles.get(&overflow_id).map(|t| &t.state),
        Some(&TileState::Requested {
            generation: 0,
            token: promoted.token,
            attempt: 0,
            bytes: 64 * 64 * 4,
        })
    );
    tiles.step(
        0.0,
        TileEvent::ThumbReady {
            id: overflow_id,
            generation: 0,
            token: promoted.token,
            jpeg: vec![0; PAYLOAD],
        },
    );
    tiles.step(
        0.0,
        TileEvent::Decoded {
            id: overflow_id,
            generation: 0,
            token: promoted.token,
            result: Ok(Rgba {
                width: 64,
                height: 64,
                pixels: vec![0; 64 * 64 * 4],
            }),
        },
    );
    assert_eq!(tiles.pending(), 0);
    assert_eq!(tiles.retained_encoded_bytes(), 0);
    assert!(tiles.next_wake().is_none());
    assert!(tiles.iter().all(|(_, t)| !matches!(&t.state, TileState::Failed)));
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

    // Every round submits the held payload again and refuses that fresh submit. The retry must
    // keep the same token, bytes and attempt, with no fetch and no timer.
    for round in 0..1000 {
        let fx = stale_drop(&mut tiles);
        let retried: Vec<(i64, u64)> = fx
            .iter()
            .filter_map(|effect| match effect {
                TileEffect::Decode(job) => Some((job.id, job.token)),
                _ => None,
            })
            .collect();
        assert_eq!(
            retried,
            vec![(1, token)],
            "round {round}: one fresh retry with the same token"
        );
        assert!(
            !fx.iter().any(|e| matches!(e, TileEffect::RequestThumbnails { .. })),
            "round {round}: retry must not fetch"
        );
        assert!(matches!(
            tiles.get(&1).map(|t| &t.state),
            Some(TileState::Decoding { token: t, .. }) if *t == token
        ));

        let fx = tiles.step(
            0.0,
            TileEvent::DecodeFull {
                generation: 0,
                requests: vec![TileToken { id: 1, token }],
            },
        );
        assert!(fx.is_empty(), "round {round}: refusal must stay quiet: {fx:?}");
        assert!(
            matches!(
                tiles.get(&1).map(|t| &t.state),
                Some(TileState::DecodeHeld { token: t, attempt: 0, .. }) if *t == token
            ),
            "round {round}: the refused submit keeps its payload and attempt"
        );
        assert_eq!(tiles.retained_encoded_bytes(), 256);
        assert_eq!(tiles.pending(), 1);
        assert!(
            tiles.next_wake().is_none(),
            "round {round}: a held payload arms no timer"
        );
    }

    // A duplicate refusal for an already-held tile is a separate no-op.
    let fx = tiles.step(
        0.0,
        TileEvent::DecodeFull {
            generation: 0,
            requests: vec![TileToken { id: 1, token }],
        },
    );
    assert!(fx.is_empty(), "duplicate refusal must be a no-op: {fx:?}");
    assert!(matches!(
        tiles.get(&1).map(|t| &t.state),
        Some(TileState::DecodeHeld { token: t, attempt: 0, .. }) if *t == token
    ));

    // One final dropped outcome and one successful result finish the tile; no fetch, no timer.
    let fx = stale_drop(&mut tiles);
    assert!(
        fx.iter()
            .any(|e| matches!(e, TileEffect::Decode(job) if job.token == token))
    );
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
fn each_dropped_outcome_retries_exactly_one_held_payload() {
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

    let fx = stale_drop(&mut tiles);
    let retried: Vec<i64> = fx
        .iter()
        .filter_map(|e| match e {
            TileEffect::Decode(job) => Some(job.id),
            _ => None,
        })
        .collect();
    assert_eq!(retried, vec![1], "one outcome retries one held payload in window order");
    assert_eq!(tiles.held_count(), 2);

    let fx = stale_drop(&mut tiles);
    assert_eq!(fx.iter().filter(|e| matches!(e, TileEffect::Decode(_))).count(), 1);
    assert_eq!(tiles.held_count(), 1);
    let _ = stale_drop(&mut tiles);
    assert_eq!(tiles.held_count(), 0);

    // No repeated submission of an already-retried tile.
    assert!(
        stale_drop(&mut tiles)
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

    let fx = stale_drop(&mut tiles);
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

#[test]
fn long_scroll_with_a_saturated_pool_and_over_budget_payloads_never_fails_a_visible_tile() {
    const PAYLOAD: usize = MAX_ENCODED_BYTES; // 4 MiB: eight fill the 32 MiB tile budget
    fn refuse(tiles: &mut Tiles, id: i64, decodes: &mut Vec<(i64, u64)>) {
        decodes.retain(|(job, _)| *job != id);
        full(tiles, id);
    }

    let mut tiles = Tiles::new(Source::Engine);
    let mut requests = Vec::new();
    let mut decodes = Vec::new();

    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: (1..=8).collect(),
            ring: Vec::new(),
            target_px: 64,
        },
    );
    collect_effects(fx, &mut requests, &mut decodes);
    answer_requests(&mut tiles, &mut requests, &mut decodes, PAYLOAD);
    assert_eq!(tiles.retained_encoded_bytes(), MAX_RETAINED_ENCODED_BYTES);
    assert_eq!(decodes.len(), 8, "eight fresh fetches emitted decodes");
    // The fake pool refuses every fresh job: hold the payloads, spend no attempts.
    for id in 1..=8 {
        refuse(&mut tiles, id, &mut decodes);
    }
    assert!(decodes.is_empty());
    assert_eq!(tiles.held_count(), 8);

    // Scroll to a larger overlapping window. The 1,2 payloads leave, but the six held
    // payloads close the admission gate for the six new tiles: no upstream fetch yet.
    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: (3..=14).collect(),
            ring: Vec::new(),
            target_px: 64,
        },
    );
    assert!(
        !fx.iter().any(|e| matches!(e, TileEffect::RequestThumbnails { .. })),
        "no new fetch while held payloads wait for capacity: {fx:?}"
    );
    assert_eq!(tiles.retained_encoded_bytes(), 6 * PAYLOAD);
    assert!(tiles.next_wake().is_none());

    // Six dropped outcomes free six slots: retry the held payloads, then admission fetches
    // the six new tiles.
    let mut fx = Vec::new();
    for _ in 0..6 {
        fx.extend(stale_drop(&mut tiles));
    }
    collect_effects(fx, &mut requests, &mut decodes);
    assert_eq!(requests.len(), 6, "new window tiles start fetching: {requests:?}");
    assert_eq!(decodes.len(), 6, "six held payloads retry: {decodes:?}");
    answer_requests(&mut tiles, &mut requests, &mut decodes, PAYLOAD);
    assert_eq!(tiles.retained_encoded_bytes(), MAX_RETAINED_ENCODED_BYTES);
    let deferred: Vec<i64> = (3..=14)
        .filter(|id| matches!(tiles.get(id).map(|t| &t.state), Some(TileState::Deferred { .. })))
        .collect();
    assert_eq!(deferred, vec![11, 12, 13, 14], "overflow tiles wait without a timer");
    assert!(
        tiles.iter().all(|(_, t)| !matches!(&t.state, TileState::Failed)),
        "local memory backpressure must never fail a visible tile"
    );
    assert!(tiles.next_wake().is_none(), "deferred tiles arm no timer");

    // Drive only from effects the machine actually emitted: a retry/submit has a `Decode` job,
    // and a promoted fetch has a request token. If both queues are empty while a tile is still
    // pending, the gallery has no input that could advance it, so fail instead of inventing one.
    for round in 0..256 {
        assert!(
            tiles.iter().all(|(_, t)| !matches!(&t.state, TileState::Failed)),
            "round {round}: a visible tile failed under memory backpressure"
        );
        if !requests.is_empty() {
            answer_requests(&mut tiles, &mut requests, &mut decodes, PAYLOAD);
            continue;
        }
        if !decodes.is_empty() {
            let (id, token) = decodes.remove(0);
            let fx = tiles.step(
                0.0,
                TileEvent::Decoded {
                    id,
                    generation: 0,
                    token,
                    result: Ok(rgba64()),
                },
            );
            collect_effects(fx, &mut requests, &mut decodes);
            continue;
        }
        if tiles
            .window
            .iter()
            .all(|id| matches!(tiles.get(id).map(|t| &t.state), Some(TileState::Ready { .. })))
        {
            break;
        }
        if let Some(due) = tiles.next_wake() {
            // Only a charged-overflow regression arms this timer.
            let fx = tiles.step(due, TileEvent::Wake);
            collect_effects(fx, &mut requests, &mut decodes);
            continue;
        }
        panic!(
            "round {round}: window stalled with no emitted work: pending={} retained={} deferred={}",
            tiles.pending(),
            tiles.retained_encoded_bytes(),
            (3..=14)
                .filter(|id| matches!(tiles.get(id).map(|t| &t.state), Some(TileState::Deferred { .. })))
                .count()
        );
    }

    assert!(
        tiles
            .window
            .iter()
            .all(|id| { matches!(tiles.get(id).map(|t| &t.state), Some(TileState::Ready { .. })) }),
        "every visible tile must reach Ready"
    );
    assert_eq!(tiles.pending(), 0);
    assert_eq!(tiles.retained_encoded_bytes(), 0);
    assert!(tiles.next_wake().is_none());
}
