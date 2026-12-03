use std::collections::{HashMap, HashSet};

use ente_media::Rgba;

use super::*;
use crate::tiles::{MAX_ATTEMPTS, MAX_PENDING};

const ACTIVE_LIMIT: usize = 48 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

/// Deterministic SplitMix64 generator for property tests without external dependencies.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub(crate) fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }
}

pub(crate) fn rgba(target_px: u32) -> Rgba {
    Rgba {
        width: target_px,
        height: target_px,
        pixels: vec![0; (target_px as usize) * (target_px as usize) * 4],
    }
}

pub(crate) fn token_of(tiles: &Tiles, id: i64) -> Option<u64> {
    match tiles.get(&id).map(|t| t.state) {
        Some(TileState::Requested { token, .. } | TileState::Decoding { token, .. }) => Some(token),
        _ => None,
    }
}

pub(crate) struct TestOracle {
    pub(crate) visible: HashSet<i64>,
    pub(crate) target_px: u32,
    pub(crate) after_rest: bool,
    pub(crate) stays: HashMap<i64, usize>,
    pub(crate) cancels: HashMap<i64, usize>,
    pub(crate) defers: HashMap<i64, usize>,
    pub(crate) attempts: HashMap<i64, u8>,
}

impl TestOracle {
    pub(crate) fn new() -> Self {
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

    pub(crate) fn expected_visible_bytes(&self) -> usize {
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

pub(crate) fn drive_and_check(
    tiles: &mut Tiles,
    now: f64,
    event: TileEvent,
    oracle: &mut TestOracle,
) -> Vec<TileEffect> {
    let pre_gen = tiles.generation();
    let pre_px = oracle.target_px;
    let pre_in_flight: HashMap<i64, TileState> = tiles
        .iter()
        .filter(|(_, t)| matches!(t.state, TileState::Requested { .. } | TileState::Decoding { .. }))
        .map(|(&id, t)| (id, t.state))
        .collect();
    let mut was_thumb_ready = None;
    if let TileEvent::ThumbReady {
        id, generation, token, ..
    } = &event
    {
        was_thumb_ready = Some((*id, *generation, *token));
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
        TileEvent::DecodeFull { generation, requests } if *generation == pre_gen => {
            requests.iter().map(|r| r.id).collect()
        }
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

    // 4. No Request or Decode for a tile already Requested or Decoding (unless superseded by generation bump,
    //    a resolution change redoing decodes, or ThumbReady moving Requested -> Decoding), and at most one
    //    Decode per (id, generation, token) per step.
    let bumped = tiles.generation() != pre_gen;
    let mut decode_seen = HashSet::new();
    for effect in &fx {
        match effect {
            TileEffect::RequestThumbnails { requests, .. } => {
                let mut batch_seen = HashSet::new();
                for req in requests {
                    assert!(batch_seen.insert(req.id), "duplicate id {} in batch", req.id);
                    if !bumped {
                        if res_changed {
                            // A resize redoes dropped decodes/pixels, but a retained
                            // Requested fetch is never re-requested: it keeps its token.
                            assert!(
                                !matches!(pre_in_flight.get(&req.id), Some(TileState::Requested { .. })),
                                "invariant 4: resize re-requested retained fetch {}",
                                req.id
                            );
                        } else {
                            assert!(
                                !pre_in_flight.contains_key(&req.id),
                                "invariant 4: re-requested in-flight tile {} without generation bump",
                                req.id
                            );
                        }
                    }
                    *oracle.stays.entry(req.id).or_insert(0) += 1;
                }
            }
            TileEffect::Decode(job) => {
                // One Decode per tile per step: the window holds unique ids, and each event
                // advances at most one attempt, so a second Decode for the same tile —
                // whatever its token — is always a bug, including across a resize redo.
                assert!(
                    decode_seen.insert(job.id),
                    "duplicate Decode effect for tile {} in one step",
                    job.id,
                );
                let ready_for_requested = was_thumb_ready == Some((job.id, job.generation, job.token))
                    && matches!(
                        pre_in_flight.get(&job.id),
                        Some(TileState::Requested { generation, token, .. })
                            if *generation == job.generation && *token == job.token
                    );
                if !bumped && !ready_for_requested && !res_changed {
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
        // A resize keeps retained Requested fetches on their attempt token; only dropped
        // decodes/pixels come back with fresh tokens. Every pre-resize Requested tile still
        // in the window must remain Requested with its generation, token and attempt: a
        // silently dropped entry (or a phase change) would lose the fetch with no cancel.
        for (&id, &old_state) in &pre_in_flight {
            let TileState::Requested {
                generation,
                token,
                attempt,
                ..
            } = old_state
            else {
                continue;
            };
            if !win_set.contains(&id) {
                continue;
            }
            match tiles.get(&id).map(|t| t.state) {
                Some(TileState::Requested {
                    generation: kept,
                    token: kept_token,
                    attempt: kept_attempt,
                    ..
                }) => {
                    assert_eq!(
                        kept, generation,
                        "resize must keep retained fetch {id} on its generation"
                    );
                    assert_eq!(kept_token, token, "resize must keep retained fetch {id} on its token");
                    assert_eq!(
                        kept_attempt, attempt,
                        "resize must keep retained fetch {id} at its attempt"
                    );
                }
                other => panic!("resize silently dropped retained fetch {id}: {other:?}"),
            }
        }
    }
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

#[test]
fn committed_removal_survives_following_stage_failure() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(7, 1)])),
    );
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    step(&mut m, GalleryEvent::VisibleRows(0..5));
    let generation = m.tiles.generation();
    let stale = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation: generation + 1,
            files: ente_sync::RemovedFiles::Ids(vec![7]),
        }),
    );
    assert!(stale.is_empty());
    assert_eq!(m.items.len(), 1);
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(vec![7]),
        }),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: ente_sync::Operation::Sync,
            message: "following stage failed".into(),
        }),
    );
    assert!(m.items.is_empty(), "committed removal must survive degraded sync");
    assert!(m.tiles.get(&7).is_none());
    assert!(
        fx.iter().any(
            |f| matches!(f, GalleryEffect::CancelThumbnails { requests, .. } if requests.iter().any(|r| r.id == 7))
        )
    );
    for _ in 0..1000 {
        assert!(
            step(
                &mut m,
                GalleryEvent::Engine(EngineEvent::FilesRemoved {
                    generation,
                    files: ente_sync::RemovedFiles::Ids(vec![7])
                })
            )
            .is_empty()
        );
    }
}

#[test]
fn pending_removal_after_sign_out_is_silent() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(7, 1)])),
    );
    let generation = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedOut)),
    );
    assert!(
        step(
            &mut m,
            GalleryEvent::Engine(EngineEvent::FilesRemoved {
                generation,
                files: ente_sync::RemovedFiles::Overflowed,
            })
        )
        .is_empty()
    );
    assert_eq!(m.feed, FeedState::SignedOut);
    assert!(m.items.is_empty());
}

#[test]
fn removal_overflow_keeps_gallery_until_successful_reload() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![
            super::tests::file(7, 1),
            super::tests::file(8, 2),
        ])),
    );
    let generation = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Overflowed,
        }),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: ente_sync::Operation::Sync,
            message: "next stage failed".into(),
        }),
    );
    assert_eq!(m.items.len(), 2);
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 1,
            trash: 0,
        })),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(8, 2)])),
    );
    assert_eq!(m.items.iter().map(|i| i.id).collect::<Vec<_>>(), [8]);
}
