use std::collections::{HashMap, HashSet};

use ente_media::{DecodeError, Rgba};

use super::*;
use crate::tiles::{ACTIVE_BYTES, ENTRY_BUDGET, MAX_ATTEMPTS, MAX_PENDING};

/// Deterministic SplitMix64 generator for property tests without external dependencies.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }
}

fn rgba(target_px: u32) -> Rgba {
    Rgba {
        width: target_px,
        height: target_px,
        pixels: vec![0; (target_px as usize) * (target_px as usize) * 4],
    }
}

fn assert_common_invariants(tiles: &Tiles, last_rest: bool, stays: &HashMap<i64, usize>) {
    // 1. reserved <= ACTIVE (or visible_bytes on 5K); after Rest, reserved <= visible_bytes; entries <= ENTRY_BUDGET.
    assert!(
        tiles.entries.len() <= ENTRY_BUDGET,
        "entries {} > ENTRY_BUDGET",
        tiles.entries.len()
    );
    let actual_sum: usize = tiles.entries.values().map(|t| t.state.reserved_bytes()).sum();
    assert_eq!(tiles.reserved, actual_sum, "reserved accounting drifted");
    assert!(
        tiles.reserved <= ACTIVE_BYTES.max(tiles.visible_bytes),
        "reserved {} > max budget {}",
        tiles.reserved,
        ACTIVE_BYTES.max(tiles.visible_bytes)
    );
    if last_rest {
        assert!(
            tiles.reserved <= tiles.visible_bytes,
            "at rest reserved {} > visible_bytes {}",
            tiles.reserved,
            tiles.visible_bytes
        );
    }

    // 2. #Requested <= MAX_PENDING.
    let requested = tiles
        .entries
        .values()
        .filter(|t| matches!(t.state, TileState::Requested { .. }))
        .count();
    assert!(requested <= MAX_PENDING, "requested {requested} > {MAX_PENDING}");

    // 3. Every non-Absent tile is in the window.
    let window_set: HashSet<i64> = tiles.window.iter().copied().collect();
    for id in tiles.entries.keys() {
        assert!(window_set.contains(id), "tile {id} outside window");
    }

    // 5. At most MAX_ATTEMPTS + 1 requests per stay in the window.
    for (&id, &count) in stays {
        assert!(
            count <= usize::from(MAX_ATTEMPTS) + 1,
            "tile {id} requested {count} times in one stay"
        );
    }
}

fn check_step(
    tiles: &mut Tiles,
    now: f64,
    event: TileEvent,
    stays: &mut HashMap<i64, usize>,
    after_rest: &mut bool,
) -> Vec<TileEffect> {
    let pre_gen = tiles.generation;
    let pre_in_flight: HashMap<i64, TileState> = tiles
        .entries
        .iter()
        .filter(|(_, t)| matches!(t.state, TileState::Requested { .. } | TileState::Decoding { .. }))
        .map(|(&id, t)| (id, t.state))
        .collect();
    let mut was_thumb_ready = None;
    if let TileEvent::ThumbReady { id, generation, .. } = &event {
        was_thumb_ready = Some((*id, *generation));
    }
    let next_rest = match &event {
        TileEvent::Viewport { .. } => false,
        TileEvent::Rest => true,
        _ => *after_rest,
    };

    let fx = tiles.step(now, event);
    *after_rest = next_rest;

    // 4. No Request or Decode for a tile already Requested or Decoding (unless superseded by generation bump
    //    or ThumbReady moving Requested -> Decoding).
    let bumped = tiles.generation != pre_gen;
    for effect in &fx {
        match effect {
            TileEffect::RequestThumbnails { ids, .. } => {
                let mut batch_seen = HashSet::new();
                for &id in ids {
                    assert!(batch_seen.insert(id), "duplicate id {id} in batch");
                    if !bumped {
                        assert!(
                            !pre_in_flight.contains_key(&id),
                            "invariant 4: re-requested in-flight tile {id} without generation bump"
                        );
                    }
                    *stays.entry(id).or_insert(0) += 1;
                }
            }
            TileEffect::Decode(job) => {
                if !bumped && was_thumb_ready != Some((job.id, job.generation)) {
                    assert!(
                        !pre_in_flight.contains_key(&job.id),
                        "invariant 4: re-decoded in-flight tile {} without generation bump",
                        job.id
                    );
                }
                if tiles.source == Source::Fixture {
                    *stays.entry(job.id).or_insert(0) += 1;
                }
            }
            _ => {}
        }
    }
    let win_set: HashSet<i64> = tiles.window.iter().copied().collect();
    stays.retain(|id, _| win_set.contains(id));

    assert_common_invariants(tiles, *after_rest, stays);
    fx
}

fn run_property_suite(vary_target_px: bool) {
    for &source in &[Source::Engine, Source::Fixture] {
        for seed in 0..80u64 {
            let mut rng = Rng(seed.wrapping_mul(0x517c_c1b7_2722_0a95).wrapping_add(1));
            let base_px = [64u32, 128, 192, 256, 448][rng.range(5)];
            let mut tiles = Tiles::new(source);
            let mut stays = HashMap::new();
            let mut after_rest = false;
            let mut now = 0.0f64;
            let mut last_vp: Option<(Vec<i64>, Vec<i64>, u32)> = None;

            for step_idx in 0..100 {
                now += 0.02;
                let choice = rng.range(12);
                match choice {
                    0..=2 => {
                        let target_px = if vary_target_px {
                            [64u32, 128, 192, 256][rng.range(4)]
                        } else {
                            base_px
                        };
                        let res_changed = tiles.target_px > 0 && target_px != tiles.target_px;
                        let start = (rng.range(120) as i64) + 1;
                        let count = (rng.range(36) as i64) + 4;
                        let visible: Vec<i64> = (start..start + count).collect();
                        let ring: Vec<i64> = (1..=40)
                            .flat_map(|d| [start + count + d - 1, start - d])
                            .filter(|&id| id >= 1)
                            .collect();
                        last_vp = Some((visible.clone(), ring.clone(), target_px));
                        if vary_target_px && res_changed {
                            stays.clear();
                        }
                        check_step(
                            &mut tiles,
                            now,
                            TileEvent::Viewport {
                                visible,
                                ring,
                                target_px,
                            },
                            &mut stays,
                            &mut after_rest,
                        );
                    }
                    3 => {
                        // 7. Repeated identical Active Viewport (without crossing a pending Backoff due)
                        //    emits no Request or Decode.
                        if let Some((v, r, px)) = &last_vp {
                            let was_active = !after_rest;
                            let backoff_became_due = tiles.next_wake().is_some_and(|d| d <= now);
                            let fx = check_step(
                                &mut tiles,
                                now,
                                TileEvent::Viewport {
                                    visible: v.clone(),
                                    ring: r.clone(),
                                    target_px: *px,
                                },
                                &mut stays,
                                &mut after_rest,
                            );
                            if was_active && !backoff_became_due {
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
                        check_step(&mut tiles, now, TileEvent::Rest, &mut stays, &mut after_rest);
                    }
                    5 => {
                        if let Some(due) = tiles.next_wake() {
                            now = now.max(due);
                        }
                        check_step(&mut tiles, now, TileEvent::Wake, &mut stays, &mut after_rest);
                    }
                    6..=8 => {
                        let req_id = tiles
                            .entries
                            .iter()
                            .find(|(_, t)| matches!(t.state, TileState::Requested { .. }))
                            .map(|(&id, _)| id);
                        let dec_id = tiles
                            .entries
                            .iter()
                            .find(|(_, t)| matches!(t.state, TileState::Decoding { .. }))
                            .map(|(&id, _)| id);
                        if let Some(id) = dec_id {
                            let generation = tiles.generation;
                            let target_px = tiles.target_px.max(1);
                            let result = if rng.range(5) == 0 {
                                Err(DecodeError::Malformed("bad".into()))
                            } else {
                                Ok(rgba(target_px))
                            };
                            check_step(
                                &mut tiles,
                                now,
                                TileEvent::Decoded { id, generation, result },
                                &mut stays,
                                &mut after_rest,
                            );
                        } else if let Some(id) = req_id {
                            let generation = tiles.generation;
                            let ev = if rng.range(6) == 0 {
                                TileEvent::ThumbFailed { id, generation }
                            } else {
                                TileEvent::ThumbReady {
                                    id,
                                    generation,
                                    jpeg: vec![1],
                                }
                            };
                            check_step(&mut tiles, now, ev, &mut stays, &mut after_rest);
                        }
                    }
                    9 => {
                        let req_ids: Vec<i64> = tiles
                            .entries
                            .iter()
                            .filter(|(_, t)| matches!(t.state, TileState::Requested { .. }))
                            .take(4)
                            .map(|(&id, _)| id)
                            .collect();
                        let overflowed = rng.range(2) == 0;
                        let ev = if source == Source::Engine && !req_ids.is_empty() {
                            TileEvent::Overloaded {
                                generation: tiles.generation,
                                ids: req_ids,
                                overflowed,
                            }
                        } else {
                            let dec_ids: Vec<i64> = tiles
                                .entries
                                .iter()
                                .filter(|(_, t)| matches!(t.state, TileState::Decoding { .. }))
                                .take(2)
                                .map(|(&id, _)| id)
                                .collect();
                            TileEvent::DecodeRejected {
                                generation: tiles.generation,
                                ids: dec_ids,
                            }
                        };
                        check_step(&mut tiles, now, ev, &mut stays, &mut after_rest);
                    }
                    10 => {
                        // 6. Stale generation answer changes nothing.
                        let stale_gen = tiles.generation + 1 + (rng.range(3) as u64);
                        let before_reserved = tiles.reserved;
                        let before_len = tiles.entries.len();
                        let before_wake = tiles.next_wake();
                        let any_id = (rng.range(200) as i64) + 1;
                        let stale_fx = check_step(
                            &mut tiles,
                            now,
                            TileEvent::Decoded {
                                id: any_id,
                                generation: stale_gen,
                                result: Ok(rgba(64)),
                            },
                            &mut stays,
                            &mut after_rest,
                        );
                        assert!(stale_fx.is_empty(), "stale generation must emit nothing: {stale_fx:?}");
                        assert_eq!(tiles.entries.len(), before_len);
                        assert_eq!(tiles.reserved, before_reserved);
                        assert_eq!(tiles.next_wake(), before_wake);
                    }
                    _ => {
                        let req_ids: Vec<i64> = tiles
                            .entries
                            .iter()
                            .filter(|(_, t)| matches!(t.state, TileState::Requested { .. }))
                            .take(3)
                            .map(|(&id, _)| id)
                            .collect();
                        if !req_ids.is_empty() {
                            let generation = tiles.generation;
                            check_step(
                                &mut tiles,
                                now,
                                TileEvent::RequestFailed {
                                    generation,
                                    ids: req_ids,
                                },
                                &mut stays,
                                &mut after_rest,
                            );
                        }
                    }
                }
            }

            // 8. Quiescence: deliver all pending work and fire all backoff timers.
            for _ in 0..2_000 {
                let generation = tiles.generation;
                let target_px = tiles.target_px.max(1);
                let req: Option<i64> = tiles
                    .entries
                    .iter()
                    .find(|(_, t)| matches!(t.state, TileState::Requested { .. }))
                    .map(|(&id, _)| id);
                if let Some(id) = req {
                    check_step(
                        &mut tiles,
                        now,
                        TileEvent::ThumbReady {
                            id,
                            generation,
                            jpeg: vec![1],
                        },
                        &mut stays,
                        &mut after_rest,
                    );
                    continue;
                }
                let dec: Option<i64> = tiles
                    .entries
                    .iter()
                    .find(|(_, t)| matches!(t.state, TileState::Decoding { .. }))
                    .map(|(&id, _)| id);
                if let Some(id) = dec {
                    check_step(
                        &mut tiles,
                        now,
                        TileEvent::Decoded {
                            id,
                            generation,
                            result: Ok(rgba(target_px)),
                        },
                        &mut stays,
                        &mut after_rest,
                    );
                    continue;
                }
                if let Some(due) = tiles.next_wake() {
                    now = now.max(due) + 0.001;
                    check_step(&mut tiles, now, TileEvent::Wake, &mut stays, &mut after_rest);
                    continue;
                }
                break;
            }

            for id in &tiles.visible {
                assert!(
                    matches!(
                        tiles.get(id).map(|t| t.state),
                        Some(TileState::Ready { .. } | TileState::Failed)
                    ),
                    "visible tile {id} not settled (seed={seed}, source={source:?})"
                );
            }
            assert!(
                !tiles
                    .entries
                    .values()
                    .any(|t| matches!(t.state, TileState::Backoff { .. })),
                "backoff tile left at quiescence"
            );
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
fn scenario_5k_visible_admits_past_256_in_bounded_batches_and_settles() {
    let mut tiles = Tiles::new(Source::Engine);
    let visible: Vec<i64> = (1..=380).collect();
    let ring: Vec<i64> = (381..=500).collect();
    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring,
            target_px: 192,
        },
    );
    let mut first_batch = Vec::new();
    for e in fx {
        if let TileEffect::RequestThumbnails { ids, .. } = e {
            first_batch.extend(ids);
        }
    }
    assert_eq!(first_batch.len(), MAX_PENDING);

    let mut queue = first_batch;
    while let Some(id) = queue.pop() {
        let fx = tiles.step(
            0.0,
            TileEvent::ThumbReady {
                id,
                generation: tiles.generation,
                jpeg: vec![1],
            },
        );
        for e in fx {
            match e {
                TileEffect::RequestThumbnails { ids, .. } => queue.extend(ids),
                TileEffect::Decode(job) => {
                    let dfx = tiles.step(
                        0.0,
                        TileEvent::Decoded {
                            id: job.id,
                            generation: job.generation,
                            result: Ok(rgba(192)),
                        },
                    );
                    for de in dfx {
                        if let TileEffect::RequestThumbnails { ids, .. } = de {
                            queue.extend(ids);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for id in &visible {
        assert!(matches!(tiles.get(id).map(|t| t.state), Some(TileState::Ready { .. })));
    }
    assert_eq!(tiles.pending(), 0);
}

#[test]
fn scenario_overscan_ping_pong_never_loops() {
    // 50 visible @ 512px = 50 * 1 MiB would exceed ACTIVE, so use 40 visible @ 512px = 40 MiB
    // and 40 ring candidates -> ring_cap = 8 (48 MiB total, exact fit, zero eviction/re-request).
    let mut tiles = Tiles::new(Source::Fixture);
    let visible: Vec<i64> = (1..=40).collect();
    let ring: Vec<i64> = (41..=80).collect();
    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring: ring.clone(),
            target_px: 512,
        },
    );
    assert_eq!(tiles.window.len(), 48);
    assert!(tiles.reserved <= ACTIVE_BYTES);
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
        let out = tiles.step(
            0.0,
            TileEvent::Decoded {
                id: job.id,
                generation: job.generation,
                result: Ok(rgba(512)),
            },
        );
        for e in out {
            if let TileEffect::Decode(next) = e {
                queue.push(next);
            }
        }
    }
    assert_eq!(decoded_count, 48);
    assert_eq!(tiles.pending(), 0);
    // Repeated identical viewport + wakes emit nothing.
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
    // Overloading id 1 recovers on Wake at due; overloading id 2 MAX_ATTEMPTS+1 times -> Failed.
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
    // Before due, Wake does not admit yet.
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

    // Tile 1 succeeds, while tile 2 exhausts MAX_ATTEMPTS.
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
    let mut t = due;
    for _ in 0..MAX_ATTEMPTS {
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
    let ring: Vec<i64> = (11..=50).collect();
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: visible.clone(),
            ring,
            target_px: 256,
        },
    );
    assert_eq!(tiles.window.len(), 50);
    // Complete first 12 tiles (10 visible + 2 ring), leave the rest Requested in flight.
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
    assert_eq!(tiles.reserved, tiles.visible_bytes);
    assert_eq!(tiles.entries.len(), 10);
    assert!(
        fx.iter()
            .any(|e| matches!(e, TileEffect::CancelThumbnails { generation: 1 }))
    );
    for id in &visible {
        assert!(matches!(tiles.get(id).map(|t| t.state), Some(TileState::Ready { .. })));
    }
    assert!(tiles.step(2.0, TileEvent::Wake).is_empty());
}
