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

#[test]
fn scenario_n_scrolls_with_delayed_answers_never_fails_and_preserves_attempt() {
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
            let ev = if source == Source::Engine {
                TileEvent::Overloaded {
                    generation: cur_gen,
                    ids: vec![10],
                    overflowed: false,
                }
            } else {
                TileEvent::DecodeRejected {
                    generation: cur_gen,
                    ids: vec![10],
                }
            };
            tiles.step(now, ev);
            now = tiles.next_wake().expect("tile 10 in backoff");
            tiles.step(now, TileEvent::Wake);
            let got = match tiles.get(&10).expect("tile 10").state {
                TileState::Requested { attempt, .. } | TileState::Decoding { attempt, .. } => attempt,
                other => panic!("expected in-flight after wake, got {other:?}"),
            };
            assert_eq!(got, expected);
        }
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
            let cur_gen = tiles.generation();
            assert_eq!(cur_gen, scroll as u64);
            let re_requested = fx.iter().any(|e| match e {
                TileEffect::RequestThumbnails { generation, ids } => *generation == cur_gen && ids.contains(&10),
                TileEffect::Decode(j) => j.generation == cur_gen && j.id == 10,
                _ => false,
            });
            assert!(
                re_requested,
                "scroll {scroll} must re-request tile 10 under gen {cur_gen}"
            );
            for &id in &visible {
                let want = if id == 10 { 2 } else { 0 };
                match tiles.get(&id).expect("visible").state {
                    TileState::Requested {
                        generation, attempt, ..
                    }
                    | TileState::Decoding {
                        generation, attempt, ..
                    } => {
                        assert_eq!(
                            (generation, attempt),
                            (cur_gen, want),
                            "tile {id} drifted on scroll {scroll}"
                        );
                    }
                    other => panic!("scroll {scroll} left visible tile {id} in {other:?}"),
                }
            }
        }
        assert!(
            tiles
                .step(
                    now,
                    TileEvent::Decoded {
                        id: 1,
                        generation: 1,
                        result: Ok(rgba(128))
                    }
                )
                .is_empty()
        );
        let final_gen = tiles.generation();
        for &id in &visible {
            if source == Source::Engine {
                tiles.step(
                    now,
                    TileEvent::ThumbReady {
                        id,
                        generation: final_gen,
                        jpeg: vec![1],
                    },
                );
            }
            tiles.step(
                now,
                TileEvent::Decoded {
                    id,
                    generation: final_gen,
                    result: Ok(rgba(128)),
                },
            );
            assert!(matches!(tiles.get(&id).map(|t| t.state), Some(TileState::Ready { .. })));
        }
    }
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
        tiles.step(
            now,
            TileEvent::RequestFailed {
                generation,
                ids: vec![1, 2],
            },
        );
        if let Some(due) = tiles.next_wake() {
            now = due;
            tiles.step(now, TileEvent::Wake);
        }
    }
    assert_eq!(tiles.get(&1).map(|t| t.state), Some(TileState::Failed));
    assert_eq!(tiles.get(&2).map(|t| t.state), Some(TileState::Failed));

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
            TileEffect::RequestThumbnails { ids, .. } => ids.clone(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(requested, vec![1], "only visible Failed tile may restart");
    assert_eq!(
        tiles.get(&1).map(|t| t.state),
        Some(TileState::Requested {
            generation: tiles.generation(),
            attempt: 0,
            bytes: 64 * 64 * 4,
        }),
        "visible Failed tile must restart at attempt 0"
    );
    assert_eq!(
        tiles.get(&2).map(|t| t.state),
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
    tiles.step(0.0, TileEvent::ThumbFailed { id: 1, generation });
    tiles.step(0.0, TileEvent::ThumbFailed { id: 2, generation });
    assert_eq!(tiles.get(&1).map(|t| t.state), Some(TileState::Failed));
    assert_eq!(tiles.get(&2).map(|t| t.state), Some(TileState::Failed));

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
            TileEffect::RequestThumbnails { ids, .. } => ids.clone(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(requested, vec![1]);
    assert!(matches!(
        tiles.get(&1).map(|t| t.state),
        Some(TileState::Requested { attempt: 0, .. })
    ));
    assert_eq!(tiles.get(&2).map(|t| t.state), Some(TileState::Failed));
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
                            jpeg: vec![1],
                        },
                    );
                }
                tiles.step(
                    0.02,
                    TileEvent::Decoded {
                        id,
                        generation,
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
                    TileEffect::RequestThumbnails { ids, .. } => requested_or_decoded.extend(ids.iter().copied()),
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
