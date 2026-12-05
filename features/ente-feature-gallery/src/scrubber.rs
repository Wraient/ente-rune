//! The date scrubber's thumb, year ticks and month pill, plus the back-to-top button.
//!
//! Source: web/apps/photos/src/components/date-scrubber/DateScrubber.tsx and FileList.tsx
//! (`BackToTopButton`, `setShowBackToTop(scrollOffset > 500)`). Both follow the scroll through
//! live values set from the viewport's `on_scroll_offset`, so scrolling never runs the view.
//! Months and tick placement come from `timeline.rs` (timeline.ts at the same rev).
//!
//! Rune owns the press anchor in `Drag::data`. It stores the displayed row-fraction
//! position; moves seek row keys using total anchored travel and the fresh track/row
//! count. Down and Up retain the same display mapping, so neither can jump the thumb.
//! The explicit thumb and focus machines consume overflow, pointer, focus and drag
//! events and return opacity effects; live values only publish their output.
//! The thumb's 250 ms fade (DateScrubber.tsx:166-168) is a time-based Rune tween:
//! the view binds `thumb_opacity`/`tick_opacity` with
//! `.smooth_with(Curve::tween(0.25, Easing::EASE_IN_OUT))` and the machines publish
//! target opacities directly via `Live::set`, so no poll work runs per fade step and idle
//! stays at zero frames. Ticks fade with the thumb while the pill mounts instantly
//! (`.date-label` has no transition, DateScrubber.tsx:173-181).
//!
//! One space: ticks sit at `row / last_reachable_row` along the track, seeks go by row key
//! (`Tx::scroll_key_to`), and the pill names the viewport's presented first row. Rune
//! 45e2375 has no exact per-row-height API (`virtual_rows` estimates every unmeasured row
//! with one height), so offset-based ticks drift from the viewport's maximum; row keys
//! land exactly and the pill stays truthful while estimates shift.

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use rune::{Key, Live, ScrollPos};

use crate::layout::Row;
use crate::machine::LayoutState;
use crate::timeline::{Marker, MonthMark, build_months, month_for_row, timeline_markers};
use crate::view::VIEWPORT;

#[path = "scrubber_metrics.rs"]
mod metrics;

pub(crate) use metrics::*;

/// Which overlays the window's width allows: the scrubber from MUI `md` (900) up, back to top
/// from `sm` (600) up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overlays {
    pub scrubber: bool,
    pub back_to_top: bool,
}

#[path = "scrubber_machines.rs"]
mod machines;

pub(crate) use machines::*;

/// What the pointer previews on the strip: nothing, a rail fraction, or a year button's
/// own month (which can differ from the row's first month on packed date rows).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hover {
    None,
    Rail(f32),
    /// A year button previews its own month when several months share its row. Current
    /// `timeline_markers` gap-suppresses a second year start at the same position, so no
    /// real marker reaches this variant today; it is kept as future-proofing and driven
    /// directly by the synthetic packed-row probe.
    Year {
        year: i32,
        month: u8,
        frac: f32,
    },
}

/// What the overlays draw from, updated as the list scrolls.
#[derive(Clone)]
pub struct ScrollLive {
    /// `[offset, max offset]` of the timeline viewport.
    pub(crate) at: Live<[f32; 2]>,
    /// The viewport's height, for mapping a thumb drag back to a scroll offset.
    pub(crate) height: Live<f32>,
    thumb: Rc<Cell<ThumbState>>,
    strip_focus: Rc<Cell<StripFocus>>,
    /// A scroll changed the pill's month without a view run (the endpoint snap); the poll
    /// rebuilds the pill text on the next frame.
    pill_dirty: Rc<Cell<bool>>,
    /// What the pointer previews on the strip (see [`Hover`]).
    hover: Rc<Cell<Hover>>,
    months: Rc<RefCell<Vec<MonthMark>>>,
    markers: Rc<RefCell<Vec<Marker>>>,
    /// `virtual_rows` keys for every laid-out row, for row-key seeks.
    row_keys: Rc<RefCell<Vec<String>>>,
    track_rows: Rc<Cell<usize>>,
    /// The row (or explicit top) the current drag last issued, so a reversal before the
    /// presented range catches up still moves (the visible range can lag a coalesced move).
    drag_target: Rc<Cell<Option<DragSeek>>>,
    /// The viewport's presented first-row range (`on_visible_rows`).
    visible: Rc<RefCell<Option<Range<usize>>>>,
    /// The layout version `visible` came from: a range from an older layout must never be
    /// divided by the new row count.
    visible_version: Rc<Cell<u64>>,
    tick_tops: Rc<RefCell<Vec<Live<[f32; 2]>>>>,
    pub(crate) thumb_y: Live<[f32; 2]>,
    pub(crate) thumb_opacity: Live<f32>,
    /// The ticks' opacity: 0 at rest, 1 while hovering, dragging or keyboard-focused.
    /// The ticks stay mounted like the official's (their CSS only fades `opacity`), so the
    /// year buttons keep their tab order; presses while inactive are ignored.
    pub(crate) tick_opacity: Live<f32>,
    /// 0-100 for the slider's accessible value, counted from the newest end: 100 at the
    /// top, 0 at the oldest. Inverted so AccessKit Increment (which Rune sends as +1, the
    /// same as Up/Right) raises the value while moving toward newer photos.
    pub(crate) aria_value: Live<f32>,
    pub(crate) pill_y: Live<[f32; 2]>,
    /// The label the floating pill shows; the view rebuilds the pill text when it changes,
    /// so moves that stay inside one month publish positions through lives only.
    built_label: Rc<RefCell<String>>,
    pub(crate) back_to_top: Live<f32>,
    armed: Rc<Cell<Arm>>,
    focus_request: Rc<Cell<FocusRequest>>,
    last_version: Rc<Cell<u64>>,
    last_height_bits: Rc<Cell<u32>>,
    scan_count: Rc<Cell<usize>>,
    /// Frames a scene waits for its 250 ms opacity tweens to land before capture.
    scene_settle: Rc<Cell<u8>>,
}

impl Default for ScrollLive {
    fn default() -> Self {
        Self {
            at: Live::new([0.0; 2]),
            height: Live::new(0.0),
            thumb: Rc::new(Cell::new(ThumbState::Hidden(InteractionState::Resting))),
            strip_focus: Rc::new(Cell::new(StripFocus::None)),
            pill_dirty: Rc::new(Cell::new(false)),
            hover: Rc::new(Cell::new(Hover::None)),
            months: Rc::new(RefCell::new(Vec::new())),
            markers: Rc::new(RefCell::new(Vec::new())),
            row_keys: Rc::new(RefCell::new(Vec::new())),
            track_rows: Rc::new(Cell::new(0)),
            drag_target: Rc::new(Cell::new(None)),
            visible: Rc::new(RefCell::new(None)),
            visible_version: Rc::new(Cell::new(u64::MAX)),
            tick_tops: Rc::new(RefCell::new(Vec::new())),
            thumb_y: Live::new([0.0; 2]),
            // Rest values up front, like the official stylesheet's resting
            // `.date-handle { opacity: 0.3 }` / `.date-tick { opacity: 0 }`: CSS
            // transitions never run on the initial render, so the thumb is simply
            // 0.3 on load — and headless snapshots capture a deterministic rest
            // instead of racing the 250 ms tween the first follow would otherwise
            // start from 0.0 (the gallery scenes capture at settle, which does not
            // wait for live tweens).
            thumb_opacity: Live::new(REST),
            tick_opacity: Live::new(0.0),
            aria_value: Live::new(100.0),
            pill_y: Live::new([0.0; 2]),
            built_label: Rc::new(RefCell::new(String::new())),
            back_to_top: Live::new(0.0),
            armed: Rc::new(Cell::new(Arm::None)),
            focus_request: Rc::new(Cell::new(FocusRequest::Idle)),
            last_version: Rc::new(Cell::new(u64::MAX)),
            last_height_bits: Rc::new(Cell::new(0)),
            scan_count: Rc::new(Cell::new(0)),
            scene_settle: Rc::new(Cell::new(0)),
        }
    }
}

impl ScrollLive {
    /// The viewport's `on_scroll_offset`.
    pub fn follow(&self, at: ScrollPos) {
        let (offset, max, height) = (at.offset[1], at.max[1], at.viewport[1]);
        let before = self.pill_label();
        self.at.set([offset, max]);
        self.height.set(height);
        self.transition(ThumbEvent::Overflow(max > 0.0));
        self.refresh();
        if self.pill_label() != before {
            // The endpoint snap can change the month without a visible-range change; the
            // poll turns this into one view run so the mounted pill's text updates.
            self.pill_dirty.set(true);
        }
    }

    /// Whether a scroll changed the pill's text without a view run.
    pub(crate) fn take_pill_dirty(&self) -> bool {
        self.pill_dirty.replace(false)
    }

    pub(crate) fn transition(&self, event: ThumbEvent) {
        if matches!(event, ThumbEvent::Grab) {
            self.drag_target.set(None);
        }
        let mut state = self.thumb.get();
        let effects = thumb_step(&mut state, self.strip_focus.get().visible(), event);
        self.thumb.set(state);
        self.apply(effects);
        self.publish_back_to_top();
    }

    pub(crate) fn focus_event(&self, event: FocusEvent) {
        let mut focus = self.strip_focus.get();
        let Some(effects) = focus_step(&mut focus, self.thumb.get(), event) else {
            // Stale blur: the focus owner did not change, so neither opacity nor the
            // hover preview may be rewritten from it.
            return;
        };
        self.strip_focus.set(focus);
        self.apply(effects);
        match focus {
            StripFocus::Year { year, month, frac, .. } => self.hover.set(Hover::Year { year, month, frac }),
            StripFocus::None | StripFocus::Slider { .. } => self.clear_hover(),
        }
        self.refresh();
        self.publish_back_to_top();
    }

    /// Electron hides Back to top while the scrubber is active (hovered, dragged or
    /// keyboard-focused), past its 500-point threshold (`FileList.tsx:931-934`).
    fn publish_back_to_top(&self) {
        let offset = self.at.get()[0];
        let keyboard_active = self.strip_focus.get().visible();
        let shown = offset > BACK_TO_TOP_AFTER && !self.is_dragging() && !self.pointer_over() && !keyboard_active;
        self.back_to_top.set(if shown { 1.0 } else { 0.0 });
    }

    fn apply(&self, effects: Vec<ThumbEffect>) {
        for effect in effects {
            match effect {
                ThumbEffect::ThumbOpacity(value) => {
                    self.thumb_opacity.set(value);
                }
                ThumbEffect::TicksOpacity(value) => {
                    self.tick_opacity.set(value);
                }
            }
        }
    }

    pub(crate) fn set_hover_frac(&self, frac: f32) {
        // The pointer returned to the rail: drop any year-button preview so the row
        // mapping takes over (a packed row's first month, not the button's month).
        self.hover.set(Hover::Rail(frac.clamp(0.0, 1.0)));
    }

    /// Hovering or focusing a year button previews that button's own month, even when
    /// several months share its row (packed date rows): the row fraction alone would
    /// resolve to the row's first month (e.g. January 2026 for a shared row also
    /// introducing December 2025).
    pub(crate) fn set_hover_marker(&self, year: i32, month: u8, frac: f32) {
        self.hover.set(Hover::Year {
            year,
            month,
            frac: frac.clamp(0.0, 1.0),
        });
    }

    pub(crate) fn clear_hover(&self) {
        self.hover.set(Hover::None);
    }

    /// The viewport's presented rows, for the row-based pill. Stamped with the layout
    /// version that presented them; a later layout change invalidates the range until the
    /// viewport reports rows for the new rows. Returns whether the pill's month changed, so
    /// the view can rebuild its text in the same frame (keyboard seeks and wheel scrolls
    /// otherwise move only lives, leaving the old label mounted).
    pub(crate) fn set_visible(&self, range: Range<usize>) -> bool {
        let before = self.pill_label();
        *self.visible.borrow_mut() = Some(range);
        self.visible_version.set(self.last_version.get());
        self.refresh();
        before != self.pill_label()
    }

    /// The first presented row, only when it belongs to the current layout.
    fn visible_start(&self) -> Option<usize> {
        if self.visible_version.get() != self.last_version.get() {
            return None;
        }
        self.visible.borrow().as_ref().map(|range| range.start)
    }

    /// The presented row as a 0..1 track fraction, when the tail row mapping exists.
    fn row_fraction(&self) -> Option<f32> {
        let rows = self.track_rows.get();
        if rows == 0 {
            return None;
        }
        self.visible_start()
            .map(|start| (start as f32 / rows as f32).clamp(0.0, 1.0))
    }

    /// The scroll offset as a 0..1 fraction: the one mapping that reaches both ends when
    /// the layout has no distinct tail row (End still in row zero).
    fn offset_fraction(&self) -> Option<f32> {
        let [offset, max] = self.at.get();
        (max > 0.0).then(|| (offset / max).clamp(0.0, 1.0))
    }

    /// A pending real keyboard focus request (focus scene), consumed by the gallery poll.
    pub(crate) fn take_focus_request(&self) -> bool {
        matches!(self.focus_request.replace(FocusRequest::Idle), FocusRequest::Requested)
    }

    pub(crate) fn is_dragging(&self) -> bool {
        matches!(self.thumb.get(), ThumbState::Visible(InteractionState::Dragging(_)))
    }

    /// The pointer is over the strip (pointing or dragging), even when no hover sample is
    /// retained: `:hover` hides Back to top independently of the hoverOffset.
    pub(crate) fn pointer_over(&self) -> bool {
        match self.thumb.get() {
            ThumbState::Hidden(i) | ThumbState::Visible(i) => {
                matches!(
                    i,
                    InteractionState::Pointed | InteractionState::Dragging(PointerState::Inside)
                )
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn focus_for_test(&self) -> StripFocus {
        self.strip_focus.get()
    }

    /// Whether ticks and pill draw: the thumb is fully active and months are laid out.
    pub(crate) fn active(&self) -> bool {
        matches!(
            self.thumb.get().look(self.strip_focus.get().visible()),
            ThumbLook::Active
        )
    }

    /// Whether the scroll is at the bottom. Upstream snaps `monthAt` to the oldest month
    /// at or past `floor(maxOffset)` (DateScrubber.tsx:60-64).
    fn at_end(&self) -> bool {
        // The live scroll endpoint, not the whole final reachable row: the row can be the
        // first visible one several points before `max`, and must keep its own month
        // until the endpoint is actually reached. Both conditions are required; when the
        // tail row has no distinct index (End in row zero), only the offset can tell.
        let [offset, max] = self.at.get();
        if max <= 0.0 || offset <= 0.0 || offset < max.floor() {
            return false;
        }
        self.track_rows.get() == 0 || self.row_fraction().is_some_and(|f| f >= 1.0)
    }

    /// The previewed track fraction: an explicit rail/year hover, or the displayed row
    /// while dragging or keyboard-focused. A bare Pointed strip (the pointer entered or a
    /// drag was released without a move) has no `hoverOffset` upstream and previews
    /// nothing; the pill clears until the pointer moves again (DateScrubber.tsx:103-107,
    /// :312-328). Inactive strips preview nothing.
    pub(crate) fn preview(&self) -> Option<f32> {
        if !self.active() {
            return None;
        }
        if !self.is_dragging() {
            match self.hover.get() {
                Hover::Rail(frac) | Hover::Year { frac, .. } => return Some(frac),
                Hover::None => {
                    if !self.strip_focus.get().slider() {
                        return None;
                    }
                }
            }
        }
        // Row space whenever the layout has a distinct tail row; otherwise the clamped
        // offset fraction, which still reaches both ends when End is in row zero.
        self.row_fraction().or_else(|| self.offset_fraction())
    }

    /// The pill's month: the drag reads the presented first row (the hover fraction is
    /// stale mid-drag), a year button previews its own month even on packed rows, and a
    /// rail hover maps to its row. At the bottom upstream snaps `monthAt` to the oldest
    /// month, because the viewport's top row can still belong to a newer sparse month
    /// (DateScrubber.tsx:60-64). A focused strip with no hover falls back to the
    /// presented row. Row keys land exactly, so the pill names the month on screen even
    /// as estimates shift.
    fn pill_month(&self) -> Option<MonthMark> {
        if !self.active() {
            return None;
        }
        let months = self.months.borrow();
        if months.is_empty() {
            return None;
        }
        if self.is_dragging() {
            if self.at_end() {
                return months.last().cloned();
            }
            let start = self.visible_start()?;
            return month_for_row(&months, start).cloned();
        }
        if let Hover::Year { year, month, .. } = self.hover.get()
            && let Some(found) = months.iter().find(|m| m.year == year && m.month == month)
        {
            return Some(found.clone());
        }
        let total = self.track_rows.get().max(1) as f32;
        if let Hover::Rail(frac) = self.hover.get() {
            if frac >= 1.0 {
                // The rail endpoint previews the same oldest month a drag to End seeks.
                return months.last().cloned();
            }
            // `round` inverts `row / total` exactly; `floor` can slip one row down when
            // the `f32` product lands a hair under the integer (e.g. 28.999998).
            let row = (frac * total).round() as usize;
            return month_for_row(&months, row.min(self.row_keys.borrow().len().saturating_sub(1))).cloned();
        }
        if !self.strip_focus.get().slider() {
            // Bare Pointed strip or a focused year button with no hover sample: upstream
            // has no hoverOffset and only the slider's own focus keeps the pill.
            return None;
        }
        if self.at_end() {
            return months.last().cloned();
        }
        let start = self.visible_start()?;
        month_for_row(&months, start).cloned()
    }

    pub(crate) fn ticks(&self) -> Vec<(Marker, Live<[f32; 2]>)> {
        let markers = self.markers.borrow();
        let tops = self.tick_tops.borrow();
        markers.iter().cloned().zip(tops.iter().cloned()).collect()
    }

    /// A marker's row key for `Tx::scroll_key_to`: the year button seeks exactly what the
    /// pill previews for the same tick, in the viewport's own space.
    pub(crate) fn marker_key(&self, marker: &Marker) -> Option<String> {
        self.row_keys.borrow().get(marker.row).cloned()
    }

    fn month_key(&self, row: usize) -> Option<String> {
        self.row_keys.borrow().get(row).cloned()
    }

    /// The pill's month label for the current preview, if the pill draws.
    pub(crate) fn pill_label(&self) -> Option<String> {
        self.pill_month().map(|m| m.label)
    }

    /// Whether the pill text the view built still matches the current preview: moves that
    /// stay inside one month publish positions through lives and skip the view.
    pub(crate) fn pill_text_current(&self) -> bool {
        self.pill_label().as_deref().unwrap_or("") == self.built_label.borrow().as_str()
    }

    /// Record the label the view just built the pill with.
    pub(crate) fn mark_pill_built(&self, label: &str) {
        *self.built_label.borrow_mut() = label.to_owned();
    }

    /// Re-publish every position from the live scroll, geometry and hover/focus state.
    /// Runs on scroll, hover moves, keyboard seeks and layout syncs, never on a timer.
    /// The pill's text is built by the view when `pill_text_current` says it changed.
    pub(crate) fn refresh(&self) {
        let [offset, max] = self.at.get();
        let height = self.height.get();
        let track = (height - 2.0 * INSET).max(1.0);
        // One row-space mapping in every interaction phase: pressing/releasing must
        // not switch to Rune's estimated offset fraction (DateScrubber.tsx:126-134).
        // Without a distinct tail row (End still in row zero) the clamped offset
        // fraction is the only mapping that reaches both ends.
        let centre = self
            .row_fraction()
            .map_or_else(|| thumb_centre(offset, max, height), |f| INSET + f * track);
        self.thumb_y.set([0.0, centre - THUMB.1 / 2.0 - GRIP.1]);
        let clamped = offset.clamp(0.0, max.max(0.0));
        // `aria-valuenow` is a whole percent, inverted so newest reads 100 and AccessKit
        // Increment raises it (DateScrubber.tsx:269; the official exposes scroll % but
        // its Up/Right keys decrease it, which conflicts with Increment).
        self.aria_value.set(if max > 0.0 {
            (100.0 - clamped / max * 100.0).round()
        } else {
            100.0
        });
        let markers = self.markers.borrow();
        let tops = self.tick_tops.borrow();
        for (marker, top) in markers.iter().zip(tops.iter()) {
            let half = if marker.year_start { YEAR_HALF } else { DOT_HALF };
            top.set([0.0, INSET + marker.frac * track - half]);
        }
        if let Some(frac) = self.preview() {
            self.pill_y.set([0.0, INSET + frac * track - PILL_HALF]);
        }
    }

    /// Map anchored track travel into a row-key seek. The runtime owns its estimated
    /// pixel offsets; never combine them with exact content heights or row fractions.
    pub(crate) fn seek_track(&self, position: f32, tx: &mut rune::Tx) {
        let track = (self.height.get() - 2.0 * INSET).max(1.0);
        let frac = (position / track).clamp(0.0, 1.0);
        if self.track_rows.get() == 0 {
            // End still in row zero: no row endpoint exists, so seek the clamped pixel
            // fraction like the official `offsetAtPointer` (DateScrubber.tsx:69-75).
            let max = self.at.get()[1].max(0.0);
            tx.scroll_to_instant(VIEWPORT, 0.0, frac * max);
            return;
        }
        let keys = self.row_keys.borrow();
        if keys.is_empty() {
            return;
        }
        if position <= 0.0 {
            // An explicit seek to the start still reaches offset zero; a tiny move that
            // rounds back to the starting top row must not pull a partially scrolled
            // viewport back to it. Record the top so returning to an earlier row still
            // seeks (the presented range may not have caught up).
            self.drag_target.set(Some(DragSeek::Top));
            tx.scroll_to_instant(VIEWPORT, 0.0, 0.0);
            return;
        }
        let row = (frac * self.track_rows.get() as f32).round() as usize;
        let target = if row >= self.track_rows.get() {
            keys.len() - 1
        } else {
            row
        };
        let current = self.visible_start();
        // The presented range can lag a coalesced move, so compare with the row this drag
        // last issued once it has one; the first move still compares with what is on
        // screen so a press on the current row preserves a partially scrolled offset.
        let seek = DragSeek::Row(target);
        let already_there = match self.drag_target.get() {
            Some(last) => last == seek,
            None => current == Some(target),
        };
        if already_there {
            return;
        }
        self.drag_target.set(Some(seek));
        tx.scroll_key_to(keys[target.min(keys.len() - 1)].clone(), 0.0);
    }

    /// Recompute months and markers from the laid-out rows (runs with every view, before it
    /// builds the ticks), and refresh the live positions from the fresh geometry. Skips the
    /// scan while the layout version and viewport height are unchanged, and clears the hover
    /// when the timeline or height changes (DateScrubber.tsx `useEffect` on
    /// `[timeline, height]`).
    pub(crate) fn sync_months(&self, items: &[crate::Item], layout: &LayoutState, viewport_h: f32) {
        let LayoutState::Measured(layout) = layout else {
            *self.months.borrow_mut() = Vec::new();
            *self.markers.borrow_mut() = Vec::new();
            *self.row_keys.borrow_mut() = Vec::new();
            self.track_rows.set(0);
            self.height.set(viewport_h);
            self.last_version.set(u64::MAX);
            self.visible_version.set(u64::MAX);
            self.refresh();
            return;
        };
        let version = layout.version;
        let height_bits = viewport_h.to_bits();
        if version == self.last_version.get()
            && height_bits == self.last_height_bits.get()
            && !self.months.borrow().is_empty()
        {
            self.height.set(viewport_h);
            self.refresh();
            return;
        }
        let layout_changed = version != self.last_version.get();
        let height_changed = height_bits != self.last_height_bits.get();
        let (months, total) = build_months(items, layout);
        // At End the viewport contains several tail rows. Normalize every control to
        // the first (possibly partial) tail row, so End is also the track endpoint.
        let mut tail = 0.0;
        let track_rows = layout
            .rows
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, row)| {
                tail += row.height(&layout.grid);
                (tail >= viewport_h).then_some(i)
            })
            .unwrap_or(0);
        let track = (viewport_h - 2.0 * INSET).max(1.0);
        // No overflow: no ticks, like `timelineMarkers` returning [] when its maximum
        // is not positive (timeline.ts:96-124).
        let max_exact = (total - viewport_h).max(0.0);
        let markers = if max_exact <= 0.0 {
            Vec::new()
        } else {
            timeline_markers(&months, track_rows, track, max_exact)
        };
        let mut keys = Vec::with_capacity(layout.rows.len());
        for row in &layout.rows {
            let key = match row {
                Row::Title => "title".to_owned(),
                Row::Dates(cells) => {
                    let id = cells.first().and_then(|c| items.get(c.first)).map_or(0, |it| it.id);
                    format!("d{id}")
                }
                Row::Tiles(groups) => {
                    let id = groups.first().and_then(|g| items.get(g.start)).map_or(0, |it| it.id);
                    format!("t{id}")
                }
            };
            keys.push(key);
        }
        self.scan_count.set(self.scan_count.get().wrapping_add(1));
        let rows_unchanged = *self.row_keys.borrow() == keys;
        *self.months.borrow_mut() = months;
        *self.markers.borrow_mut() = markers;
        *self.row_keys.borrow_mut() = keys;
        self.track_rows.set(track_rows);
        {
            let markers = self.markers.borrow();
            let mut tops = self.tick_tops.borrow_mut();
            while tops.len() < markers.len() {
                tops.push(Live::new([0.0, 0.0]));
            }
        }
        self.height.set(viewport_h);
        self.last_version.set(version);
        self.last_height_bits.set(height_bits);
        if layout_changed {
            // The presented range belongs to the previous row set; never divide its row
            // index by the new row count. A width-only change that keeps every row key
            // keeps the range valid, so re-stamp it against the new version instead of
            // blanking the focused pill until Rune reports again (it reports rows only
            // when the range changes).
            self.visible_version
                .set(if rows_unchanged { version } else { u64::MAX });
            if !rows_unchanged {
                // Row indices now point at different keys; a held drag must re-seek.
                self.drag_target.set(None);
            }
        }
        if layout_changed || height_changed {
            // Timeline or height changed: the hovered point no longer maps to the same month.
            self.clear_hover();
        }
        match self.armed.replace(Arm::None) {
            Arm::None => {}
            Arm::Focus => {
                // Focus scenes request real keyboard focus; the focus event makes the
                // scrubber active. The thumb stays resting until it arrives.
                self.focus_request.set(FocusRequest::Requested);
            }
            Arm::Hover(frac) => {
                // Scenes enter hover through the transition so the active thumb and tick
                // opacity targets publish like a real pointer entry (the view tweens them).
                self.transition(ThumbEvent::Pointer(PointerState::Inside));
                self.hover.set(Hover::Rail(frac.clamp(0.0, 1.0)));
            }
        }
        self.refresh();
    }

    /// Keyboard seeking on the focused thumb (DateScrubber.tsx:273-295): arrows move one
    /// month, Home and End jump to the ends. Unknown keys are left for focus navigation.
    /// Months step by INDEX in row space: the current month is the viewport's presented
    /// first row (`month_for_row`), Down seeks the next month's row key and Up the
    /// previous one via `Tx::scroll_key_to` (the same row-key mechanism as year ticks).
    /// Months sharing one packed date row are a single stop: like upstream
    /// `adjacentMonthOffset`/`indexAtOffset`, which group equal offsets, stepping skips to
    /// the next month on a different row, so every seek visibly moves. At End the first
    /// Up aligns the last month header above the viewport (upstream's End branch,
    /// timeline.ts:77-83); the presented row already belongs to that month, so the
    /// ordinary previous-month step would skip it. Exact content offsets are never mixed
    /// with Rune's estimated live offset/maximum, which drift by tens of thousands of
    /// points; Home and End keep their instant offset jumps to the ends.
    pub(crate) fn seek_key(&self, key: &Key, tx: &mut rune::Tx) -> bool {
        enum Seek {
            Offset(f32),
            Row(String),
        }
        let target = {
            let months = self.months.borrow();
            if months.is_empty() {
                return false;
            }
            let start = self.visible_start().unwrap_or(0);
            // At End the viewport's first row already belongs to the last reachable
            // month, so the ordinary previous-month step would skip that month's own
            // header. Upstream handles End separately (timeline.ts:77-83).
            let at_end = self.at_end();
            let current = month_for_row(&months, start)
                .and_then(|m| months.iter().position(|x| x == m))
                .unwrap_or(0);
            let current_row = months.get(current).map(|m| m.row);
            // Adjacent months on other rows, skipping packed same-row months (a seek to
            // the current row would not move).
            let next_on_other_row = months
                .iter()
                .enumerate()
                .skip(current + 1)
                .find(|(_, m)| Some(m.row) != current_row)
                .map(|(_, m)| m);
            let prev_on_other_row = months
                .iter()
                .enumerate()
                .take(current)
                .rev()
                .find(|(_, m)| Some(m.row) != current_row)
                .map(|(_, m)| m);
            match key {
                Key::Home => Some(Seek::Offset(0.0)),
                Key::End => Some(Seek::Offset(self.at.get()[1].max(0.0))),
                Key::Down | Key::Right => next_on_other_row
                    .and_then(|m| self.month_key(m.row))
                    .map(Seek::Row)
                    .or_else(|| Some(Seek::Offset(self.at.get()[1].max(0.0)))),
                Key::Up | Key::Left if at_end => {
                    let offset = self.at.get()[0];
                    months
                        .iter()
                        .rev()
                        .find(|m| m.row < start || (m.row == start && m.offset < offset - 0.5))
                        .and_then(|m| self.month_key(m.row))
                        .map(Seek::Row)
                        .or(Some(Seek::Offset(0.0)))
                }
                Key::Up | Key::Left => {
                    if current == 0 {
                        Some(Seek::Offset(0.0))
                    } else {
                        prev_on_other_row.and_then(|m| self.month_key(m.row)).map(Seek::Row)
                    }
                }
                _ => None,
            }
        };
        let Some(target) = target else {
            return false;
        };
        // The web clears the hover so the pill follows the sought scroll (DateScrubber.tsx:293).
        // The pill text rebuilds in the view, so keyboard seeks run it.
        self.clear_hover();
        self.refresh();
        match target {
            Seek::Offset(at) => tx.scroll_to_instant(VIEWPORT, 0.0, at),
            Seek::Row(key) => tx.scroll_key_to(key, 0.0),
        }
        true
    }

    /// Scenes: arm a hover preview at `frac` of the track, applied once months lay out.
    pub fn arm_hover_preview(&self, frac: f32) {
        self.armed.set(Arm::Hover(frac));
        self.scene_settle.set(30);
    }

    /// Scenes: arm a real keyboard-focus preview, applied once months lay out. No hover
    /// preview is set, so the pill follows the focused scroll and the focus ring shows.
    pub fn arm_focus_preview(&self) {
        self.armed.set(Arm::Focus);
        self.focus_request.set(FocusRequest::Requested);
        self.scene_settle.set(30);
    }

    /// A scene is still waiting out its opacity tweens before capture.
    pub fn scene_settling(&self) -> bool {
        self.scene_settle.get() > 0
    }

    pub(crate) fn tick_scene(&self) {
        if self.scene_settle.get() > 0 {
            self.scene_settle.set(self.scene_settle.get() - 1);
        }
    }

    #[cfg(test)]
    pub(crate) fn scroll_at(&self) -> [f32; 2] {
        self.at.get()
    }

    #[cfg(test)]
    pub(crate) fn hover_for_test(&self) -> Option<f32> {
        match self.hover.get() {
            Hover::None => None,
            Hover::Rail(frac) | Hover::Year { frac, .. } => Some(frac),
        }
    }

    #[cfg(test)]
    pub(crate) fn months_for_test(&self) -> Vec<MonthMark> {
        self.months.borrow().clone()
    }

    #[cfg(test)]
    pub(crate) fn scans_for_test(&self) -> usize {
        self.scan_count.get()
    }

    pub(crate) fn viewport_h(&self) -> f32 {
        self.height.get()
    }

    #[cfg(test)]
    pub(crate) fn back_to_top_live(&self) -> Live<f32> {
        self.back_to_top.clone()
    }

    pub(crate) fn aria_percent(&self) -> f64 {
        f64::from(self.aria_value.get())
    }
}
