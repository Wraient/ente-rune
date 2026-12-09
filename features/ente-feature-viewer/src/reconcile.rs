//! Prefetch window and budget admission for the open viewer.
//!
//! One rule shapes everything here: the engine serves a single full-size download at a
//! time per viewer (`crates/ente-sync` keeps only the latest pending full-file job), so
//! admission is serial — at most one fetch or decode in flight, current slide first.
//! A second code path that re-requests would churn the engine queue (checklist #10).

use rune::Pixels;

use crate::machine::ViewerEffect;
use crate::open::OpenViewer;
use crate::slots::{
    CapSource, DownloadProgress, FailureDisposition, FullSource, MAX_ATTEMPTS, MAX_SINGLE_IMAGE_BYTES, SlotEntry,
    SlotEvent, SlotState, SlotStep, VIEWER_CACHE_BYTES, admission_bytes, dims_known, estimate_bytes, step_slot,
};
use crate::{FileKind, Source};

/// Borrows the open session for arms that only mutate it. `step_open` guarantees the
/// session is open before calling; a closed state here returns no effects.
pub(crate) fn open_mut(state: &mut crate::machine::ViewerState) -> Option<&mut OpenViewer> {
    match state {
        crate::machine::ViewerState::Open(open) => Some(open),
        crate::machine::ViewerState::Closed { .. } => None,
    }
}

/// Routes one async completion or retry into its slot. Stale answers (wrong attempt,
/// or a slot the window already dropped) change nothing and release nothing.
pub(crate) fn handle_slot_event(
    open: &mut OpenViewer,
    now: f64,
    file_id: i64,
    event: SlotEvent,
    fx: &mut Vec<ViewerEffect>,
) {
    let Some(pos) = open.slots.iter().position(|s| s.file_id == file_id) else {
        return;
    };
    // Paint-boundary resample (issue #57 stopgap): an over-limit decode never
    // enters step — the slot stays Decoding under its live attempt and the
    // host runs the downscale on a blocking worker, answering through the
    // normal Decoded path with fittable pixels. A stale answer (retired
    // attempt, replaced slot) falls through to step's silence below. The
    // limit read is one atomic load; the pixels never move on this thread.
    let limit = rune::image::pixels::max_side();
    let outcome = match event {
        SlotEvent::Decoded {
            attempt,
            result: Ok(image),
        } if (image.rgba.width > limit || image.rgba.height > limit)
            && well_formed(&image.rgba)
            && matches!(&open.slots[pos].state, SlotState::Decoding { attempt: live, .. } if live == &attempt) =>
        {
            fx.push(ViewerEffect::Resample {
                file_id,
                attempt,
                decoded: image,
                max_side: limit,
            });
            SlotStep::NoChange
        }
        event => step_slot(&mut open.slots[pos], now, &mut open.next_attempt, event),
    };
    match outcome {
        SlotStep::NoChange => {}
        SlotStep::Rebuild => {
            if file_id == open.current_item().id {
                fx.push(ViewerEffect::Rebuild);
            }
        }
        SlotStep::StartDecode { attempt, source } => {
            // The fetch's admission intent rides in `Decoding.cap` until the
            // issuance below overwrites it with the issued class. Anything
            // else issues the estimate, which refuses safely (retryable when
            // current) if this ever misfires.
            let intent = open
                .slots
                .iter()
                .find(|s| s.file_id == file_id)
                .map(|s| match s.state {
                    SlotState::Decoding { cap, .. } => cap,
                    SlotState::Fetching { .. }
                    | SlotState::Backoff { .. }
                    | SlotState::Ready { .. }
                    | SlotState::BudgetSkipped { .. }
                    | SlotState::Failed { .. } => CapSource::Estimate,
                })
                .unwrap_or(CapSource::Estimate);
            let (max_bytes, issued) = decode_cap(open, file_id, intent, fx);
            fx.push(ViewerEffect::DecodeFull {
                file_id,
                attempt,
                max_bytes,
                source,
            });
            // Record the issuance class on the slot: a later `TooLarge` refusal
            // is terminal only if it was issued at the full cap, retryable
            // otherwise.
            if let Some(slot) = open.slots.iter_mut().find(|s| s.file_id == file_id)
                && let SlotState::Decoding {
                    cap, reserved_bytes, ..
                } = &mut slot.state
            {
                *cap = issued;
                *reserved_bytes = max_bytes;
            }
            if file_id == open.current_item().id {
                fx.push(ViewerEffect::Rebuild);
            }
        }
        SlotStep::BudgetDelta { rebuild } => {
            reconcile_and_admit(open, now, fx);
            if rebuild && file_id == open.current_item().id {
                fx.push(ViewerEffect::Rebuild);
            }
        }
        SlotStep::DecodedReady { image } => {
            settle_ready(open, file_id, image, fx);
            reconcile_and_admit(open, now, fx);
            if file_id == open.current_item().id {
                fx.push(ViewerEffect::Rebuild);
            }
        }
        SlotStep::ResetToAbsent => {
            open.slots.swap_remove(pos);
            reconcile_and_admit(open, now, fx);
            fx.push(ViewerEffect::Rebuild);
        }
    }
}

/// Shape check for the resample guard: only well-formed buffers reach the
/// host downscale.
fn well_formed(rgba: &ente_media::Rgba) -> bool {
    let expected = (rgba.width as usize)
        .saturating_mul(rgba.height as usize)
        .saturating_mul(4);
    rgba.width != 0 && rgba.height != 0 && rgba.pixels.len() == expected
}

/// Downscales decoded pixels to fit the texture side limit, preserving
/// aspect (the box filter stopgap; see the module docs). Indexes `pixels`
/// directly, so callers must pass a buffer matching its dims: the resample
/// guard admits only well-formed input and malformed results fall through to
/// `step_slot`, which fails them permanently — never Resample.
pub(crate) fn downscale_to_limit(image: ente_media::Rgba, limit: u32) -> ente_media::Rgba {
    downscale_to_box(image, limit, limit)
}

/// Box-filter downscale to fit `box_w`×`box_h`, preserving aspect; never upscales.
pub(crate) fn downscale_to_box(mut image: ente_media::Rgba, box_w: u32, box_h: u32) -> ente_media::Rgba {
    let (w, h) = (image.width, image.height);
    if w <= box_w && h <= box_h || w == 0 || h == 0 {
        return image;
    }
    let scale = (box_w as f32 / w as f32).min(box_h as f32 / h as f32);
    let (nw, nh) = (
        ((w as f32 * scale).round() as u32).min(box_w).max(1),
        ((h as f32 * scale).round() as u32).min(box_h).max(1),
    );
    for y in 0..nh {
        let y0 = (y as u64 * h as u64 / nh as u64) as usize;
        let y1 = ((y as u64 + 1) * h as u64 / nh as u64) as usize;
        for x in 0..nw {
            let x0 = (x as u64 * w as u64 / nw as u64) as usize;
            let x1 = ((x as u64 + 1) * w as u64 / nw as u64) as usize;
            let mut sum = [0u64; 4];
            let mut n = 0u64;
            for sy in y0..y1.max(y0 + 1) {
                for sx in x0..x1.max(x0 + 1) {
                    let pixel = &image.pixels[(sy * w as usize + sx) * 4..][..4];
                    for (acc, byte) in sum.iter_mut().zip(pixel.iter()) {
                        *acc += u64::from(*byte);
                    }
                    n += 1;
                }
            }
            let mut pixel = [0u8; 4];
            for (slot, total) in pixel.iter_mut().zip(sum.iter()) {
                *slot = (total / n.max(1)) as u8;
            }
            image.pixels[(y as usize * nw as usize + x as usize) * 4..][..4].copy_from_slice(&pixel);
        }
    }
    image.pixels.truncate(nw as usize * nh as usize * 4);
    // Shrink to the recorded length: truncate keeps the original allocation,
    // so the budget would undercount the held bytes (decoder convention at
    // full_decode.rs: `into_boxed_slice().into_vec()`).
    image.pixels = image.pixels.into_boxed_slice().into_vec();
    image.width = nw;
    image.height = nh;
    image
}

/// Places a freshly decoded image: while over budget, evicts non-current slots
/// farthest from the current slide first. The reservation covered an estimate, but
/// the decoded bytes are real and can be larger (known dimensions can be stale;
/// unknown dimensions reserve nothing at fetch admission), so admission-time
/// estimates alone cannot bound the total: the decode cap and this settle are
/// the bound. The current slide always paints (its bytes are why the viewer is open; a
/// single image never exceeds the budget alone); a neighbour that still does not
/// fit parks as `BudgetSkipped` with zero bytes instead of ping-ponging fetch/decode.
fn settle_ready(open: &mut OpenViewer, file_id: i64, image: ente_media::Rgba, fx: &mut Vec<ViewerEffect>) {
    let win = open.window_ids();
    let current_id = open.current_item().id;
    let current_pos = win.iter().position(|&id| id == current_id).unwrap_or(usize::MAX);
    // If the decoded image does not fit beside the current slide alone, parking it
    // immediately keeps the cached neighbours: evicting them first could not make
    // room, and would only churn fetch/decode work to end up parked anyway.
    if file_id != current_id {
        let current_bytes = open.current_slot().map_or(0, |current| current.state.reserved_bytes());
        let actual = image.pixels.len();
        if current_bytes + actual > VIEWER_CACHE_BYTES
            && let Some(pos) = open.slots.iter().position(|s| s.file_id == file_id)
        {
            // Never painted (still decoding), so the view holds no clone: no
            // rebuild needed for the park itself.
            park_slot(open, pos, actual);
            return;
        }
    }
    while open.reserved_bytes() > VIEWER_CACHE_BYTES {
        let Some(idx) = farthest_evictable(&open.slots, &win, current_pos, |id| id != file_id && id != current_id)
        else {
            break;
        };
        // A decoded neighbour parks with its MEASURED bytes instead of leaving:
        // re-admitting it at the metadata estimate would refetch, decode big again,
        // and evict the next neighbour — an endless fetch/decode cycle with no
        // navigation. Parked slots re-enter only when they fit, or as the current
        // slide. In-flight evictees have no measurement yet and are removed; their
        // serial re-admission terminates because each decode parks a Ready slot.
        if matches!(open.slots[idx].state, SlotState::Ready { .. }) {
            let bytes = open.slots[idx].state.reserved_bytes();
            park_slot(open, idx, bytes);
            // The machine dropped its pixel handle; the view drops its clone on
            // this rebuild, or the bytes stay alive past the machine's accounting.
            fx.push(ViewerEffect::Rebuild);
        } else {
            let removed = open.slots.swap_remove(idx);
            cancel_slot_if_in_flight(&removed, &mut open.next_attempt, fx);
        }
    }
    if open.reserved_bytes() > VIEWER_CACHE_BYTES && file_id != current_id {
        if let Some(pos) = open.slots.iter().position(|s| s.file_id == file_id) {
            // Never painted (this step decodes it), so the view holds no clone.
            let bytes = open.slots[pos].state.reserved_bytes();
            park_slot(open, pos, bytes);
        }
    } else if let Some(slot) = open.slots.iter().find(|s| s.file_id == file_id) {
        fx.push(ViewerEffect::PaintFull {
            pixels: slot.pixels.clone(),
            image,
        });
    }
}

/// Parks a slot with its measured bytes, releasing the machine's pixel handle.
/// Slots the view may have painted (any `Ready` park) need a `Rebuild` from the
/// caller on top, so the view drops its clone too.
fn park_slot(open: &mut OpenViewer, pos: usize, known_bytes: usize) {
    open.slots[pos].pixels = Pixels::new();
    open.slots[pos].state = SlotState::BudgetSkipped { known_bytes };
}

/// Index of the next eviction victim: the reserved-bytes holder farthest from
/// the current slide in window order, among slots the predicate keeps. Ties
/// evict the behind-side neighbour first — the window is travel-ordered with
/// the behind slide earliest, so the earlier entry is the one a swipe lands on
/// last in both travel directions.
fn farthest_evictable(
    slots: &[SlotEntry],
    win: &[i64],
    current_pos: usize,
    evictable: impl Fn(i64) -> bool,
) -> Option<usize> {
    slots
        .iter()
        .enumerate()
        .filter(|(_, s)| evictable(s.file_id) && s.state.reserved_bytes() > 0)
        .map(|(i, s)| {
            let pos = win.iter().position(|&id| id == s.file_id).unwrap_or(usize::MAX);
            (pos.abs_diff(current_pos), std::cmp::Reverse(pos), i)
        })
        .max_by_key(|&(distance, rev, _)| (distance, rev))
        .map(|(_, _, i)| i)
}

/// Manual retry from the error state: only the current file, only when retryable.
/// The slot is dropped (`ResetToAbsent`) and admission re-requests it from scratch,
/// so a manual retry starts a fresh retry count instead of continuing the failed one.
pub(crate) fn retry_current(open: &mut OpenViewer, now: f64, fx: &mut Vec<ViewerEffect>) {
    let cid = open.current_item().id;
    let Some(pos) = open.slots.iter().position(|s| s.file_id == cid) else {
        return;
    };
    let outcome = step_slot(&mut open.slots[pos], now, &mut open.next_attempt, SlotEvent::Retry);
    if matches!(outcome, SlotStep::ResetToAbsent) {
        open.slots.swap_remove(pos);
        reconcile_and_admit(open, now, fx);
        fx.push(ViewerEffect::Rebuild);
    }
}

/// Shows the source machine's terminal failure on the current slide (`ViewerEvent::SourceFailed`).
/// The failure uses the existing slot so the status island and Retry button match a leased-fetch
/// failure (`download-progress.ts:4-16`); `retryable` picks that same disposition, so corrupt
/// bytes are terminal instead of offering a Retry that cannot succeed. Only the fetch admission
/// this slice issued is replaceable, because a decoding/ready slot has live work of its own.
/// Returns whether the state changed.
pub(crate) fn fail_source(open: &mut OpenViewer, file_id: i64, retryable: bool, fx: &mut Vec<ViewerEffect>) -> bool {
    if open.current_item().id != file_id || open.current_item().kind != FileKind::Image {
        return false;
    }
    let failed = SlotState::Failed {
        message: "the full file could not be downloaded".into(),
        disposition: if retryable {
            FailureDisposition::Retryable
        } else {
            FailureDisposition::Permanent
        },
        retries: MAX_ATTEMPTS,
    };
    match open.slots.iter_mut().find(|slot| slot.file_id == file_id) {
        Some(slot) => match slot.state {
            SlotState::Fetching { attempt, .. } => {
                slot.state = failed;
                fx.push(ViewerEffect::CancelFullFile { file_id, attempt });
                true
            }
            SlotState::Decoding { .. }
            | SlotState::Backoff { .. }
            | SlotState::Ready { .. }
            | SlotState::BudgetSkipped { .. }
            | SlotState::Failed { .. } => false,
        },
        None => {
            open.slots.push(SlotEntry {
                file_id,
                pixels: Pixels::new(),
                state: failed,
            });
            true
        }
    }
}

/// Drops terminal failures for items the synced reload restored, so a refreshed
/// file retries at attempt 0 without leaving its slide (mirrors the gallery
/// `clear_failed` reload path). Every restored file counts, not just the current
/// one: admission skips `Failed` slots and manual retry only answers the current
/// file, so a refreshed neighbour would otherwise keep its old error after `Next`
/// moves onto it with no path that ever clears it. `Failed` holds no reserved
/// bytes, so removal adjusts nothing.
pub(crate) fn clear_restored_failed(open: &mut OpenViewer) {
    let mut i = 0;
    while i < open.slots.len() {
        let restored = open.items.iter().any(|it| it.id == open.slots[i].file_id);
        if restored && matches!(open.slots[i].state, SlotState::Failed { .. }) {
            open.slots.swap_remove(i);
        } else {
            i += 1;
        }
    }
}

/// Drops thumbnail handles outside the prefetch window. The items list spans the
/// whole timeline slice and every item may carry its grid thumbnail, but only
/// window slides ever need a fallback while full-size loads — so retained
/// thumbnails stay bounded to `MAX_SLOTS` entries (and their bytes with them)
/// however long the session runs or however often the timeline re-syncs.
/// Runs on open, every move, and every timeline update (which re-supplies thumbs).
pub(crate) fn trim_thumbs_to_window(open: &mut OpenViewer) {
    let win = open.window_ids();
    for item in &mut open.items {
        if !win.contains(&item.id) {
            item.thumb.take();
        }
    }
}

/// Drops slots for items that are no longer still images (sync changed their kind).
pub(crate) fn reclaim_non_image_slots(open: &mut OpenViewer, fx: &mut Vec<ViewerEffect>) {
    let mut i = 0;
    while i < open.slots.len() {
        let fid = open.slots[i].file_id;
        let still_image = open.items.iter().any(|it| it.id == fid && it.kind == FileKind::Image);
        if still_image {
            i += 1;
        } else {
            let removed = open.slots.swap_remove(i);
            cancel_slot_if_in_flight(&removed, &mut open.next_attempt, fx);
        }
    }
}

/// Evicts reserved bytes held by non-`keep` slots until `needed` fits, farthest
/// from the current slide first (like `settle_ready`). A decoded evictee parks
/// with its measured bytes plus a `Rebuild`, so the view drops its pixel clone;
/// an in-flight evictee is removed and cancelled, releasing bytes it never drew.
fn evict_to_fit(open: &mut OpenViewer, keep: Option<i64>, needed: usize, fx: &mut Vec<ViewerEffect>) {
    let win = open.window_ids();
    let current_id = open.current_item().id;
    let current_pos = win.iter().position(|&id| id == current_id).unwrap_or(usize::MAX);
    while open.reserved_bytes() + needed > VIEWER_CACHE_BYTES {
        let Some(pos) = farthest_evictable(&open.slots, &win, current_pos, |id| Some(id) != keep) else {
            break;
        };
        if let SlotState::Ready { bytes, .. } = open.slots[pos].state {
            park_slot(open, pos, bytes);
            fx.push(ViewerEffect::Rebuild);
        } else {
            let removed = open.slots.swap_remove(pos);
            cancel_slot_if_in_flight(&removed, &mut open.next_attempt, fx);
        }
    }
}

/// Decode allocation cap for one file: the issued bytes plus the cap class the
/// issuer records. The current slide re-issues a promoted or full-cap attempt
/// at the full per-image cap and a fresh attempt at its estimate, so decoding
/// it never evicts cached neighbours for headroom it will not use; a stale
/// underestimate that refuses `TooLarge` retries at the full cap through the
/// `CapLimited` path instead. A neighbour must fit in the bytes left after
/// every other retained reservation, so a stale underestimate in its metadata
/// cannot allocate past the admitted budget. PR-2 refuses images larger than
/// `max_bytes` (`TooLarge`) instead of downsampling: only a refusal issued at
/// the full cap is terminal.
pub(crate) fn decode_cap(
    open: &mut OpenViewer,
    file_id: i64,
    intent: CapSource,
    fx: &mut Vec<ViewerEffect>,
) -> (usize, CapSource) {
    let current = open.current_item();
    let own_bytes = open
        .slots
        .iter()
        .find(|s| s.file_id == file_id)
        .map_or(0, |s| s.state.reserved_bytes());
    if current.id == file_id && current.kind == FileKind::Image {
        let estimate = open
            .items
            .iter()
            .find(|it| it.id == file_id)
            .map_or(MAX_SINGLE_IMAGE_BYTES, estimate_bytes);
        let known = open.items.iter().find(|it| it.id == file_id).is_some_and(dims_known);
        let (cap, issued) = match intent {
            CapSource::Promoted | CapSource::Full => (MAX_SINGLE_IMAGE_BYTES, intent),
            CapSource::Estimate if estimate >= MAX_SINGLE_IMAGE_BYTES => (MAX_SINGLE_IMAGE_BYTES, CapSource::Full),
            CapSource::Estimate => (estimate, CapSource::Estimate),
        };
        // Unknown dimensions issue the full cap but evict nothing for it:
        // `settle_ready` bounds by measured bytes once known, and evicting
        // for a worst case the decode may not need discards the preload.
        // A promoted attempt has proven larger than its room, so it evicts.
        let evict_for = if intent == CapSource::Full && !known {
            0
        } else {
            cap.saturating_sub(own_bytes)
        };
        evict_to_fit(open, Some(file_id), evict_for, fx);
        return (cap, issued);
    }
    let cap = MAX_SINGLE_IMAGE_BYTES.min(VIEWER_CACHE_BYTES.saturating_sub(open.reserved_bytes() - own_bytes));
    let issued = if cap >= MAX_SINGLE_IMAGE_BYTES {
        CapSource::Full
    } else {
        CapSource::Estimate
    };
    (cap, issued)
}

/// A `CapLimited` refusal still has a full-cap retry coming while attempts
/// remain. Shared by the preemption check and the promotion below: an
/// exhausted refusal (`retries >= MAX_ATTEMPTS`) stands terminally for manual
/// `Retry`, so it must neither preempt an in-flight neighbour nor re-admit.
fn wants_promotion(retries: u8) -> bool {
    retries < MAX_ATTEMPTS
}

/// The window core: drop out-of-window slots, then admit at most one new request —
/// the current slide first, neighbours only while nothing is in flight and the current
/// slide is not waiting on backoff. Current always fits (neighbours are evicted for
/// it); neighbours admit only when they fit without eviction.
pub(crate) fn reconcile_and_admit(open: &mut OpenViewer, now: f64, fx: &mut Vec<ViewerEffect>) {
    let win = open.window_ids();
    let current_item = open.current_item();
    let current_image_id = (current_item.kind == FileKind::Image).then_some(current_item.id);

    let mut i = 0;
    while i < open.slots.len() {
        if win.contains(&open.slots[i].file_id) {
            i += 1;
        } else {
            let removed = open.slots.swap_remove(i);
            cancel_slot_if_in_flight(&removed, &mut open.next_attempt, fx);
        }
    }

    // A `BudgetSkipped` current slide re-enters admission below (its bytes are free now).
    if let Some(cid) = current_image_id
        && let Some(pos) = open
            .slots
            .iter()
            .position(|s| s.file_id == cid && matches!(s.state, SlotState::BudgetSkipped { .. }))
    {
        open.slots.swap_remove(pos);
    }

    open.slots
        .sort_by_key(|s| win.iter().position(|&id| id == s.file_id).unwrap_or(usize::MAX));

    // The current slide pre-empts in-flight neighbours: one full-size download runs at
    // a time, and it must be the visible one.
    if let Some(cid) = current_image_id {
        let current_needs_work = match open.slots.iter().find(|s| s.file_id == cid).map(|s| &s.state) {
            None => true,
            Some(SlotState::Backoff { due, .. }) => now >= *due,
            // A capped refusal retries at the full cap the moment the slide is
            // selected, like a due backoff: the visible slide goes first —
            // but only while attempts remain (see `wants_promotion`).
            Some(SlotState::Failed {
                disposition: FailureDisposition::CapLimited,
                retries,
                ..
            }) => wants_promotion(*retries),
            Some(
                SlotState::Fetching { .. }
                | SlotState::Decoding { .. }
                | SlotState::Ready { .. }
                | SlotState::Failed { .. }
                | SlotState::BudgetSkipped { .. },
            ) => false,
        };
        if current_needs_work {
            let mut j = 0;
            while j < open.slots.len() {
                if open.slots[j].file_id == cid {
                    j += 1;
                    continue;
                }
                // Only in-flight fetches preempt: a running neighbour decode
                // keeps its attempt and paints on completion, and the serial
                // admission guard below defers the new fetch until it
                // answers. Every other state keeps its place, written out so
                // a new state cannot silently join either.
                let carried = match open.slots[j].state {
                    SlotState::Fetching { retries, cap, .. } => Some((retries, cap)),
                    SlotState::Decoding { .. }
                    | SlotState::Backoff { .. }
                    | SlotState::Ready { .. }
                    | SlotState::BudgetSkipped { .. }
                    | SlotState::Failed { .. } => None,
                };
                if let Some((retries, cap)) = carried {
                    let slot = &mut open.slots[j];
                    cancel_slot_if_in_flight(slot, &mut open.next_attempt, fx);
                    slot.state = SlotState::Backoff {
                        retries,
                        due: now,
                        last_error: "waiting for current image".into(),
                        cap,
                    };
                }
                j += 1;
            }
        }
    }

    evict_to_fit(open, current_image_id, 0, fx);

    // Serial admission: one request per step, current slide first — after a swipe the
    // visible pixels matter, not the window order. Neighbours wait while anything flies
    // or the current slide is backing off (single path, no second re-request channel).
    if open.slots.iter().any(|s| s.state.is_in_flight()) {
        return;
    }
    let current_backing_off = current_image_id.is_some_and(|cid| {
        open.slots
            .iter()
            .any(|s| s.file_id == cid && matches!(s.state, SlotState::Backoff { .. }))
    });
    // Admission order is current, then the window after it in window order, then
    // the window before it. The window itself is travel-ordered
    // (`[behind, current, ahead, ahead + 1]`), so this admits the two
    // travel-ahead slides before the behind one — matching the official
    // forward-heavy preload in both travel directions.
    let mut order = Vec::with_capacity(win.len());
    if let Some(cid) = current_image_id {
        order.push(cid);
        if let Some(pos) = win.iter().position(|&id| id == cid) {
            order.extend(win[pos + 1..].iter().copied());
            order.extend(win[..pos].iter().copied());
        }
    } else {
        order.extend(win.iter().copied());
    }

    for &fid in &order {
        let is_current = Some(fid) == current_image_id;
        if !is_current && current_backing_off {
            break;
        }
        let Some(item) = open.items.iter().find(|it| it.id == fid) else {
            continue;
        };
        // A current slide refused under a reduced cap retries now at the full
        // cap, keeping its consumed attempts: resetting to zero here would let
        // a stale estimate plus saturation loop forever without ever failing.
        // With no attempts left the refusal stands for manual Retry instead.
        // As a non-current slide the failure stands (admission skips `Failed`),
        // so no event re-fetches it in place.
        let mut promoted_retries: Option<u8> = None;
        if is_current
            && let Some(pos) = open.slots.iter().position(|s| {
                s.file_id == fid
                    && matches!(
                        s.state,
                        SlotState::Failed {
                            disposition: FailureDisposition::CapLimited,
                            ..
                        }
                    )
            })
            && let SlotState::Failed { retries, .. } = open.slots[pos].state
            && wants_promotion(retries)
        {
            open.slots.swap_remove(pos);
            promoted_retries = Some(retries);
        }
        let promoted = promoted_retries.is_some();
        // Decide by file identity, not by slot index: `evict_to_fit` below may
        // `swap_remove` earlier slots, so a saved index would point at the wrong
        // slot (or past the end) by the time the new state is written.
        let estimate = estimate_bytes(item);
        // Admission reservation is the estimate only when dims are known; an
        // unknown-dimension slide reserves nothing at fetch time and is
        // bounded at decode instead (`slots::admission_bytes`).
        let admission = admission_bytes(item);
        let (retries, intent, known_bytes) = match open.slots.iter().find(|s| s.file_id == fid) {
            None => (
                promoted_retries.unwrap_or(0),
                if promoted {
                    CapSource::Promoted
                } else {
                    CapSource::for_estimate(estimate)
                },
                admission,
            ),
            Some(slot) => match &slot.state {
                SlotState::Backoff { retries, due, cap, .. } if now >= *due => (*retries, *cap, admission),
                SlotState::BudgetSkipped { known_bytes }
                    if open.reserved_bytes() + *known_bytes <= VIEWER_CACHE_BYTES =>
                {
                    (0, CapSource::for_estimate(*known_bytes), *known_bytes)
                }
                SlotState::Fetching { .. }
                | SlotState::Decoding { .. }
                | SlotState::Backoff { .. }
                | SlotState::Ready { .. }
                | SlotState::BudgetSkipped { .. }
                | SlotState::Failed { .. } => continue,
            },
        };

        // The current slide reserves for the cap class it will issue; a
        // neighbour reserves its admission figure (the fit check below
        // bounds it), whatever class it carries. Only a promoted attempt
        // reserves the full cap up front; a fresh full-cap attempt reserves
        // its admission figure (nothing, for unknown dimensions).
        let need = match intent {
            CapSource::Promoted => MAX_SINGLE_IMAGE_BYTES,
            CapSource::Estimate | CapSource::Full => known_bytes,
        };
        if is_current {
            evict_to_fit(open, Some(fid), need, fx);
        } else if open.reserved_bytes() + known_bytes > VIEWER_CACHE_BYTES
            || open.reserved_bytes() >= VIEWER_CACHE_BYTES
        {
            continue;
        }

        let (max_bytes, issued) = match open.source {
            Source::Fixture => decode_cap(open, fid, intent, fx),
            Source::Engine => (0, intent), // No decode yet; the fetch carries the intent.
        };
        let reservation = match open.source {
            Source::Fixture => max_bytes,
            Source::Engine if is_current => need,
            Source::Engine => known_bytes,
        };
        let attempt = open.alloc_attempt();
        let new_state = match open.source {
            Source::Engine => {
                fx.push(ViewerEffect::FetchFullFile { file_id: fid, attempt });
                SlotState::Fetching {
                    attempt,
                    retries,
                    reserved_bytes: reservation,
                    progress: DownloadProgress::Preparing,
                    cap: intent,
                }
            }
            Source::Fixture => {
                fx.push(ViewerEffect::DecodeFull {
                    file_id: fid,
                    attempt,
                    max_bytes,
                    source: FullSource::Synthetic { seed: fid as u64 },
                });
                SlotState::Decoding {
                    attempt,
                    retries,
                    reserved_bytes: reservation,
                    cap: issued,
                }
            }
        };
        // Look the slot up again by file id: eviction above may have moved it
        // (`evict_to_fit` keeps `fid` itself, so it is always found).
        match open.slots.iter_mut().find(|s| s.file_id == fid) {
            Some(slot) => slot.state = new_state,
            None => open.slots.push(SlotEntry {
                file_id: fid,
                pixels: Pixels::new(),
                state: new_state,
            }),
        }
        break;
    }
}

/// Cancels everything in flight: fetch attempts are superseded (their late answers
/// carry a dead attempt), and one fresh decode generation drops queued stale decodes.
pub(crate) fn cancel_all_in_flight(open: &mut OpenViewer, fx: &mut Vec<ViewerEffect>) {
    let mut decoding_cancelled = false;
    for slot in &open.slots {
        match &slot.state {
            SlotState::Fetching { attempt, .. } => {
                fx.push(ViewerEffect::CancelFullFile {
                    file_id: slot.file_id,
                    attempt: *attempt,
                });
            }
            SlotState::Decoding { .. } => decoding_cancelled = true,
            SlotState::Backoff { .. }
            | SlotState::Ready { .. }
            | SlotState::BudgetSkipped { .. }
            | SlotState::Failed { .. } => {}
        }
    }
    if decoding_cancelled {
        fx.push(ViewerEffect::DecodeGeneration(open.alloc_attempt()));
    }
    open.slots.clear();
}

fn cancel_slot_if_in_flight(slot: &SlotEntry, next_attempt: &mut u64, fx: &mut Vec<ViewerEffect>) {
    match &slot.state {
        SlotState::Fetching { attempt, .. } => {
            fx.push(ViewerEffect::CancelFullFile {
                file_id: slot.file_id,
                attempt: *attempt,
            });
        }
        SlotState::Decoding { .. } => {
            let generation = *next_attempt;
            *next_attempt += 1;
            fx.push(ViewerEffect::DecodeGeneration(generation));
        }
        SlotState::Backoff { .. }
        | SlotState::Ready { .. }
        | SlotState::BudgetSkipped { .. }
        | SlotState::Failed { .. } => {}
    }
}
