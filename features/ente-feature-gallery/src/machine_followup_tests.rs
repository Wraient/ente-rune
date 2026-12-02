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
    defers: HashMap<i64, usize>,
    attempts: HashMap<i64, u8>,
}

impl TestOracle {
    fn new() -> Self {
        Self {
            visible: HashSet::new(),
            target_px: 0,
            after_rest: false,
            stays: HashMap::new(),
            cancels: HashMap::new(),
            defers: HashMap::new(),
            attempts: HashMap::new(),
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
    // 1-3. Budget, #Requested <= MAX_PENDING, every non-Absent tile is in window, attempt <= MAX_ATTEMPTS.
    assert!(tiles.len() <= MAX_ENTRIES, "entries {} > {MAX_ENTRIES}", tiles.len());
    let window_set: HashSet<i64> = tiles.window.iter().copied().collect();
    let mut actual_sum = 0usize;
    let mut requested = 0usize;
    for (&id, tile) in tiles.iter() {
        assert!(window_set.contains(&id), "tile {id} outside window");
        actual_sum += tile.state.reserved_bytes();
        if matches!(tile.state, TileState::Requested { .. }) {
            requested += 1;
        }
        if let TileState::Requested { attempt, .. }
        | TileState::Decoding { attempt, .. }
        | TileState::Backoff { attempt, .. } = tile.state
        {
            assert!(attempt <= MAX_ATTEMPTS, "tile {id} attempt {attempt} > {MAX_ATTEMPTS}");
        }
    }
    assert_eq!(tiles.reserved(), actual_sum, "reserved accounting drifted");
    let expected_vis_bytes = oracle.expected_visible_bytes();
    assert!(
        tiles.reserved() <= ACTIVE_LIMIT.max(expected_vis_bytes),
        "reserved {} > max budget {}",
        tiles.reserved(),
        ACTIVE_LIMIT.max(expected_vis_bytes)
    );
    if oracle.after_rest {
        assert!(
            tiles.reserved() <= expected_vis_bytes,
            "at rest reserved {} > expected visible_bytes {expected_vis_bytes}",
            tiles.reserved(),
        );
    }
    assert!(requested <= MAX_PENDING, "requested {requested} > {MAX_PENDING}");

    // 5. At most MAX_ATTEMPTS failure retries (plus 1 initial request + scroll-cancel / backpressure re-requests) per stay.
    for (&id, &count) in &oracle.stays {
        let cancel_count = oracle.cancels.get(&id).copied().unwrap_or(0);
        let defer_count = oracle.defers.get(&id).copied().unwrap_or(0);
        assert!(
            count <= usize::from(MAX_ATTEMPTS) + 1 + cancel_count + defer_count,
            "tile {id} requested {count} times in one stay (cancels={cancel_count}, defers={defer_count})"
        );
    }
}

fn drive_and_check(tiles: &mut Tiles, now: f64, event: TileEvent, oracle: &mut TestOracle) -> Vec<TileEffect> {
    let pre_gen = tiles.generation();
    let pre_px = oracle.target_px;
    let pre_in_flight: HashMap<i64, TileState> = tiles
        .iter()
        .filter(|(_, t)| matches!(t.state, TileState::Requested { .. } | TileState::Decoding { .. }))
        .map(|(&id, t)| (id, t.state))
        .collect();
    let mut was_thumb_ready = None;
    if let TileEvent::ThumbReady { id, generation, .. } = &event {
        was_thumb_ready = Some((*id, *generation));
    }
    let res_changed = matches!(
        &event,
        TileEvent::Viewport { target_px, .. } | TileEvent::TimelineViewport { target_px, .. }
        if pre_px > 0 && *target_px != pre_px
    );
    let mut cleared = false;
    let mut pre_visible_failed = Vec::new();
    let mut pre_ring_failed = Vec::new();
    match &event {
        TileEvent::Viewport { visible, target_px, .. } => {
            oracle.visible = visible.iter().copied().take(MAX_ENTRIES).collect();
            oracle.target_px = (*target_px).max(1);
            oracle.after_rest = false;
        }
        TileEvent::TimelineViewport {
            visible,
            target_px,
            clear_failed,
            ..
        } => {
            oracle.visible = visible.iter().copied().take(MAX_ENTRIES).collect();
            oracle.target_px = (*target_px).max(1);
            if *clear_failed && !res_changed {
                for (&id, tile) in tiles.iter() {
                    if tile.state == TileState::Failed {
                        if oracle.visible.contains(&id) {
                            pre_visible_failed.push(id);
                        } else {
                            pre_ring_failed.push(id);
                        }
                    }
                }
            }
        }
        TileEvent::Rest => oracle.after_rest = true,
        TileEvent::Retain { present, clear_failed } => {
            oracle.visible.retain(|id| present.contains(id));
            if *clear_failed {
                for (&id, tile) in tiles.iter() {
                    if present.contains(&id) && tile.state == TileState::Failed {
                        if oracle.visible.contains(&id) {
                            pre_visible_failed.push(id);
                        } else {
                            pre_ring_failed.push(id);
                        }
                    }
                }
            }
        }
        TileEvent::Clear => {
            oracle.visible.clear();
            cleared = true;
        }
        _ => {}
    }

    let decode_full_ids = match &event {
        TileEvent::DecodeFull { generation, ids } if *generation == pre_gen => ids.clone(),
        _ => Vec::new(),
    };
    let fx = tiles.step(now, event);
    if cleared || res_changed {
        oracle.stays.clear();
        oracle.cancels.clear();
        oracle.defers.clear();
        oracle.attempts.clear();
    } else {
        for &id in &pre_visible_failed {
            oracle.stays.remove(&id);
            oracle.cancels.remove(&id);
            oracle.defers.remove(&id);
            oracle.attempts.remove(&id);
        }
        for id in pre_ring_failed {
            if tiles.window.contains(&id) {
                assert_eq!(
                    tiles.get(&id).map(|t| t.state),
                    Some(TileState::Failed),
                    "ring Failed tile {id} must stay Failed across reload/retain"
                );
            }
        }
    }
    if cleared {
        assert!(tiles.is_empty() && tiles.window.is_empty());
        assert_eq!(tiles.reserved(), 0);
        assert!(tiles.next_wake().is_none());
    }
    for id in decode_full_ids {
        if matches!(pre_in_flight.get(&id), Some(TileState::Decoding { .. }))
            && matches!(tiles.get(&id).map(|t| t.state), Some(TileState::Backoff { .. }))
        {
            *oracle.defers.entry(id).or_insert(0) += 1;
        }
    }

    // 4. No Request or Decode for a tile already Requested or Decoding (unless superseded by generation bump
    //    or ThumbReady moving Requested -> Decoding), and at most one Decode per (id, generation) per step.
    let bumped = tiles.generation() != pre_gen;
    let mut decode_seen = HashSet::new();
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
                assert!(
                    decode_seen.insert((job.id, job.generation)),
                    "duplicate Decode effect for ({}, {}) in one step",
                    job.id,
                    job.generation
                );
                let ready_for_requested = was_thumb_ready == Some((job.id, job.generation))
                    && matches!(
                        pre_in_flight.get(&job.id),
                        Some(TileState::Requested { generation, .. }) if *generation == job.generation
                    );
                if !bumped && !ready_for_requested {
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
    if bumped && !res_changed {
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
            let tile = tiles
                .get(&id)
                .unwrap_or_else(|| panic!("retained in-flight tile {id} dropped from entries on cancel"));
            assert!(
                !matches!(tile.state, TileState::Failed),
                "window cancel must not mark retained tile {id} Failed"
            );
            match tile.state {
                TileState::Requested { attempt, .. }
                | TileState::Decoding { attempt, .. }
                | TileState::Backoff { attempt, .. } => {
                    assert_eq!(
                        attempt, old_attempt,
                        "window cancel changed attempt count for retained tile {id}: {old_attempt} -> {attempt}"
                    );
                }
                TileState::Ready { .. } | TileState::Failed => {
                    panic!("window cancel put retained in-flight tile {id} in {:?}", tile.state);
                }
            }
        }
    }
    oracle.stays.retain(|id, _| win_set.contains(id));
    oracle.cancels.retain(|id, _| win_set.contains(id));
    oracle.defers.retain(|id, _| win_set.contains(id));
    oracle.attempts.retain(|id, _| win_set.contains(id));
    for (&id, tile) in tiles.iter() {
        if let TileState::Requested { attempt, .. }
        | TileState::Decoding { attempt, .. }
        | TileState::Backoff { attempt, .. } = tile.state
        {
            if let Some(&prev) = oracle.attempts.get(&id) {
                assert!(
                    attempt >= prev,
                    "tile {id} attempt decreased from {prev} to {attempt} while staying in window"
                );
            }
            oracle.attempts.insert(id, attempt);
        }
    }

    assert_common_invariants(tiles, oracle);
    fx
}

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
                            let stale_ev = if rng.range(2) == 0 {
                                TileEvent::ThumbReady {
                                    id: active_id,
                                    generation: pre_gen,
                                    jpeg: vec![1],
                                }
                            } else {
                                TileEvent::Overloaded {
                                    generation: pre_gen,
                                    ids: vec![active_id],
                                    overflowed: rng.range(2) == 0,
                                }
                            };
                            let before_states: HashMap<i64, TileState> =
                                tiles.iter().map(|(&id, t)| (id, t.state)).collect();
                            let stale_fx = drive_and_check(&mut tiles, now, stale_ev, &mut oracle);
                            assert!(
                                stale_fx.is_empty(),
                                "older-gen answer after cancel must emit nothing: {stale_fx:?}"
                            );
                            let after_states: HashMap<i64, TileState> =
                                tiles.iter().map(|(&id, t)| (id, t.state)).collect();
                            assert_eq!(after_states, before_states, "older-gen answer changed tile state");
                        }
                    }
                    3 => {
                        // 7. Repeated identical Active Viewport (without crossing a pending Backoff due)
                        //    emits no Request or Decode.
                        if let Some((v, r, px)) = &last_vp {
                            let was_active = !oracle.after_rest;
                            let backoff_became_due = tiles.next_wake().is_some_and(|d| d <= now);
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
                            let target_px = oracle.target_px.max(1);
                            let result = if rng.range(5) == 0 {
                                Err(DecodeError::Malformed("bad".into()))
                            } else {
                                Ok(rgba(target_px))
                            };
                            drive_and_check(
                                &mut tiles,
                                now,
                                TileEvent::Decoded { id, generation, result },
                                &mut oracle,
                            );
                        } else if let Some(id) = req_id {
                            let generation = tiles.generation();
                            let ev = if rng.range(6) == 0 {
                                TileEvent::ThumbFailed { id, generation }
                            } else {
                                TileEvent::ThumbReady {
                                    id,
                                    generation,
                                    jpeg: vec![1],
                                }
                            };
                            drive_and_check(&mut tiles, now, ev, &mut oracle);
                        }
                    }
                    9 => {
                        let req_ids: Vec<i64> = tiles
                            .window
                            .iter()
                            .copied()
                            .filter(|id| {
                                tiles
                                    .get(id)
                                    .is_some_and(|t| matches!(t.state, TileState::Requested { .. }))
                            })
                            .take(4)
                            .collect();
                        let overflowed = rng.range(2) == 0;
                        let ev = if source == Source::Engine && !req_ids.is_empty() {
                            TileEvent::Overloaded {
                                generation: tiles.generation(),
                                ids: req_ids,
                                overflowed,
                            }
                        } else {
                            let dec_ids: Vec<i64> = tiles
                                .window
                                .iter()
                                .copied()
                                .filter(|id| {
                                    tiles
                                        .get(id)
                                        .is_some_and(|t| matches!(t.state, TileState::Decoding { .. }))
                                })
                                .take(2)
                                .collect();
                            if rng.range(2) == 0 {
                                TileEvent::DecodeFull {
                                    generation: tiles.generation(),
                                    ids: dec_ids,
                                }
                            } else {
                                TileEvent::DecodeRejected {
                                    generation: tiles.generation(),
                                    ids: dec_ids,
                                }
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
                        let stale_ev = match rng.range(4) {
                            0 => TileEvent::Decoded {
                                id: target_id,
                                generation: stale_gen,
                                result: Ok(rgba(64)),
                            },
                            1 => TileEvent::ThumbReady {
                                id: target_id,
                                generation: stale_gen,
                                jpeg: vec![1],
                            },
                            2 => TileEvent::Overloaded {
                                generation: stale_gen,
                                ids: vec![target_id],
                                overflowed: rng.range(2) == 0,
                            },
                            _ => TileEvent::ThumbFailed {
                                id: target_id,
                                generation: stale_gen,
                            },
                        };
                        let before_reserved = tiles.reserved();
                        let before_len = tiles.len();
                        let before_wake = tiles.next_wake();
                        let before_states: HashMap<i64, TileState> =
                            tiles.iter().map(|(&id, t)| (id, t.state)).collect();
                        let stale_fx = drive_and_check(&mut tiles, now, stale_ev, &mut oracle);
                        assert!(stale_fx.is_empty(), "stale generation must emit nothing: {stale_fx:?}");
                        assert_eq!(tiles.len(), before_len);
                        assert_eq!(tiles.reserved(), before_reserved);
                        assert_eq!(tiles.next_wake(), before_wake);
                        let after_states: HashMap<i64, TileState> =
                            tiles.iter().map(|(&id, t)| (id, t.state)).collect();
                        assert_eq!(after_states, before_states, "stale generation changed tile state");
                    }
                    11 => {
                        let req_ids: Vec<i64> = tiles
                            .window
                            .iter()
                            .copied()
                            .filter(|id| {
                                tiles
                                    .get(id)
                                    .is_some_and(|t| matches!(t.state, TileState::Requested { .. }))
                            })
                            .take(3)
                            .collect();
                        if !req_ids.is_empty() {
                            let generation = tiles.generation();
                            drive_and_check(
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
                        drive_and_check(
                            &mut tiles,
                            now,
                            TileEvent::ThumbReady {
                                id,
                                generation,
                                jpeg: vec![1],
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
                        drive_and_check(
                            &mut tiles,
                            now,
                            TileEvent::Decoded {
                                id,
                                generation,
                                result: Ok(rgba(target_px)),
                            },
                            &mut oracle,
                        );
                    }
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
                        tiles.get(id).map(|t| t.state),
                        Some(TileState::Ready { .. } | TileState::Failed)
                    ),
                    "visible tile {id} not settled (seed={seed}, source={source:?})"
                );
            }
            assert!(
                !tiles.iter().any(|(_, t)| matches!(t.state, TileState::Backoff { .. })),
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
fn target_px_change_counts_first_new_resolution_submissions_in_oracle() {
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
    drive_and_check(
        &mut tiles,
        0.1,
        TileEvent::Viewport {
            visible: vec![1, 2],
            ring: Vec::new(),
            target_px: 128,
        },
        &mut oracle,
    );
    assert_eq!(
        oracle.stays.get(&1).copied(),
        Some(1),
        "first request at new resolution must be counted in stays"
    );
}
