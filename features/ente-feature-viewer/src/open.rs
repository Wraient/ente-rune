//! The open viewer session: position, overlays, zoom, viewport, and prefetch window.
//!
//! Split from `machine` (file-size cap): the session type and its read helpers live
//! here; the `step` transition stays in `machine`.

use crate::machine::{ViewerEffect, ViewerState};
use crate::reconcile;
use crate::slots::FailureDisposition;
use crate::view::ViewerView;
use crate::viewport::{fit_scale, pan_area};
use crate::{
    ControlsState, ExifSummary, FULLSCREEN_AUTO_HIDE_SECS, FileKind, MAX_SLOTS, SlotEntry, SlotState, Source,
    ViewerItem, Viewport, ZoomState,
};

/// Modal overlay gate. `Shortcuts` blocks viewer keys; `Info` still lets `Alt`+arrows
/// navigate (`shouldIgnoreKeyboardEvent` in `FileViewer.tsx:1243-1300`);
/// `MoreMenu` is the `⋯` ContextMenu (`FileViewer.tsx:1854-1925`): while open,
/// viewer keys are swallowed like the Shortcuts dialog and picks route through
/// the menu's own events below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayState {
    None,
    /// Floating Info/EXIF drawer (`FileInfo.tsx:648`: `maxWidth 425px`).
    Info,
    /// Keyboard shortcuts modal (the `Shortcuts` rows, `FileViewer.tsx:1968-2047`).
    Shortcuts,
    /// The `⋯` more menu: Go fullscreen/Exit fullscreen, divider, Shortcuts.
    MoreMenu,
}

/// The single armed timer: none, or one deadline plus the attempt that scheduled it.
/// `Wake` carries its attempt; a wake for any other attempt is stale and ignored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WakeTracker {
    Unarmed,
    Armed { deadline: f64, timer: u64 },
}

/// Direction of travel for the directional prefetch window. PhotoSwipe's
/// `preload: [1, 2]` (`photoswipe-core.ts` leaves it unset at 82415ed, so the
/// 5.4.4 default applies) loads two slides in the travel direction and one
/// behind; the initial direction is forward, matching PhotoSwipe's
/// no-difference load.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TravelDir {
    #[default]
    Forward,
    Backward,
}

/// What the view paints over the current slide while it loads
/// (`download-progress.ts:4-16`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewerProgress {
    Preparing,
    Downloading {
        loaded: u64,
        total: Option<u64>,
        percentage: Option<u8>,
    },
    Decrypting,
    Failed {
        message: String,
        retryable: bool,
    },
}

/// The open session: position, overlays, zoom, viewport, and the prefetch window.
#[derive(Debug)]
/// All mutation runs inside `step` (plus `reconcile`, its in-crate helper): the
/// fields stay `pub(crate)` so no outside caller can clear `items` or move
/// `index` out from under the `index < items.len()` invariant the state documents.
pub struct OpenViewer {
    pub(crate) source: Source,
    pub(crate) items: Vec<ViewerItem>,
    pub(crate) index: usize,
    pub(crate) opener_index: usize,
    /// File the session opened on: reorders remap `opener_index` through this id so
    /// `Closed` restores the opener's tile, not its stale position.
    pub(crate) opener_id: i64,
    pub(crate) controls: ControlsState,
    pub(crate) overlay: OverlayState,
    pub(crate) zoom: ZoomState,
    pub(crate) viewport: Viewport,
    pub(crate) slots: Vec<SlotEntry>,
    pub(crate) next_attempt: u64,
    pub(crate) wake: WakeTracker,
    /// Last navigation direction. `Next` sets `Forward`, `Prev` sets `Backward`;
    /// only an actual move changes it, so a clamped press at a short-list end
    /// keeps the window PhotoSwipe would keep (no slide change, no reload).
    pub(crate) direction: TravelDir,
}

impl OpenViewer {
    pub fn zoom(&self) -> ZoomState {
        self.zoom
    }
    pub fn controls(&self) -> ControlsState {
        self.controls
    }

    pub fn current_item(&self) -> &ViewerItem {
        &self.items[self.index]
    }

    pub fn current_slot(&self) -> Option<&SlotEntry> {
        let id = self.current_item().id;
        self.slots.iter().find(|s| s.file_id == id)
    }

    /// The live fetch attempt the slots hold for `file_id`, if its slot is
    /// `Fetching`. The host prefetches window neighbours under this attempt and
    /// accepts engine answers only for it, so a superseded admission's answer
    /// stays silent.
    pub fn fetching_attempt(&self, file_id: i64) -> Option<u64> {
        self.slots.iter().find_map(|slot| match &slot.state {
            SlotState::Fetching { attempt, .. } if slot.file_id == file_id => Some(*attempt),
            _ => None,
        })
    }

    /// The live decode attempt the slots hold for `file_id`, if its slot is
    /// `Decoding`. Arriving on a decoding neighbour adopts its held delivery
    /// under this attempt instead of downloading the same bytes again.
    pub fn decoding_attempt(&self, file_id: i64) -> Option<u64> {
        self.slots.iter().find_map(|slot| match &slot.state {
            SlotState::Decoding { attempt, .. } if slot.file_id == file_id => Some(*attempt),
            _ => None,
        })
    }

    /// Whether the slots hold decoded pixels for `file_id`. Arriving on a
    /// ready neighbour adopts its held delivery instead of refetching.
    pub fn is_ready(&self, file_id: i64) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.file_id == file_id && matches!(slot.state, SlotState::Ready { .. }))
    }

    /// Currently reserved decoded bytes, summed from the live slot states on
    /// demand — never a running total, so the books cannot drift from the
    /// states they account.
    pub(crate) fn reserved_bytes(&self) -> usize {
        self.slots.iter().map(|s| s.state.reserved_bytes()).sum()
    }

    /// Ordered directional prefetch window `[behind, current, ahead, ahead + 1]`
    /// of still images in travel order: the current slide, two ahead in the
    /// travel direction, one behind — PhotoSwipe's `preload: [1, 2]`
    /// (`photoswipe-core.ts` leaves it unset at 82415ed, so the 5.4.4 default
    /// in `web/packages/gallery/package.json:21` applies; `getLoopedIndex`
    /// wraps the ends exactly like the navigation below). Neighbours wrap
    /// around the list ends and look past videos and live photos (PLAN D8);
    /// short lists wrap and dedupe instead of staying empty. The order doubles
    /// as the admission and eviction order: `reconcile` admits current first,
    /// then the window after it, then the window before it, and equidistant
    /// eviction drops the earlier (behind-side) entry first.
    pub fn window_ids(&self) -> Vec<i64> {
        let mut ids = Vec::with_capacity(MAX_SLOTS);
        let (back, fore) = match self.direction {
            TravelDir::Forward => (-1, 1),
            TravelDir::Backward => (1, -1),
        };
        if let Some(behind) = self.neighbour_n(back, 1) {
            ids.push(behind);
        }
        if let Some(current) = self.items.get(self.index)
            && current.kind == FileKind::Image
            && !ids.contains(&current.id)
        {
            ids.push(current.id);
        }
        for n in 1..=2 {
            if let Some(ahead) = self.neighbour_n(fore, n)
                && !ids.contains(&ahead)
            {
                ids.push(ahead);
            }
        }
        ids
    }

    /// The `n`th still image `n` image-steps away in direction `dir` (`-1`
    /// behind, `+1` ahead), wrapping around the list ends and looking past
    /// non-images and the current slide. `None` on lists with no other still
    /// image, or when the walk circles back to the current slide first (short
    /// lists and heavy video mixes: the caller dedupes what this returns).
    fn neighbour_n(&self, dir: isize, n: usize) -> Option<i64> {
        if self.items.len() < 2 || n == 0 {
            return None;
        }
        let len = self.items.len() as isize;
        let mut idx = self.index as isize;
        let mut found = 0;
        for _ in 0..len {
            idx = (idx + dir).rem_euclid(len);
            if idx as usize == self.index {
                return None;
            }
            if self.items[idx as usize].kind == FileKind::Image {
                found += 1;
                if found == n {
                    return Some(self.items[idx as usize].id);
                }
            }
        }
        None
    }

    pub fn current_image_dims(&self) -> Option<(u32, u32)> {
        if self.current_item().kind != FileKind::Image {
            return None;
        }
        match self.current_slot().map(|s| &s.state) {
            Some(SlotState::Ready { width, height, .. }) => Some((*width, *height)),
            _ => None,
        }
    }

    pub fn current_exif(&self) -> Option<&ExifSummary> {
        match self.current_slot().map(|s| &s.state) {
            Some(SlotState::Ready { exif, .. }) => exif.as_ref(),
            _ => None,
        }
    }

    pub fn current_progress(&self) -> Option<ViewerProgress> {
        if self.current_item().kind != FileKind::Image {
            return None;
        }
        match self.current_slot().map(|s| &s.state) {
            None | Some(SlotState::BudgetSkipped { .. } | SlotState::Backoff { .. }) => Some(ViewerProgress::Preparing),
            Some(SlotState::Fetching { progress, .. }) => Some(crate::slots::progress_view(*progress)),
            Some(SlotState::Decoding { .. }) => Some(ViewerProgress::Decrypting),
            Some(SlotState::Failed {
                message, disposition, ..
            }) => Some(ViewerProgress::Failed {
                message: message.clone(),
                retryable: matches!(
                    *disposition,
                    FailureDisposition::Retryable | FailureDisposition::CapLimited
                ),
            }),
            Some(SlotState::Ready { .. }) => None,
        }
    }

    pub fn is_zoomable(&self) -> bool {
        // Same geometry gate as `step_zoom`: an image is zoomable only if it can
        // actually scale inside the padded pan area, so a short window whose
        // padding eats all usable height reports unavailable instead of arming a
        // zoom the execution path would reject.
        let Some((img_w, img_h)) = self.current_image_dims() else {
            return false;
        };
        let (pan_w, pan_h) = pan_area(self.viewport, self.controls.is_fullscreen());
        fit_scale(img_w, img_h, pan_w, pan_h) > 0.0
    }

    pub fn is_settled(&self) -> bool {
        !self.slots.iter().any(|s| s.state.is_in_flight()) && self.next_wake().is_none()
    }

    pub fn next_wake(&self) -> Option<f64> {
        // Only actionable dues arm the timer, mirroring `reconcile_and_admit`'s
        // gates. The current slide's retry counts while the serial lane is free
        // or holds a preemptible fetch: at its due the Wake cancels that fetch
        // and admits the visible slide, so dropping that due would strand the
        // retry behind unrelated work. A retained neighbour decode is
        // non-cancelable, and the serial guard defers the new fetch until it
        // answers — arming the current retry behind it re-arms every Wake into
        // a busy loop, so that due stays silent and the decode's completion
        // re-runs admission instead. Neighbours count only with nothing in
        // flight, a non-backing-off current, and room left in the budget;
        // otherwise an unactionable due would arm a wake that fires at once,
        // starving the fullscreen hide or looping on re-arm.
        let current_id = self.current_item().id;
        let current_backs_off = self
            .current_slot()
            .is_some_and(|s| matches!(s.state, SlotState::Backoff { .. }));
        let flying = self.slots.iter().any(|s| s.state.is_in_flight());
        let actionable: Option<f64> = self
            .slots
            .iter()
            .filter_map(|s| match s.state {
                SlotState::Backoff { due, .. } => Some((s.file_id, due)),
                _ => None,
            })
            .filter(|(id, _)| {
                // The current slide's retry preempts an in-flight fetch
                // (eviction makes room for it), but a live decode is retained,
                // not cancelled: the serial guard defers the fetch until the
                // decode answers, so the retry counts only with no decode in
                // flight. Arming it behind a decode would re-arm its past due
                // on every Wake — a busy timer loop on the UI thread.
                if *id == current_id {
                    return !self.slots.iter().any(|s| matches!(s.state, SlotState::Decoding { .. }));
                }
                if flying || current_backs_off {
                    return false;
                }
                // A neighbour that does not fit stays parked until budget frees
                // (which re-emits); arming its due would fire at once for nothing.
                let Some(item) = self.items.iter().find(|it| it.id == *id) else {
                    return false;
                };
                self.reserved_bytes() + crate::slots::admission_bytes(item) <= crate::slots::VIEWER_CACHE_BYTES
            })
            .map(|(_, due)| due)
            .reduce(f64::min);
        // The fullscreen hide counts only with no menu open: suppressing it in
        // the Wake arm above must also keep it out of the arming, or the past
        // hide due would re-arm a wake that fires at once for nothing on every
        // pass. Closing the menu re-arms the still-pending hide at once.
        let hide = if matches!(self.overlay, OverlayState::MoreMenu) {
            None
        } else {
            self.controls.hide_deadline()
        };
        match (actionable, hide) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    pub(crate) fn alloc_attempt(&mut self) -> u64 {
        let attempt = self.next_attempt;
        self.next_attempt += 1;
        attempt
    }
}

impl ViewerState {
    /// The one ticket counter every fetch, decode and timer attempt is minted
    /// from, preserved across close/open. The host lends it to the source
    /// machine per step, so every ticket shares one strictly increasing space.
    pub fn ticket_counter(&mut self) -> &mut u64 {
        match self {
            ViewerState::Closed { next_attempt } => next_attempt,
            ViewerState::Open(open) => &mut open.next_attempt,
        }
    }
}

impl ViewerView {
    /// Mutable state access for the host's per-step ticket-counter loan (see
    /// [`ViewerState::ticket_counter`]); dispatch remains the only mutation
    /// path for transitions themselves.
    pub fn state_mut(&mut self) -> &mut ViewerState {
        &mut self.state
    }
}

/// Starts (or replaces) the open session. An empty item list closes the open
/// session through the single close path instead, so cleanup emits each effect
/// once; on a closed viewer it is a no-op that keeps the attempt counter.
pub(crate) fn open_session(
    state: &mut ViewerState,
    now: f64,
    source: Source,
    items: Vec<ViewerItem>,
    index: usize,
    viewport: Viewport,
    fullscreen: bool,
) -> Vec<ViewerEffect> {
    let mut fx = Vec::new();
    if items.is_empty() {
        // Check before replacement cleanup: `close_session` owns the fullscreen exit
        // and the cancels, so this path emits each once; on a closed viewer it is a
        // no-op that keeps the attempt counter.
        if matches!(state, ViewerState::Open(_)) {
            close_session(state, &mut fx);
        }
        return fx;
    }
    let next_attempt = match state {
        ViewerState::Closed { next_attempt } => *next_attempt,
        ViewerState::Open(open) => {
            // The replacement session, not the old one, decides: exiting only when
            // the new session is windowed. A fullscreen-to-fullscreen replace keeps
            // the window (already fullscreen behind us or staying there) instead of
            // flashing it out while the new session expects fullscreen.
            if open.controls.is_fullscreen() && !fullscreen {
                fx.push(ViewerEffect::SetFullscreen(false));
            }
            reconcile::cancel_all_in_flight(open, &mut fx);
            // The old session's armed deadline dies with it; the new session
            // arms its own below.
            if let WakeTracker::Armed { timer, .. } = open.wake {
                fx.push(ViewerEffect::CancelWake { timer });
            }
            open.next_attempt
        }
    };
    let idx = index.min(items.len() - 1);
    let opener_id = items[idx].id;
    let mut open = Box::new(OpenViewer {
        source,
        items,
        index: idx,
        opener_index: idx,
        opener_id,
        controls: if fullscreen {
            // Already fullscreen: hide on the usual timer, but emit no toggle.
            ControlsState::FullscreenVisible {
                hide_at: now + FULLSCREEN_AUTO_HIDE_SECS,
            }
        } else {
            ControlsState::WindowedVisible
        },
        overlay: OverlayState::None,
        zoom: ZoomState::Fit,
        viewport,
        slots: Vec::new(),
        next_attempt,
        wake: WakeTracker::Unarmed,
        direction: TravelDir::Forward,
    });
    reconcile::trim_thumbs_to_window(&mut open);
    reconcile::reconcile_and_admit(&mut open, now, &mut fx);
    emit_timer(&mut open, now, &mut fx);
    fx.push(ViewerEffect::Rebuild);
    *state = ViewerState::Open(open);
    fx
}

/// Closes the open session, returning the gallery position for the restore.
/// Already closed: keep the counter, so a later session never reuses an attempt
/// number an earlier session already spent (late answers would match it).
pub(crate) fn close_session(state: &mut ViewerState, fx: &mut Vec<ViewerEffect>) {
    if matches!(state, ViewerState::Closed { .. }) {
        return;
    }
    let ViewerState::Open(mut open) = std::mem::replace(state, ViewerState::Closed { next_attempt: 1 }) else {
        return;
    };
    reconcile::cancel_all_in_flight(&mut open, fx);
    // The session is gone, so its armed deadline dies with it: PR-2 drops the
    // pending timer instead of firing one last stale wake into a closed viewer.
    if let WakeTracker::Armed { timer, .. } = open.wake {
        fx.push(ViewerEffect::CancelWake { timer });
    }
    if open.controls.is_fullscreen() {
        fx.push(ViewerEffect::SetFullscreen(false));
    }
    let item = open.current_item();
    fx.push(ViewerEffect::Closed {
        index: open.index,
        file_id: item.id,
        opener_index: open.opener_index,
    });
    fx.push(ViewerEffect::Rebuild);
    *state = ViewerState::Closed {
        next_attempt: open.next_attempt,
    };
}
/// One armed deadline at most: the earliest actionable backoff due or the fullscreen
/// auto-hide (`OpenViewer::next_wake`). An unchanged armed deadline keeps its id
/// across other events, so a `Wake` that arrives after a resize or a control change
/// still matches. Any changed deadline arms a fresh id — including a past one, which
/// fires at once. Looping is impossible: `next_wake` only ever names actionable dues,
/// so a fired past wake either admits its due (progress) or finds an empty next wake
/// (silence); the `Some(due) == armed` arm keeps a repeated fire from minting ids.
/// Leaving an armed state with nothing left emits `CancelWake`: PR-2 holds exactly
/// one pending timer, replaces it on every new `WakeAt`, and drops it on `CancelWake`.
pub(crate) fn emit_timer(open: &mut OpenViewer, _now: f64, fx: &mut Vec<ViewerEffect>) {
    let armed = match open.wake {
        WakeTracker::Armed { deadline, .. } => Some(deadline),
        WakeTracker::Unarmed => None,
    };
    match open.next_wake() {
        None => {
            // Leaving an armed state with nothing left: PR-2 drops its pending
            // timer. Landing here through a consumed wake cancels an already-fired
            // id, a specified no-op; any other path orphans a live callback that
            // must die for idle to stay zero work.
            if let WakeTracker::Armed { timer, .. } = open.wake {
                fx.push(ViewerEffect::CancelWake { timer });
            }
            open.wake = WakeTracker::Unarmed;
        }
        Some(due) if Some(due) == armed => {}
        Some(due) => {
            let timer = open.alloc_attempt();
            open.wake = WakeTracker::Armed { deadline: due, timer };
            fx.push(ViewerEffect::WakeAt { deadline: due, timer });
        }
    }
}
