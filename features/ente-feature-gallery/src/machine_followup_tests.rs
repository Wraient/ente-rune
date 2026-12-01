use std::collections::{HashMap, HashSet};

use ente_media::{DecodeError, Rgba};

use super::*;
use crate::tiles::{MAX_ATTEMPTS, MAX_PENDING};

const ACTIVE_LIMIT: usize = 48 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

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

struct TestOracle {
    visible: HashSet<i64>,
    target_px: u32,
    after_rest: bool,
    stays: HashMap<i64, usize>,
    cancels: HashMap<i64, usize>,
}

impl TestOracle {
    fn new() -> Self {
        Self {
            visible: HashSet::new(),
            target_px: 0,
            after_rest: false,
            stays: HashMap::new(),
            cancels: HashMap::new(),
        }
    }

    fn expected_visible_bytes(&self) -> usize {
        if self.target_px == 0 {
            return 0;
        }
        let cost = (self.target_px as usize) * (self.target_px as usize) * 4;
        self.visible.len().min(MAX_ENTRIES) * cost
    }
}

fn assert_common_invariants(tiles: &Tiles, oracle: &TestOracle) {
    // 1. reserved <= max(48 MiB, expected_visible_bytes); after Rest, reserved <= expected_visible_bytes; entries <= 4096.
    assert!(
        tiles.entries.len() <= MAX_ENTRIES,
        "entries {} > {MAX_ENTRIES}",
        tiles.entries.len()
    );
    let actual_sum: usize = tiles.entries.values().map(|t| t.state.reserved_bytes()).sum();
    assert_eq!(tiles.reserved, actual_sum, "reserved accounting drifted");
    let expected_vis_bytes = oracle.expected_visible_bytes();
    assert!(
        tiles.reserved <= ACTIVE_LIMIT.max(expected_vis_bytes),
        "reserved {} > max budget {}",
        tiles.reserved,
        ACTIVE_LIMIT.max(expected_vis_bytes)
    );
    if oracle.after_rest {
        assert!(
            tiles.reserved <= expected_vis_bytes,
            "at rest reserved {} > expected visible_bytes {expected_vis_bytes}",
            tiles.reserved,
        );
    }

    // 2. #Requested <= MAX_PENDING.
    let requested = tiles
        .entries
        .values()
        .filter(|t| matches!(t.state, TileState::Requested { .. }))
        .count();
    assert!(requested <= MAX_PENDING, "requested {requested} > {MAX_PENDING}");

    // 3. Every non-Absent tile is in the window, and attempt never exceeds MAX_ATTEMPTS.
    let window_set: HashSet<i64> = tiles.window.iter().copied().collect();
    for (&id, tile) in &tiles.entries {
        assert!(window_set.contains(&id), "tile {id} outside window");
        if let TileState::Requested { attempt, .. }
        | TileState::Decoding { attempt, .. }
        | TileState::Backoff { attempt, .. } = tile.state
        {
            assert!(attempt <= MAX_ATTEMPTS, "tile {id} attempt {attempt} > {MAX_ATTEMPTS}");
        }
    }

    // 5. At most MAX_ATTEMPTS failure retries (plus 1 initial request + scroll-cancel re-requests) per stay.
    for (&id, &count) in &oracle.stays {
        let cancel_count = oracle.cancels.get(&id).copied().unwrap_or(0);
        assert!(
            count <= usize::from(MAX_ATTEMPTS) + 1 + cancel_count,
            "tile {id} requested {count} times in one stay (cancels={cancel_count})"
        );
    }
}

fn check_step(tiles: &mut Tiles, now: f64, event: TileEvent, oracle: &mut TestOracle) -> Vec<TileEffect> {
    let pre_gen = tiles.generation;
    let pre_px = oracle.target_px;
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
    let res_changed = matches!(&event, TileEvent::Viewport { target_px, .. } if pre_px > 0 && *target_px != pre_px);
    match &event {
        TileEvent::Viewport { visible, target_px, .. } => {
            oracle.visible = visible.iter().copied().take(MAX_ENTRIES).collect();
            oracle.target_px = (*target_px).max(1);
            oracle.after_rest = false;
        }
        TileEvent::Rest => oracle.after_rest = true,
        TileEvent::Clear => oracle.visible.clear(),
        _ => {}
    }

    let fx = tiles.step(now, event);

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
                    *oracle.stays.entry(id).or_insert(0) += 1;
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
                    *oracle.stays.entry(job.id).or_insert(0) += 1;
                }
            }
            _ => {}
        }
    }
    let win_set: HashSet<i64> = tiles.window.iter().copied().collect();
    if res_changed {
        oracle.stays.clear();
        oracle.cancels.clear();
    } else if bumped {
        for (&id, &old_state) in &pre_in_flight {
            if !win_set.contains(&id) {
                continue;
            }
            *oracle.cancels.entry(id).or_insert(0) += 1;
            let (TileState::Requested {
                attempt: old_attempt, ..
            }
            | TileState::Decoding {
                attempt: old_attempt, ..
            }) = old_state
            else {
                unreachable!()
            };
            if let Some(tile) = tiles.entries.get(&id) {
                assert!(
                    !matches!(tile.state, TileState::Failed),
                    "window cancel must not mark retained tile {id} Failed"
                );
                if let TileState::Requested { attempt, .. } | TileState::Decoding { attempt, .. } = tile.state {
                    assert_eq!(
                        attempt, old_attempt,
                        "window cancel changed attempt count for retained tile {id}: {old_attempt} -> {attempt}"
                    );
                }
            }
        }
    }
    oracle.stays.retain(|id, _| win_set.contains(id));
    oracle.cancels.retain(|id, _| win_set.contains(id));

    assert_common_invariants(tiles, oracle);
    fx
}

fn run_property_suite(vary_target_px: bool) {
    for &source in &[Source::Engine, Source::Fixture] {
        for seed in 0..80u64 {
            let mut rng = Rng(seed.wrapping_mul(0x517c_c1b7_2722_0a95).wrapping_add(1));
            let base_px = [64u32, 128, 192, 256, 448][rng.range(5)];
            let mut tiles = Tiles::new(source);
            let mut oracle = TestOracle::new();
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
                        let res_changed = oracle.target_px > 0 && target_px != oracle.target_px;
                        let start = (rng.range(120) as i64) + 1;
                        let count = (rng.range(36) as i64) + 4;
                        let visible: Vec<i64> = (start..start + count).collect();
                        let ring: Vec<i64> = (1..=40)
                            .flat_map(|d| [start + count + d - 1, start - d])
                            .filter(|&id| id >= 1)
                            .collect();
                        last_vp = Some((visible.clone(), ring.clone(), target_px));
                        if vary_target_px && res_changed {
                            oracle.stays.clear();
                            oracle.cancels.clear();
                        }
                        check_step(
                            &mut tiles,
                            now,
                            TileEvent::Viewport {
                                visible,
                                ring,
                                target_px,
                            },
                            &mut oracle,
                        );
                    }
                    3 => {
                        // 7. Repeated identical Active Viewport (without crossing a pending Backoff due)
                        //    emits no Request or Decode.
                        if let Some((v, r, px)) = &last_vp {
                            let was_active = !oracle.after_rest;
                            let backoff_became_due = tiles.next_wake().is_some_and(|d| d <= now);
                            let fx = check_step(
                                &mut tiles,
                                now,
                                TileEvent::Viewport {
                                    visible: v.clone(),
                                    ring: r.clone(),
                                    target_px: *px,
                                },
                                &mut oracle,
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
                        check_step(&mut tiles, now, TileEvent::Rest, &mut oracle);
                    }
                    5 => {
                        if let Some(due) = tiles.next_wake() {
                            now = now.max(due);
                        }
                        check_step(&mut tiles, now, TileEvent::Wake, &mut oracle);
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
                            let target_px = oracle.target_px.max(1);
                            let result = if rng.range(5) == 0 {
                                Err(DecodeError::Malformed("bad".into()))
                            } else {
                                Ok(rgba(target_px))
                            };
                            check_step(
                                &mut tiles,
                                now,
                                TileEvent::Decoded { id, generation, result },
                                &mut oracle,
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
                            check_step(&mut tiles, now, ev, &mut oracle);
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
                        check_step(&mut tiles, now, ev, &mut oracle);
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
                            &mut oracle,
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
                                &mut oracle,
                            );
                        }
                    }
                }
            }

            // 8. Quiescence: deliver all pending work and fire all backoff timers.
            for _ in 0..2_000 {
                let generation = tiles.generation;
                let target_px = oracle.target_px.max(1);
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
                        &mut oracle,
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
                        &mut oracle,
                    );
                    continue;
                }
                if let Some(due) = tiles.next_wake() {
                    now = now.max(due) + 0.001;
                    check_step(&mut tiles, now, TileEvent::Wake, &mut oracle);
                    continue;
                }
                break;
            }

            for id in &oracle.visible {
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
            let cur_gen = tiles.generation;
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
            let cur_gen = tiles.generation;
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
        let final_gen = tiles.generation;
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
