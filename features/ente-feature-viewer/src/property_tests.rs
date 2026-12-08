//! Property test over random event sequences with an independent oracle.
//!
//! The oracle re-derives the rules from literals and its own bookkeeping, never by
//! calling the machine's helpers: the window from the index arithmetic, the byte
//! budget from per-state reservations it sums itself, retry bounds from the attempt
//! counters it observes in effects, and staleness from attempts it perturbs.
//!
//! Stale-answer guard demo: flipping the `*attempt != ev_attempt` guard in
//! `slots::step_slot` to accept any attempt makes `stale_answers_change_nothing`
//! fail on the first perturbed completion (a `DecodeFull`/`PaintFull` appears for a
//! dead attempt). The loop below re-checks this on every run.

use std::collections::{HashMap, HashSet};

use super::*;
use crate::FileKind;
use crate::keymap::{KeyInput, Modifiers, ViewerKey};
use crate::open::WakeTracker;
use crate::slots::{
    DecodeFailure, FailureDisposition, FetchFailure, FullSource, MAX_ATTEMPTS, SlotState, VIEWER_CACHE_BYTES,
};

/// Deterministic xorshift64: no wall clock, no threads, same seed replays exactly.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn prop_items() -> Vec<ViewerItem> {
    vec![
        ViewerItem {
            id: 0,
            title: "0.jpg".into(),
            creation_time: 0,
            kind: FileKind::Image,
            width: Some(64),
            height: Some(64),
            size_bytes: None,
            thumb: None,
        },
        ViewerItem {
            id: 1,
            title: "1.jpg".into(),
            creation_time: 0,
            kind: FileKind::Image,
            width: Some(64),
            height: Some(64),
            size_bytes: None,
            thumb: None,
        },
        ViewerItem {
            id: 2,
            title: "2.jpg".into(),
            creation_time: 0,
            kind: FileKind::Image,
            width: Some(3000),
            height: Some(2000),
            size_bytes: None,
            thumb: None,
        },
        ViewerItem {
            id: 3,
            title: "3.jpg".into(),
            creation_time: 0,
            kind: FileKind::Image,
            // Unknown dims reserve the 128 MiB worst case; payloads below sometimes
            // decode larger, exercising estimate growth at Ready time.
            width: None,
            height: None,
            size_bytes: None,
            thumb: None,
        },
        ViewerItem {
            id: 4,
            title: "4.mp4".into(),
            creation_time: 0,
            kind: FileKind::Video,
            width: Some(640),
            height: Some(360),
            size_bytes: None,
            thumb: None,
        },
    ]
}

fn random_key(rng: &mut Rng) -> KeyInput {
    let key = match rng.below(15) {
        0 => ViewerKey::Escape,
        1 => ViewerKey::ArrowLeft,
        2 => ViewerKey::ArrowRight,
        3 => ViewerKey::ArrowUp,
        4 => ViewerKey::ArrowDown,
        5 => ViewerKey::Question,
        6 => ViewerKey::W,
        7 => ViewerKey::A,
        8 => ViewerKey::S,
        9 => ViewerKey::D,
        10 => ViewerKey::Z,
        11 => ViewerKey::H,
        12 => ViewerKey::I,
        13 => ViewerKey::F,
        _ => ViewerKey::Other,
    };
    let mods = Modifiers {
        shift: rng.below(4) == 0,
        alt: rng.below(4) == 0,
        ctrl: rng.below(5) == 0,
        meta: rng.below(8) == 0,
    };
    KeyInput { key, mods }
}

/// Oracle window (current, two ahead, one behind), re-derived from index arithmetic.
fn oracle_window(items: &[ViewerItem], index: usize, direction: TravelDir) -> HashSet<i64> {
    let mut win = HashSet::new();
    // Shorter lists yield nothing: the first step lands back on the current slide.
    for (dir, n) in match direction {
        TravelDir::Forward => [(-1, 1), (1, 1), (1, 2)],
        TravelDir::Backward => [(1, 1), (-1, 1), (-1, 2)],
    } {
        let (mut idx, mut found) = (index, 0);
        for _ in 0..items.len() {
            idx = (idx as isize + dir).rem_euclid(items.len() as isize) as usize;
            if idx == index {
                break;
            }
            if items[idx].kind == FileKind::Image {
                found += 1;
                if found == n {
                    win.insert(items[idx].id);
                    break;
                }
            }
        }
    }
    if let Some(current) = items.get(index).filter(|it| it.kind == FileKind::Image) {
        win.insert(current.id);
    }
    win
}

/// The live attempt outstanding for a file, if any.
fn live_attempt(outstanding: &HashMap<u64, i64>, id: i64) -> Option<u64> {
    outstanding
        .iter()
        .find_map(|(attempt, file)| (*file == id).then_some(*attempt))
}

/// The oracle's own byte accounting: Fetching/Decoding hold their estimate, Ready
/// holds its decoded bytes, everything else holds zero.
fn oracle_reserved(open: &OpenViewer) -> usize {
    let mut sum = 0;
    for slot in &open.slots {
        sum += match &slot.state {
            SlotState::Fetching { reserved_bytes, .. } | SlotState::Decoding { reserved_bytes, .. } => *reserved_bytes,
            SlotState::Ready { bytes, .. } => *bytes,
            SlotState::Backoff { .. } | SlotState::BudgetSkipped { .. } | SlotState::Failed { .. } => 0,
        };
    }
    sum
}

fn check_invariants(
    state: &ViewerState,
    now: f64,
    items: &[ViewerItem],
    fx: &[ViewerEffect],
    out_fetch: &HashMap<u64, i64>,
    out_decode: &HashMap<u64, i64>,
    host_timer: &Option<(f64, u64)>,
) {
    let ViewerState::Open(open) = state else {
        assert_eq!(state.reserved_bytes(), 0, "closed holds no bytes");
        assert!(
            fx.iter().all(|e| !matches!(e, ViewerEffect::WakeAt { .. })),
            "closed arms no timer"
        );
        assert!(host_timer.is_none(), "closed with a pending host timer");
        return;
    };
    // I1: every slot is in the oracle window; I2: at most 4 slots, no duplicates.
    let win = oracle_window(items, open.index, open.direction);
    let mut seen = HashSet::new();
    for slot in &open.slots {
        assert!(win.contains(&slot.file_id), "slot {} outside {win:?}", slot.file_id);
        assert!(seen.insert(slot.file_id), "duplicate slot {}", slot.file_id);
    }
    assert!(open.slots.len() <= 4, "window holds at most 4 slots");
    // I3: the machine's byte counter equals the oracle's own sum.
    assert_eq!(state.reserved_bytes(), oracle_reserved(open), "byte accounting drifted");
    for effect in fx {
        if let ViewerEffect::DecodeFull {
            file_id,
            attempt,
            max_bytes,
            ..
        } = effect
        {
            let slot = open.slots.iter().find(|s| s.file_id == *file_id);
            assert!(matches!(slot.map(|s| &s.state), Some(SlotState::Decoding {
                attempt: live, reserved_bytes, ..
            }) if live == attempt && reserved_bytes == max_bytes));
            let others: usize = open
                .slots
                .iter()
                .filter(|s| s.file_id != *file_id)
                .map(|s| match s.state {
                    SlotState::Fetching { reserved_bytes, .. } | SlotState::Decoding { reserved_bytes, .. } => {
                        reserved_bytes
                    }
                    SlotState::Ready { bytes, .. } => bytes,
                    SlotState::Backoff { .. } | SlotState::BudgetSkipped { .. } | SlotState::Failed { .. } => 0,
                })
                .sum();
            assert!(*max_bytes <= 134_217_728);
            assert!(others + max_bytes <= 150_994_944);
        }
    }
    // I9: drive to silence — a WakeAt armed for a deadline at or behind now
    // must be actionable. A backoff retry the retained decode blocks can never
    // admit on its Wake (the serial guard defers the fetch until the decode
    // answers), so arming it re-arms every delivery into a busy timer loop.
    // The fullscreen hide is exempt: it acts on the controls, not the lane.
    for effect in fx {
        if let ViewerEffect::WakeAt { deadline, .. } = effect
            && *deadline <= now
            && !open
                .controls
                .hide_deadline()
                .is_some_and(|hide| (hide - deadline).abs() < 1e-9)
        {
            assert!(
                !open.slots.iter().any(|s| matches!(s.state, SlotState::Decoding { .. })),
                "past-due WakeAt at {deadline} (now {now}) while a decode blocks admission"
            );
        }
    }
    // I4: hard budget — Ready-time growth evicts non-current slots first, so the
    // total never exceeds the budget (a single image is always under it alone).
    assert!(state.reserved_bytes() <= VIEWER_CACHE_BYTES, "budget exceeded");
    // I5: live retries never reach the cap: the 5th attempt (retries == 4)
    // fails terminally instead of scheduling a 6th. A failure records the
    // attempts it consumed, including the failing one: at most the cap, never
    // zero.
    for slot in &open.slots {
        match &slot.state {
            SlotState::Fetching { retries, .. }
            | SlotState::Decoding { retries, .. }
            | SlotState::Backoff { retries, .. } => {
                assert!(*retries < MAX_ATTEMPTS, "retry count {retries} reached the cap");
            }
            SlotState::Failed { retries, .. } => {
                assert!(
                    (1..=MAX_ATTEMPTS).contains(retries),
                    "failed count {retries} outside 1..=cap"
                );
            }
            SlotState::Ready { .. } | SlotState::BudgetSkipped { .. } => {}
        }
    }
    // I6: serial admission — at most one fetch or decode in flight.
    let flying = open.slots.iter().filter(|s| s.state.is_in_flight()).count();
    assert!(flying <= 1, "two downloads in flight");
    // I7: settled means quiet — no timer armed, none emitted. The stored tracker
    // is checked directly: `next_wake() == None` plus no `WakeAt` would still
    // pass if `emit_timer` stopped clearing a dead arming.
    if open.is_settled() {
        assert!(open.next_wake().is_none(), "settled but a deadline is armed");
        assert!(
            matches!(open.wake, WakeTracker::Unarmed),
            "settled but the tracker stays armed"
        );
        assert!(
            fx.iter().all(|e| !matches!(e, ViewerEffect::WakeAt { .. })),
            "settled but WakeAt emitted"
        );
        // The host timer is the oracle's own model of PR-2's pending timer: a
        // leak here would wake an idle window later with no machine-side trace.
        assert!(host_timer.is_none(), "settled but the host still holds a timer");
    }
    // I8: every outstanding attempt belongs to a known file; attempts are unique
    // by construction (keyed by attempt, and serial admission below forbids two
    // live ones at once).
    for id in out_fetch.values().chain(out_decode.values()) {
        assert!(items.iter().any(|it| it.id == *id), "work for unknown file {id}");
    }
    assert!(
        out_fetch.len() + out_decode.len() <= 1,
        "more than one request outstanding: {out_fetch:?} {out_decode:?}"
    );
}

/// The oracle's own model of PR-2's pending host timer: set on `WakeAt`,
/// retired on delivery (a live `Wake` event) or on a matching `CancelWake`.
/// A cancel for an older id leaves a newer timer intact, mirroring the
/// id-checked PR-2 contract.
fn scan_attempts(
    fx: &[ViewerEffect],
    out_fetch: &mut HashMap<u64, i64>,
    out_decode: &mut HashMap<u64, i64>,
    host_timer: &mut Option<(f64, u64)>,
) {
    for e in fx {
        match e {
            ViewerEffect::FetchFullFile { file_id, attempt } => {
                // Serial admission: a new request starts only with nothing outstanding.
                assert!(
                    out_fetch.is_empty() && out_decode.is_empty(),
                    "concurrent work requested: {out_fetch:?} {out_decode:?}"
                );
                assert!(
                    out_fetch.insert(*attempt, *file_id).is_none(),
                    "duplicate fetch attempt"
                );
            }
            ViewerEffect::DecodeFull { file_id, attempt, .. } => {
                // The fetch completed to produce this decode; nothing else may fly.
                assert!(out_decode.is_empty(), "concurrent decodes requested: {out_decode:?}");
                assert!(
                    out_decode.insert(*attempt, *file_id).is_none(),
                    "duplicate decode attempt"
                );
            }
            ViewerEffect::CancelFullFile { file_id, attempt } => {
                // The cancel names the file its attempt fetches.
                assert_eq!(out_fetch.remove(attempt), Some(*file_id));
            }
            ViewerEffect::DecodeGeneration(generation) => {
                // Older queued results never deliver, so their attempts are dead.
                out_decode.retain(|attempt, _| *attempt >= *generation);
            }
            ViewerEffect::WakeAt { deadline, timer, .. } => {
                *host_timer = Some((*deadline, *timer));
            }
            ViewerEffect::CancelWake { timer } if host_timer.is_some_and(|(_, t)| t == *timer) => {
                *host_timer = None;
            }
            _ => {}
        }
    }
}

fn payload(rng: &mut Rng, id: i64) -> DecodedImage {
    // Usually the sharp size, sometimes smaller or larger to move the reservation;
    // id 3 (unknown dims) sometimes decodes below its 128 MiB reservation.
    let (w, h) = match (id, rng.below(7)) {
        (2, 0) => (3000, 2000),
        (3, 0) => (5000, 5000),
        (_, 1) => (32, 32),
        (_, 2) => (128, 128),
        _ => (64, 64),
    };
    let len = w as usize * h as usize * 4;
    DecodedImage {
        rgba: ente_media::Rgba {
            width: w,
            height: h,
            pixels: vec![id as u8; len],
        },
        exif: None,
    }
}

fn run_seed(seed: u64) {
    let mut rng = Rng(seed);
    let mut state = ViewerState::new();
    let mut items = prop_items();
    let mut now = 0.0f64;
    let mut out_fetch: HashMap<u64, i64> = HashMap::new();
    let mut out_decode: HashMap<u64, i64> = HashMap::new();
    let mut host_timer: Option<(f64, u64)> = None;
    let mut issued = Vec::new();

    for step_no in 0..400 {
        now += rng.below(50) as f64 / 1000.0;
        let mut drop_assert: Option<i64> = None;
        let mut live_wake = false;
        let open = matches!(state, ViewerState::Open(_));
        let op = rng.below(if open { 32 } else { 3 });
        let event = match (open, op) {
            (false, _) => {
                // An emptied timeline re-syncs before the next open.
                if items.is_empty() {
                    items = prop_items();
                    out_fetch.clear();
                    out_decode.clear();
                }
                ViewerEvent::Open {
                    source: Source::Engine,
                    items: items.clone(),
                    index: rng.below(items.len() as u64) as usize,
                    viewport: Viewport::new(1170.0, 710.0),
                    fullscreen: false,
                }
            }
            (true, 0) => ViewerEvent::Next,
            (true, 1) => ViewerEvent::Prev,
            (true, 2) => ViewerEvent::KeyPressed(random_key(&mut rng)),
            (true, 3) => ViewerEvent::Retry,
            (true, 4) => {
                // Mostly the live timer, sometimes a stale one (must be silent).
                // The live id comes from the host-timer model, so a cancelled
                // timer can only ever be generated as a stale event.
                // The runner delivers a live Wake only once the fake clock
                // reaches its deadline (`docs/design/viewer.md`); fast-forward
                // to it so the generator never schedules an early live wake.
                // Early-wake tolerance stays covered by the dedicated
                // `wake_tests` case instead of the randomized schedules.
                if let Some((deadline, _)) = host_timer
                    && now < deadline
                {
                    now = deadline;
                }
                let live = host_timer.map(|(_, t)| t);
                let timer = match live {
                    Some(t) if rng.below(2) == 0 => t,
                    Some(t) => t + 1000,
                    None => 999,
                };
                live_wake = live.is_some_and(|t| t == timer);
                ViewerEvent::Wake { timer }
            }
            (true, 5) => ViewerEvent::Resized {
                viewport: Viewport::new(200.0 + rng.below(1800) as f32, 200.0 + rng.below(900) as f32),
            },
            (true, 6) => ViewerEvent::ToggleZoom,
            (true, 7) => ViewerEvent::ToggleControls,
            (true, 8) => ViewerEvent::OpenInfo,
            (true, 9) => ViewerEvent::CloseInfo,
            (true, 10) => ViewerEvent::OpenShortcuts,
            (true, 11) => ViewerEvent::CloseShortcuts,
            (true, 22) => ViewerEvent::OpenMoreMenu,
            (true, 23) => ViewerEvent::CloseMoreMenu,
            (true, 12) => ViewerEvent::ToggleFullscreen,
            (true, 13) => ViewerEvent::PointerMoved,
            (true, 14) => ViewerEvent::TapImage {
                focal_x: 10.0,
                focal_y: -20.0,
            },
            (true, 15) => ViewerEvent::ZoomBy {
                factor: [0.4, 1.5, 3.0][rng.below(3) as usize],
                focal_x: 0.0,
                focal_y: 0.0,
            },
            (true, 16) => ViewerEvent::PanBy { dx: 80.0, dy: -40.0 },
            (true, 17) => ViewerEvent::Close,
            (true, 18) => ViewerEvent::SignedOut,
            (true, 19) => ViewerEvent::WindowFullscreenChanged {
                fullscreen: rng.below(2) == 0,
            },
            (true, 21) => ViewerEvent::TapBackground,
            (true, 24) => {
                // The source machine's bounded retry failure only replaces its own
                // fetch admission; a decoding/ready slot must survive it. Both
                // dispositions are generated: the oracle pins the exact one.
                let ViewerState::Open(open) = &state else {
                    panic!("open branch without an open viewer");
                };
                ViewerEvent::SourceFailed {
                    file_id: open.current_item().id,
                    retryable: rng.below(2) == 0,
                }
            }
            (true, 20) => {
                // Timeline sync: keep all, drop one, or empty (which closes).
                let keep = rng.below(10);
                if keep == 0 {
                    ViewerEvent::TimelineUpdated {
                        items: Vec::new(),
                        clear_failed: false,
                    }
                } else if keep <= 3 && items.len() > 1 {
                    let drop_id = items[rng.below(items.len() as u64) as usize].id;
                    items = items.iter().filter(|it| it.id != drop_id).cloned().collect();
                    // The ledger keeps the dropped file's attempts on purpose: the
                    // machine must cancel them in this update, and the scan below
                    // retires the cancels — leftovers fail the drop assertion.
                    drop_assert = Some(drop_id);
                    ViewerEvent::TimelineUpdated {
                        items: items.clone(),
                        clear_failed: rng.below(2) == 0,
                    }
                } else {
                    ViewerEvent::TimelineUpdated {
                        items: items.clone(),
                        clear_failed: rng.below(2) == 0,
                    }
                }
            }
            _ => {
                // Async completions: the live attempt, or a stale one (+1000), or a
                // file with no slot at all. Stale answers must change nothing.
                let stale = rng.below(3) == 0;
                let id = items[rng.below(items.len() as u64) as usize].id;
                let kind = rng.below(4);
                let bump = if stale { 1000 } else { 0 };
                match kind {
                    0 => {
                        let attempt = live_attempt(&out_fetch, id).unwrap_or(1) + bump;
                        ViewerEvent::FetchProgress {
                            file_id: id,
                            attempt,
                            progress: crate::slots::DownloadProgress::Downloading {
                                loaded: 10,
                                total: Some(100),
                            },
                        }
                    }
                    1 => {
                        let attempt = live_attempt(&out_fetch, id).unwrap_or(1) + bump;
                        ViewerEvent::FetchReady {
                            file_id: id,
                            attempt,
                            source: FullSource::Synthetic { seed: 7 },
                        }
                    }
                    2 => {
                        let attempt = live_attempt(&out_fetch, id).unwrap_or(1) + bump;
                        let failure = if rng.below(4) == 0 {
                            FetchFailure::Permanent("gone".into())
                        } else {
                            FetchFailure::Transient("flaky".into())
                        };
                        ViewerEvent::FetchFailed {
                            file_id: id,
                            attempt,
                            failure,
                        }
                    }
                    _ => {
                        let attempt = live_attempt(&out_decode, id).unwrap_or(1) + bump;
                        let result = match rng.below(6) {
                            0 | 1 => Err(DecodeFailure::Rejected("busy".into())),
                            2 => Err(DecodeFailure::Malformed("bad".into())),
                            3 => Err(DecodeFailure::TooLarge),
                            _ => Ok(payload(&mut rng, id)),
                        };
                        ViewerEvent::Decoded {
                            file_id: id,
                            attempt,
                            result,
                        }
                    }
                }
            }
        };
        // Accepted completions retire the tracked live attempt; superseded or stale
        // ones leave no slot behind, so the maps only ever hold live attempts.
        // The file id must match too: a completion for another file must never
        // retire this file's live attempt, or the ledger forgets work the machine
        // still holds and the stale-attempt probe below misfires.
        let retired = match &event {
            ViewerEvent::FetchReady { file_id, attempt, .. } | ViewerEvent::FetchFailed { file_id, attempt, .. }
                if out_fetch.get(attempt) == Some(file_id) =>
            {
                Some((*attempt, true))
            }
            ViewerEvent::Decoded { file_id, attempt, .. } if out_decode.get(attempt) == Some(file_id) => {
                Some((*attempt, false))
            }
            _ => None,
        };
        if live_wake {
            // Delivery consumes PR-2's pending timer before the step's effects
            // install any replacement; retiring after the scan would erase the
            // new arming and hide a leaked timer from the idle assert.
            host_timer = None;
        }
        // An accepted live rejection must enter `Backoff` with the next retry
        // count, or fail retryable at the cap: capture the pre-step count so
        // the oracle below requires the outcome instead of merely allowing it.
        let rejected_probe = match &event {
            ViewerEvent::Decoded {
                file_id,
                attempt,
                result: Err(DecodeFailure::Rejected(_)),
            } if out_decode.get(attempt) == Some(file_id) => {
                if let ViewerState::Open(open) = &state {
                    open.slots
                        .iter()
                        .find(|s| s.file_id == *file_id)
                        .and_then(|s| match s.state {
                            SlotState::Decoding {
                                attempt: live, retries, ..
                            } if live == *attempt => Some((*file_id, retries)),
                            _ => None,
                        })
                } else {
                    None
                }
            }
            _ => None,
        };
        let tap_controls = match (&state, &event) {
            (ViewerState::Open(open), ViewerEvent::TapBackground) => Some(match open.overlay {
                OverlayState::Info | OverlayState::Shortcuts | OverlayState::MoreMenu => open.controls,
                OverlayState::None => match open.controls {
                    ControlsState::WindowedVisible => ControlsState::WindowedHidden,
                    ControlsState::WindowedHidden => ControlsState::WindowedVisible,
                    ControlsState::FullscreenVisible { .. } => ControlsState::FullscreenAutoHidden,
                    ControlsState::FullscreenAutoHidden | ControlsState::FullscreenLockedHidden => {
                        ControlsState::FullscreenVisible { hide_at: now + 3.0 }
                    }
                },
            }),
            _ => None,
        };
        let source_failure = support::source_failure_probe(&state, &event);
        let fx = step(&mut state, now, event);
        support::assert_source_failure(&state, source_failure);
        if let Some(expected) = tap_controls {
            let ViewerState::Open(open) = &state else {
                panic!("tap closed viewer");
            };
            assert_eq!(open.controls, expected, "independent background-tap oracle");
        }
        for effect in &fx {
            match effect {
                ViewerEffect::FetchFullFile { file_id, attempt } => issued.push((*file_id, *attempt, true)),
                ViewerEffect::DecodeFull { file_id, attempt, .. } => issued.push((*file_id, *attempt, false)),
                _ => {}
            }
        }
        match retired {
            Some((attempt, true)) => {
                out_fetch.remove(&attempt);
            }
            Some((attempt, false)) => {
                out_decode.remove(&attempt);
            }
            None => {}
        }
        // Stale completions must emit no follow-on work and move no bytes.
        if matches!(state, ViewerState::Open(_)) {
            scan_attempts(&fx, &mut out_fetch, &mut out_decode, &mut host_timer);
            // A dropped file's work must die in the update that drops it: the
            // scan above retires the machine's cancels, so anything left tracks
            // a request the machine forgot to cancel.
            if let Some(dropped) = drop_assert {
                assert!(
                    out_fetch.values().all(|file| *file != dropped) && out_decode.values().all(|file| *file != dropped),
                    "seed {seed} step {step_no}: work for dropped file {dropped} not cancelled: {fx:?}"
                );
            }
        } else {
            // Closing cancels everything in flight; retiring the close effects
            // first turns a missing cancel into a leftover instead of hiding it.
            scan_attempts(&fx, &mut out_fetch, &mut out_decode, &mut host_timer);
            assert!(
                out_fetch.is_empty() && out_decode.is_empty(),
                "seed {seed} step {step_no}: close leaked work: {fx:?}"
            );
        }
        check_invariants(&state, now, &items, &fx, &out_fetch, &out_decode, &host_timer);
        // The rejection outcome the probe above captured: below the cap the
        // slot backs off with exactly the next count; at the cap it fails
        // retryable. A regression that permanently failed the slide on its
        // first rejection satisfies neither arm.
        if let Some((id, retries)) = rejected_probe
            && let ViewerState::Open(open) = &state
        {
            let slot = open.slots.iter().find(|s| s.file_id == id);
            if retries + 1 >= MAX_ATTEMPTS {
                assert!(
                    matches!(
                        slot.map(|s| &s.state),
                        Some(SlotState::Failed {
                            disposition: FailureDisposition::Retryable,
                            retries: terminal,
                            ..
                        }) if *terminal == retries + 1
                    ),
                    "seed {seed} step {step_no}: rejected decode at the cap must fail retryable with retries {}",
                    retries + 1
                );
            } else {
                assert!(
                    matches!(
                        slot.map(|s| &s.state),
                        Some(SlotState::Backoff { retries: next, .. }) if *next == retries + 1
                    ),
                    "seed {seed} step {step_no}: rejected decode must back off with retries {}",
                    retries + 1
                );
            }
        }
        // Every ~25 steps, hammer one live attempt with a stale twin and demand
        // silence. The target is a live Fetching slot with the smallest file id,
        // read from the state itself — never a retired attempt from the trackers —
        // so reruns probe the same file and always exercise a live guard.
        if step_no % 25 == 0
            && let ViewerState::Open(open) = &state
            && let Some((id, attempt)) = open
                .slots
                .iter()
                .filter(|s| matches!(s.state, SlotState::Fetching { .. }))
                .min_by_key(|s| s.file_id)
                .and_then(|s| match s.state {
                    SlotState::Fetching { attempt, .. } => Some((s.file_id, attempt)),
                    _ => None,
                })
        {
            let before = format!("{state:?}");
            let fx = step(
                &mut state,
                now,
                ViewerEvent::FetchReady {
                    file_id: id,
                    attempt: issued
                        .iter()
                        .rev()
                        .find(|(fid, old, fetch)| *fid == id && *fetch && *old < attempt)
                        .map_or(attempt + 1000, |(_, old, _)| *old),
                    source: FullSource::Synthetic { seed: 9 },
                },
            );
            // A stale reply is a complete no-op: no effects at all (a bare
            // `Rebuild` or a timer re-arm would pass a work-only probe) and
            // no state change, including the live slot and the wake tracker.
            assert!(
                fx.is_empty(),
                "seed {seed} step {step_no}: stale FetchReady was not silent: {fx:?}"
            );
            assert_eq!(
                format!("{state:?}"),
                before,
                "seed {seed} step {step_no}: stale FetchReady changed state"
            );
            // Then drive the live fetch to a decoding slot and hammer the decode
            // guard with a stale twin: the slot must stay Decoding with no paint.
            // Retire the completed fetch first and scan the decode, so the
            // attempt maps track exactly what the machine holds outstanding.
            assert_eq!(out_fetch.remove(&attempt), Some(id));
            let fx = step(
                &mut state,
                now,
                ViewerEvent::FetchReady {
                    file_id: id,
                    attempt,
                    source: FullSource::Synthetic { seed: 9 },
                },
            );
            scan_attempts(&fx, &mut out_fetch, &mut out_decode, &mut host_timer);
            let before_decode = format!("{state:?}");
            let live_decode = fx.iter().find_map(|e| match e {
                ViewerEffect::DecodeFull {
                    file_id: fid, attempt, ..
                } if *fid == id => Some(*attempt),
                _ => None,
            });
            if let Some(live_decode) = live_decode {
                let stale_decode = issued
                    .iter()
                    .rev()
                    .find(|(fid, old, fetch)| *fid == id && !*fetch && *old < live_decode)
                    .map_or(live_decode + 1000, |(_, old, _)| *old);
                issued.push((id, live_decode, false));
                let fx = step(
                    &mut state,
                    now,
                    ViewerEvent::Decoded {
                        file_id: id,
                        attempt: stale_decode,
                        result: Ok(payload(&mut rng, id)),
                    },
                );
                assert!(
                    fx.is_empty(),
                    "seed {seed} step {step_no}: stale Decoded was not silent: {fx:?}"
                );
                assert_eq!(
                    format!("{state:?}"),
                    before_decode,
                    "seed {seed} step {step_no}: stale Decoded changed state"
                );
            }
            check_invariants(&state, now, &items, &fx, &out_fetch, &out_decode, &host_timer);
        }
    }
}

#[test]
fn random_sequences_hold_every_invariant() {
    run_seed(0x1D3A_7B11);
    run_seed(0x00C0_FFEE);
    run_seed(0x5EED_2026);
}
