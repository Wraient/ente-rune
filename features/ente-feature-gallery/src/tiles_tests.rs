use ente_media::Rgba;

use super::*;

fn rgba(target_px: u32) -> Rgba {
    Rgba {
        width: target_px,
        height: target_px,
        pixels: vec![0; (target_px as usize) * (target_px as usize) * 4],
    }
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
            TileEffect::RequestThumbnails { ids, generation } => ids.into_iter().map(|id| (id, generation)).collect(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(queue.len(), MAX_PENDING);
    while let Some((id, generation)) = queue.pop() {
        for e in tiles.step(
            0.0,
            TileEvent::ThumbReady {
                id,
                generation,
                jpeg: vec![1],
            },
        ) {
            match e {
                TileEffect::RequestThumbnails { ids, generation } => {
                    queue.extend(ids.into_iter().map(|id| (id, generation)));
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
                            result: Ok(rgba(192)),
                        },
                    ) {
                        if let TileEffect::RequestThumbnails { ids, generation } = de {
                            queue.extend(ids.into_iter().map(|id| (id, generation)));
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
            .all(|id| matches!(tiles.get(id).map(|t| t.state), Some(TileState::Ready { .. })))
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
    assert_eq!((tiles.window.len(), tiles.reserved()), (50, 50 * 256 * 256 * 4));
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
    assert_eq!((tiles.reserved(), tiles.len()), (10 * 256 * 256 * 4, 10));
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

#[test]
fn decode_full_backs_off_without_incrementing_attempt() {
    let mut tiles = Tiles::new(Source::Engine);
    let mut now = 0.0f64;
    tiles.step(
        now,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 192,
        },
    );
    for _ in 0..=MAX_ATTEMPTS + 2 {
        tiles.step(
            now,
            TileEvent::ThumbReady {
                id: 1,
                generation: 0,
                jpeg: vec![1],
            },
        );
        tiles.step(
            now,
            TileEvent::DecodeFull {
                generation: 0,
                ids: vec![1],
            },
        );
        assert!(
            matches!(
                tiles.get(&1).map(|t| t.state),
                Some(TileState::Backoff { attempt: 0, .. })
            ),
            "DecodeFull must not increment attempt: {:?}",
            tiles.get(&1).map(|t| t.state)
        );
        now = tiles.next_wake().expect("tile 1 scheduled for backoff wake");
        tiles.step(now, TileEvent::Wake);
        assert!(matches!(
            tiles.get(&1).map(|t| t.state),
            Some(TileState::Requested { attempt: 0, .. })
        ));
    }
}

#[test]
fn window_cancel_past_max_pending_preserves_attempt_as_backoff() {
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
        tiles.step(
            now,
            TileEvent::ThumbReady {
                id,
                generation,
                jpeg: vec![1],
            },
        );
        tiles.step(
            now,
            TileEvent::Decoded {
                id,
                generation,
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
                ids: vec![300],
                overflowed: false,
            },
        );
        now = tiles.next_wake().expect("tile 300 backoff");
        tiles.step(now, TileEvent::Wake);
        assert!(matches!(
            tiles.get(&300).map(|t| t.state),
            Some(TileState::Requested { attempt, .. }) if attempt == expected
        ));
    }

    // Shift the window so in-flight tile 51 leaves (triggering cancel_in_flight) while
    // 20 new front tiles push tile 300 beyond MAX_PENDING during re-admission.
    let mut next_visible: Vec<i64> = (1001..=1020).collect();
    next_visible.extend(52..=300);
    tiles.step(
        now,
        TileEvent::Viewport {
            visible: next_visible,
            ring: Vec::new(),
            target_px: 64,
        },
    );
    assert!(
        matches!(
            tiles.get(&300).map(|t| t.state),
            Some(TileState::Backoff { attempt: 2, due }) if (due - now).abs() < 1e-12
        ),
        "unadmitted requeued tile 300 must remain Backoff {{ attempt: 2 }}, got {:?}",
        tiles.get(&300).map(|t| t.state)
    );

    // Free capacity by completing enough active tiles until tile 300 is re-admitted.
    let mut completed = 0usize;
    let generation = tiles.generation();
    for id in 1001..=1020 {
        tiles.step(
            now,
            TileEvent::ThumbReady {
                id,
                generation,
                jpeg: vec![1],
            },
        );
        tiles.step(
            now,
            TileEvent::Decoded {
                id,
                generation,
                result: Ok(rgba(64)),
            },
        );
        completed += 1;
        if matches!(tiles.get(&300).map(|t| t.state), Some(TileState::Requested { .. })) {
            break;
        }
    }
    assert!(completed > 0);
    assert!(
        matches!(
            tiles.get(&300).map(|t| t.state),
            Some(TileState::Requested {
                generation: g,
                attempt: 2,
                ..
            }) if g == generation
        ),
        "re-admitted tile 300 must resume attempt 2, got {:?}",
        tiles.get(&300).map(|t| t.state)
    );
}
