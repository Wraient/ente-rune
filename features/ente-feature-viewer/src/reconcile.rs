//! Prefetch window and budget admission for the open viewer.
//!
//! One rule shapes everything here: the engine serves a single full-size download at a
//! time per viewer (`crates/ente-sync` keeps only the latest pending full-file job), so
//! admission is serial — at most one fetch or decode in flight, current slide first.
//! A second code path that re-requests would churn the engine queue (checklist #10).

use rune::Pixels;

use crate::machine::ViewerEffect;
use crate::open::{OpenViewer, ViewerProgress};
use crate::slots::DownloadProgress;
use crate::slots::{
    FailureDisposition, FullSource, MAX_SINGLE_IMAGE_BYTES, SlotEntry, SlotEvent, SlotState, SlotStep,
    VIEWER_CACHE_BYTES, estimate_bytes, step_slot,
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
    let outcome = step_slot(&mut open.slots[pos], now, &mut open.next_attempt, event);
    match outcome {
        SlotStep::NoChange => {}
        SlotStep::Rebuild => {
            if file_id == open.current_item().id {
                fx.push(ViewerEffect::Rebuild);
            }
        }
        SlotStep::StartDecode {
            attempt,
            source,
            delta_reserved,
        } => {
            apply_delta(open, delta_reserved);
            let max_bytes = decode_cap(open, file_id, fx);
            fx.push(ViewerEffect::DecodeFull {
                file_id,
                attempt,
                max_bytes,
                source,
            });
            // Record the issuance cap on the slot: a later `TooLarge` refusal is
            // terminal only if it was issued at the full cap, retryable otherwise.
            if let Some(slot) = open.slots.iter_mut().find(|s| s.file_id == file_id)
                && let SlotState::Decoding {
                    full_cap,
                    reserved_bytes,
                    ..
                } = &mut slot.state
            {
                *full_cap = max_bytes == MAX_SINGLE_IMAGE_BYTES;
                open.reserved_bytes = open.reserved_bytes - *reserved_bytes + max_bytes;
                *reserved_bytes = max_bytes;
                open.peak_bytes = open.peak_bytes.max(open.reserved_bytes);
            }
            if file_id == open.current_item().id {
                fx.push(ViewerEffect::Rebuild);
            }
        }
        SlotStep::BudgetDelta {
            delta_reserved,
            rebuild,
        } => {
            apply_delta(open, delta_reserved);
            reconcile_and_admit(open, now, fx);
            if rebuild && file_id == open.current_item().id {
                fx.push(ViewerEffect::Rebuild);
            }
        }
        SlotStep::DecodedReady { delta_reserved, image } => {
            apply_delta(open, delta_reserved);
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

/// Places a freshly decoded image: while over budget, evicts non-current slots
/// farthest from the current slide first. The reservation covered an estimate, but
/// the decoded bytes are real and can be larger (known dimensions can be stale;
/// unknown dimensions reserve 128 MiB), so admission-time estimates alone cannot bound the
/// total. The current slide always paints (its bytes are why the viewer is open; a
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
            && let Some(slot) = open.slots.iter_mut().find(|s| s.file_id == file_id)
        {
            let held = slot.state.reserved_bytes();
            open.reserved_bytes -= held;
            slot.pixels = Pixels::new();
            slot.state = SlotState::BudgetSkipped { known_bytes: actual };
            return;
        }
    }
    while open.reserved_bytes > VIEWER_CACHE_BYTES {
        let farthest = open
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.file_id != file_id && s.file_id != current_id && s.state.reserved_bytes() > 0)
            .map(|(i, s)| {
                let pos = win.iter().position(|&id| id == s.file_id).unwrap_or(usize::MAX);
                (pos.abs_diff(current_pos), i)
            })
            .max_by_key(|&(distance, _)| distance);
        let Some((_, idx)) = farthest else {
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
            open.reserved_bytes -= bytes;
            open.slots[idx].pixels = Pixels::new();
            open.slots[idx].state = SlotState::BudgetSkipped { known_bytes: bytes };
        } else {
            let removed = open.slots.swap_remove(idx);
            open.reserved_bytes -= removed.state.reserved_bytes();
            cancel_slot_if_in_flight(&removed.state, &mut open.next_attempt, fx);
        }
    }
    if open.reserved_bytes > VIEWER_CACHE_BYTES && file_id != current_id {
        if let Some(slot) = open.slots.iter_mut().find(|s| s.file_id == file_id) {
            // The handle may already hold painted pixels (Ready) or nothing yet
            // (Decoding): either way the parked slot must hold zero pixel bytes.
            let bytes = slot.state.reserved_bytes();
            open.reserved_bytes -= bytes;
            slot.pixels = Pixels::new();
            slot.state = SlotState::BudgetSkipped { known_bytes: bytes };
        }
    } else if let Some(slot) = open.slots.iter().find(|s| s.file_id == file_id) {
        open.peak_bytes = open.peak_bytes.max(open.reserved_bytes);
        fx.push(ViewerEffect::PaintFull {
            pixels: slot.pixels.clone(),
            image,
        });
    }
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

fn apply_delta(open: &mut OpenViewer, delta: isize) {
    if delta >= 0 {
        open.reserved_bytes = open.reserved_bytes.saturating_add(delta as usize);
        open.peak_bytes = open.peak_bytes.max(open.reserved_bytes);
    } else {
        open.reserved_bytes = open.reserved_bytes.saturating_sub(delta.unsigned_abs());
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
            open.reserved_bytes -= removed.state.reserved_bytes();
            cancel_slot_if_in_flight(&removed.state, &mut open.next_attempt, fx);
        }
    }
}

/// Evicts reserved bytes held by non-`keep` slots until `needed` fits.
fn evict_to_fit(open: &mut OpenViewer, keep: Option<i64>, needed: usize, fx: &mut Vec<ViewerEffect>) {
    while open.reserved_bytes + needed > VIEWER_CACHE_BYTES {
        let Some(pos) = open
            .slots
            .iter()
            .rposition(|s| Some(s.file_id) != keep && s.state.reserved_bytes() > 0)
        else {
            break;
        };
        if let SlotState::Ready { bytes, .. } = open.slots[pos].state {
            open.reserved_bytes -= bytes;
            open.slots[pos].pixels = Pixels::new();
            open.slots[pos].state = SlotState::BudgetSkipped { known_bytes: bytes };
        } else {
            let removed = open.slots.swap_remove(pos);
            open.reserved_bytes -= removed.state.reserved_bytes();
            cancel_slot_if_in_flight(&removed.state, &mut open.next_attempt, fx);
        }
    }
}

/// Decode allocation cap for one file: the current slide always gets the full
/// per-image budget (eviction makes room for it); a neighbour must fit in the bytes
/// left after every other retained reservation, so a stale underestimate in its
/// metadata cannot allocate past the admitted budget. PR-2 refuses images larger
/// than `max_bytes` (`TooLarge`) instead of downsampling: a neighbour refused
/// under its reduced cap fails `CapLimited` and retries at the full cap when it
/// becomes current; only a refusal issued at the full cap is terminal.
pub(crate) fn decode_cap(open: &mut OpenViewer, file_id: i64, fx: &mut Vec<ViewerEffect>) -> usize {
    let current = open.current_item();
    let own_bytes = open
        .slots
        .iter()
        .find(|s| s.file_id == file_id)
        .map_or(0, |s| s.state.reserved_bytes());
    if current.id == file_id && current.kind == FileKind::Image {
        evict_to_fit(
            open,
            Some(file_id),
            MAX_SINGLE_IMAGE_BYTES.saturating_sub(own_bytes),
            fx,
        );
        return MAX_SINGLE_IMAGE_BYTES;
    }
    MAX_SINGLE_IMAGE_BYTES.min(VIEWER_CACHE_BYTES.saturating_sub(open.reserved_bytes - own_bytes))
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
            open.reserved_bytes -= removed.state.reserved_bytes();
            cancel_slot_if_in_flight(&removed.state, &mut open.next_attempt, fx);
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
            // selected, like a due backoff: the visible slide goes first.
            Some(SlotState::Failed {
                disposition: FailureDisposition::CapLimited,
                ..
            }) => true,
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
                if open.slots[j].file_id != cid && open.slots[j].state.is_in_flight() {
                    let slot = &mut open.slots[j];
                    let retries = match slot.state {
                        SlotState::Fetching { retries, .. } | SlotState::Decoding { retries, .. } => retries,
                        SlotState::Backoff { .. }
                        | SlotState::Ready { .. }
                        | SlotState::BudgetSkipped { .. }
                        | SlotState::Failed { .. } => unreachable!(),
                    };
                    open.reserved_bytes -= slot.state.reserved_bytes();
                    cancel_slot_if_in_flight(&slot.state, &mut open.next_attempt, fx);
                    slot.state = SlotState::Backoff {
                        retries,
                        due: now,
                        last_error: "waiting for current image".into(),
                    };
                    j += 1;
                } else {
                    j += 1;
                }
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
    // Admission order is current, next, then previous: forward bias matches the
    // official forward-heavy preload, while the window itself stays symmetric.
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
        // A current slide refused under a reduced neighbour cap retries now at
        // the full cap: a photo that fits the per-image budget must never show a
        // terminal error on its own slide. As a non-current slide the failure
        // stands (admission skips `Failed`), so no event re-fetches it in place.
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
        {
            open.slots.swap_remove(pos);
        }
        // Decide by file identity, not by slot index: `evict_to_fit` below may
        // `swap_remove` earlier slots, so a saved index would point at the wrong
        // slot (or past the end) by the time the new state is written.
        let (retries, known_bytes) = match open.slots.iter().find(|s| s.file_id == fid) {
            None => (0u8, estimate_bytes(item)),
            Some(slot) => match &slot.state {
                SlotState::Backoff { retries, due, .. } if now >= *due => (*retries, estimate_bytes(item)),
                SlotState::BudgetSkipped { known_bytes }
                    if open.reserved_bytes + *known_bytes <= VIEWER_CACHE_BYTES =>
                {
                    (0, *known_bytes)
                }
                SlotState::Fetching { .. }
                | SlotState::Decoding { .. }
                | SlotState::Backoff { .. }
                | SlotState::Ready { .. }
                | SlotState::BudgetSkipped { .. }
                | SlotState::Failed { .. } => continue,
            },
        };

        if is_current {
            evict_to_fit(open, Some(fid), known_bytes, fx);
        } else if open.reserved_bytes + known_bytes > VIEWER_CACHE_BYTES {
            continue;
        }

        let max_bytes = match open.source {
            Source::Fixture => decode_cap(open, fid, fx),
            Source::Engine => 0, // No decode yet; fetch reserves the metadata estimate.
        };
        let reservation = match open.source {
            Source::Fixture => max_bytes,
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
                    progress: crate::slots::DownloadProgress::Preparing,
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
                    full_cap: max_bytes == MAX_SINGLE_IMAGE_BYTES,
                }
            }
        };
        open.reserved_bytes += reservation;
        open.peak_bytes = open.peak_bytes.max(open.reserved_bytes);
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
                fx.push(ViewerEffect::CancelFullFile { attempt: *attempt });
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
    open.reserved_bytes = 0;
}

/// Progress mapping for `download-progress.ts:4-16`: `loaded >= total` (positive)
/// means the bytes are complete and decryption runs; zero bytes with a known total
/// still shows preparing, and an unknown total stays indeterminate until bytes arrive.
pub(crate) fn progress_view(progress: DownloadProgress) -> ViewerProgress {
    match progress {
        DownloadProgress::Preparing => ViewerProgress::Preparing,
        DownloadProgress::Decrypting => ViewerProgress::Decrypting,
        DownloadProgress::Downloading { loaded, total } => match total {
            Some(total) if total > 0 && loaded >= total => ViewerProgress::Decrypting,
            Some(total) if total > 0 && loaded > 0 => ViewerProgress::Downloading {
                loaded,
                total: Some(total),
                percentage: Some((loaded.saturating_mul(100) / total).min(99) as u8),
            },
            None if loaded > 0 => ViewerProgress::Downloading {
                loaded,
                total: None,
                percentage: None,
            },
            // Zero bytes, or a zero/unknown total with no bytes yet: still preparing.
            _ => ViewerProgress::Preparing,
        },
    }
}

fn cancel_slot_if_in_flight(state: &SlotState, next_attempt: &mut u64, fx: &mut Vec<ViewerEffect>) {
    match state {
        SlotState::Fetching { attempt, .. } => {
            fx.push(ViewerEffect::CancelFullFile { attempt: *attempt });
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
