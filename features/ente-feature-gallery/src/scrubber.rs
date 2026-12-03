//! The date scrubber's thumb, year ticks and month pill, plus the back-to-top button.
//!
//! Source: web/apps/photos/src/components/date-scrubber/DateScrubber.tsx and FileList.tsx
//! (`BackToTopButton`, `setShowBackToTop(scrollOffset > 500)`). Both follow the scroll through
//! live values set from the viewport's `on_scroll_offset`, so scrolling never runs the view.
//! Months and tick placement come from `timeline.rs` (timeline.ts at the same rev).
//!
//! Rune owns the drag gesture in `Drag::data`, which carries the press-anchored thumb
//! position across its phases. At Down the thumb's drawn place along the track is stored
//! (read back from the `thumb_y` live, so the anchor always equals the displayed thumb
//! centre's place on the track, clamped like the draw); every Move re-maps
//! `anchor + total travel` through the live max/height, so coalesced moves in one
//! frame share one anchor instead of racing on a stale live offset, overshoot stays
//! clamped until the pointer re-enters the track, and a resize mid-drag is absorbed by
//! the fresh geometry. The explicit thumb and focus machines consume overflow, pointer,
//! focus and drag events and return opacity effects; live values only publish their output.
//! The thumb's 250 ms fade (DateScrubber.tsx:166-168) is a time-based Rune tween:
//! the view binds `thumb_opacity`/`tick_opacity` with
//! `.smooth_with(Curve::tween(0.25, Easing::EASE_IN_OUT))` and the machines publish
//! target opacities directly via `Live::set`, so no poll work runs per fade step and idle
//! stays at zero frames. Ticks fade with the thumb while the pill mounts instantly
//! (`.date-label` has no transition, DateScrubber.tsx:173-181).
//!
//! One space: ticks sit at `row / total_rows` along the track, seeks go by row key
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

/// The scrubber strip along the list's right edge.
pub(crate) const TRACK_WIDTH: f32 = 24.0;
/// The thumb's centre runs from this far under the list's top to this far over its bottom.
pub(crate) const INSET: f32 = 24.0;
/// The thumb: 8 × 36, radius 4, 8 in from the list's right edge.
pub(crate) const THUMB: (f32, f32) = (8.0, 36.0);
pub(crate) const THUMB_RIGHT: f32 = 8.0;
/// The thumb's hit area reaches 7 past its sides and 4 past its ends (`inset: -4px -7px`).
pub(crate) const GRIP: (f32, f32) = (7.0, 4.0);
/// The thumb's opacity at rest, and with the pointer over the strip or dragging it.
pub(crate) const REST: f32 = 0.3;
pub(crate) const ACTIVE: f32 = 1.0;
/// Year ticks: 24 × 24 buttons at the strip's right (`date-year-target`), each with an 8 × 2
/// dash 8 in from the right (DateScrubber.tsx:209-241) and a year label 32 right of the
/// rail (DateScrubber.tsx:243-256). Month ticks are 3 × 3 dots 11 right
/// (DateScrubber.tsx:193-207).
pub(crate) const YEAR_BUTTON: f32 = 24.0;
pub(crate) const YEAR_DASH: (f32, f32) = (8.0, 2.0);
pub(crate) const YEAR_LABEL_RIGHT: f32 = 32.0;
pub(crate) const YEAR_HALF: f32 = 12.0;
pub(crate) const DOT: f32 = 3.0;
pub(crate) const DOT_RIGHT: f32 = 11.0;
pub(crate) const DOT_HALF: f32 = 1.5;
/// The floating month pill 88 right of the rail (DateScrubber.tsx:312-328): 14 px month
/// text on `background.elevatedPaper` with a 6 px radius, 5 × 8 padding (MUI `py 0.5` plus
/// the 0.5 px border drawn outside the box; Rune draws it inside, so the padding grows by
/// the border to hold 27 pt), a 0.5 px `stroke.faint` border and a
/// `0 2px 3px rgba(0,0,0,0.1)` shadow.
pub(crate) const PILL_RIGHT: f32 = 88.0;
pub(crate) const PILL_HALF: f32 = 13.5;
pub(crate) const PILL_PAD: (f32, f32) = (8.0, 5.0);
pub(crate) const PILL_RADIUS: f32 = 6.0;
pub(crate) const PILL_BORDER: f32 = 0.5;
/// Back to top: MUI's small Fab (40), 24 in from the list's right and bottom, shown past 500.
pub(crate) const BACK_TO_TOP: f32 = 40.0;
pub(crate) const BACK_TO_TOP_MARGIN: f32 = 24.0;
pub(crate) const BACK_TO_TOP_AFTER: f32 = 500.0;

/// Which overlays the window's width allows: the scrubber from MUI `md` (900) up, back to top
/// from `sm` (600) up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overlays {
    pub scrubber: bool,
    pub back_to_top: bool,
}

/// The drawn look is derived from an explicit overflow/interaction/focus machine, never numeric
/// hover flags. Rune owns the drag origin; we retain the pointer's position during a drag
/// so releasing outside returns to resting instead of leaving the thumb active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThumbLook {
    Hidden,
    Resting,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerState {
    Outside,
    Inside,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InteractionState {
    Resting,
    Pointed,
    Dragging(PointerState),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThumbState {
    Hidden(InteractionState),
    Visible(InteractionState),
}

/// Keyboard focus anywhere inside the strip (the thumb slider or a year button): the web
/// shows ticks, handle and pill under `:has(:focus-visible)` (DateScrubber.tsx:182-186).
/// Pointer presses never focus (`keyboard_focus_only`, upstream `preventDefault` on the
/// handle), so focus means the keyboard is driving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusState {
    Blurred,
    Focused,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ThumbEvent {
    Overflow(bool),
    Pointer(PointerState),
    Grab,
    Release,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum FocusEvent {
    Focus,
    Blur,
}

#[derive(Clone, Copy, Debug)]
enum ThumbEffect {
    ThumbOpacity(f32),
    TicksOpacity(f32),
}

impl ThumbState {
    fn look(self, focus: FocusState) -> ThumbLook {
        match self {
            Self::Hidden(InteractionState::Resting | InteractionState::Pointed | InteractionState::Dragging(_)) => {
                ThumbLook::Hidden
            }
            Self::Visible(InteractionState::Resting) => match focus {
                FocusState::Blurred => ThumbLook::Resting,
                FocusState::Focused => ThumbLook::Active,
            },
            Self::Visible(InteractionState::Pointed | InteractionState::Dragging(_)) => ThumbLook::Active,
        }
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn interaction_step(state: InteractionState, event: ThumbEvent) -> InteractionState {
    use InteractionState::{Dragging, Pointed, Resting};
    use PointerState::{Inside, Outside};
    match (state, event) {
        (Resting | Pointed, ThumbEvent::Pointer(Outside)) => Resting,
        (Resting | Pointed, ThumbEvent::Pointer(Inside)) => Pointed,
        (Dragging(_), ThumbEvent::Pointer(pointer)) => Dragging(pointer),
        (Resting, ThumbEvent::Grab) => Dragging(Outside),
        (Pointed, ThumbEvent::Grab) => Dragging(Inside),
        (Dragging(pointer), ThumbEvent::Grab) => Dragging(pointer),
        (Dragging(Outside) | Resting, ThumbEvent::Release) => Resting,
        (Dragging(Inside) | Pointed, ThumbEvent::Release) => Pointed,
        (Resting | Pointed | Dragging(_), ThumbEvent::Overflow(_)) => state,
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn focus_step(state: &mut FocusState, thumb: ThumbState, event: FocusEvent) -> Vec<ThumbEffect> {
    *state = match (*state, event) {
        (FocusState::Blurred, FocusEvent::Blur) => FocusState::Blurred,
        (FocusState::Blurred, FocusEvent::Focus) => FocusState::Focused,
        (FocusState::Focused, FocusEvent::Blur) => FocusState::Blurred,
        (FocusState::Focused, FocusEvent::Focus) => FocusState::Focused,
    };
    let (thumb_opacity, ticks_opacity) = opacities(thumb.look(*state));
    vec![
        ThumbEffect::ThumbOpacity(thumb_opacity),
        ThumbEffect::TicksOpacity(ticks_opacity),
    ]
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn thumb_step(state: &mut ThumbState, focus: FocusState, event: ThumbEvent) -> Vec<ThumbEffect> {
    *state = match (*state, event) {
        (ThumbState::Hidden(i) | ThumbState::Visible(i), ThumbEvent::Overflow(false)) => ThumbState::Hidden(i),
        (ThumbState::Hidden(i) | ThumbState::Visible(i), ThumbEvent::Overflow(true)) => ThumbState::Visible(i),
        (ThumbState::Hidden(i), ThumbEvent::Pointer(_) | ThumbEvent::Grab | ThumbEvent::Release) => {
            ThumbState::Hidden(interaction_step(i, event))
        }
        (ThumbState::Visible(i), ThumbEvent::Pointer(_) | ThumbEvent::Grab | ThumbEvent::Release) => {
            ThumbState::Visible(interaction_step(i, event))
        }
    };
    let (thumb_opacity, ticks_opacity) = opacities(state.look(focus));
    vec![
        ThumbEffect::ThumbOpacity(thumb_opacity),
        ThumbEffect::TicksOpacity(ticks_opacity),
    ]
}

/// The drawn opacities for one look: the thumb rests at 0.3 while the ticks hide
/// completely, and both read 1 while hovering, dragging or keyboard-focused
/// (DateScrubber.tsx:166-186).
fn opacities(look: ThumbLook) -> (f32, f32) {
    match look {
        ThumbLook::Hidden => (0.0, 0.0),
        ThumbLook::Resting => (REST, 0.0),
        ThumbLook::Active => (ACTIVE, 1.0),
    }
}

/// A scene's armed hover/focus preview, applied once the months are laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Arm {
    None,
    /// A hover preview at this fraction of the track.
    Hover(f32),
    /// A keyboard-focus preview (plus a real focus request for the slider).
    Focus,
}

/// A pending real keyboard-focus request for the slider (focus scene), consumed by the
/// gallery poll. Explicit so a set flag can only ever mean "focus now".
#[derive(Clone, Copy, Debug, PartialEq)]
enum FocusRequest {
    Idle,
    Requested,
}

/// What the pointer previews on the strip: nothing, a rail point by track fraction, or a
/// year button's own month (which can differ from the row's first month on packed date
/// rows). One enum instead of a `bool`/`Option` combination, so an illegal combination
/// (e.g. a year without its fraction) cannot be represented.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hover {
    None,
    /// Pointer on the rail: this fraction along the track, 0 at the top and 1 at the bottom.
    Rail(f32),
    /// Pointer on (or keyboard focus moved to) a year button: that button's own month.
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
    focus: Rc<Cell<FocusState>>,
    /// What the pointer previews on the strip (see [`Hover`]).
    hover: Rc<Cell<Hover>>,
    months: Rc<RefCell<Vec<MonthMark>>>,
    markers: Rc<RefCell<Vec<Marker>>>,
    /// `virtual_rows` keys for every laid-out row, for row-key seeks.
    row_keys: Rc<RefCell<Vec<String>>>,
    total_rows: Rc<Cell<usize>>,
    /// The viewport's presented first-row range (`on_visible_rows`).
    visible: Rc<RefCell<Option<Range<usize>>>>,
    tick_tops: Rc<RefCell<Vec<Live<[f32; 2]>>>>,
    pub(crate) thumb_y: Live<[f32; 2]>,
    pub(crate) thumb_opacity: Live<f32>,
    /// The ticks' opacity: 0 at rest, 1 while hovering, dragging or keyboard-focused.
    /// The ticks stay mounted like the official's (their CSS only fades `opacity`), so the
    /// year buttons keep their tab order; presses while inactive are ignored.
    pub(crate) tick_opacity: Live<f32>,
    /// 0-100 for the slider's accessible value.
    pub(crate) seek_frac: Live<f32>,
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
}

impl Default for ScrollLive {
    fn default() -> Self {
        Self {
            at: Live::new([0.0; 2]),
            height: Live::new(0.0),
            thumb: Rc::new(Cell::new(ThumbState::Hidden(InteractionState::Resting))),
            focus: Rc::new(Cell::new(FocusState::Blurred)),
            hover: Rc::new(Cell::new(Hover::None)),
            months: Rc::new(RefCell::new(Vec::new())),
            markers: Rc::new(RefCell::new(Vec::new())),
            row_keys: Rc::new(RefCell::new(Vec::new())),
            total_rows: Rc::new(Cell::new(0)),
            visible: Rc::new(RefCell::new(None)),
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
            seek_frac: Live::new(0.0),
            pill_y: Live::new([0.0; 2]),
            built_label: Rc::new(RefCell::new(String::new())),
            back_to_top: Live::new(0.0),
            armed: Rc::new(Cell::new(Arm::None)),
            focus_request: Rc::new(Cell::new(FocusRequest::Idle)),
            last_version: Rc::new(Cell::new(u64::MAX)),
            last_height_bits: Rc::new(Cell::new(0)),
            scan_count: Rc::new(Cell::new(0)),
        }
    }
}

impl ScrollLive {
    /// The viewport's `on_scroll_offset`.
    pub fn follow(&self, at: ScrollPos) {
        let (offset, max, height) = (at.offset[1], at.max[1], at.viewport[1]);
        self.at.set([offset, max]);
        self.height.set(height);
        self.transition(ThumbEvent::Overflow(max > 0.0));
        self.back_to_top.set(if offset > BACK_TO_TOP_AFTER { 1.0 } else { 0.0 });
        self.refresh();
    }

    pub(crate) fn transition(&self, event: ThumbEvent) {
        let mut state = self.thumb.get();
        let effects = thumb_step(&mut state, self.focus.get(), event);
        self.thumb.set(state);
        self.apply(effects);
    }

    pub(crate) fn focus_transition(&self, event: FocusEvent) {
        let mut focus = self.focus.get();
        let effects = focus_step(&mut focus, self.thumb.get(), event);
        self.focus.set(focus);
        self.apply(effects);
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

    /// The viewport's presented rows, for the row-based pill.
    pub(crate) fn set_visible(&self, range: Range<usize>) {
        *self.visible.borrow_mut() = Some(range);
    }

    /// A pending real keyboard focus request (focus scene), consumed by the gallery poll.
    pub(crate) fn take_focus_request(&self) -> bool {
        matches!(self.focus_request.replace(FocusRequest::Idle), FocusRequest::Requested)
    }

    pub(crate) fn is_dragging(&self) -> bool {
        matches!(self.thumb.get(), ThumbState::Visible(InteractionState::Dragging(_)))
    }

    /// Whether ticks and pill draw: the thumb is fully active and months are laid out.
    pub(crate) fn active(&self) -> bool {
        matches!(self.thumb.get().look(self.focus.get()), ThumbLook::Active)
    }

    /// The previewed offset for pill positioning: while dragging the live scroll, while
    /// hovering the hovered point, otherwise the live scroll the presented row tracks
    /// (`previewOffset`, DateScrubber.tsx:109-111 falls back to `scrollOffset` when there
    /// is no hover sample). Inactive states preview nothing, so the pill hides with the
    /// ticks.
    pub(crate) fn preview(&self) -> Option<f32> {
        if !self.active() {
            return None;
        }
        let [offset, max] = self.at.get();
        let max = max.max(0.0);
        if self.is_dragging() {
            Some(offset.clamp(0.0, max))
        } else {
            match self.hover.get() {
                Hover::Rail(frac) | Hover::Year { frac, .. } => Some((frac * max).clamp(0.0, max)),
                Hover::None => Some(offset.clamp(0.0, max)),
            }
        }
    }

    /// The pill's month: the drag reads the presented first row (the hover fraction is
    /// stale mid-drag), a year button previews its own month even on packed rows, a rail
    /// hover maps to its row, and otherwise the pill falls back to the presented row that
    /// tracks the live scroll — including a bare Pointed strip with no hover, e.g. right
    /// after a drag ends inside (DateScrubber.tsx:109-111 falls back to `scrollOffset`
    /// when `hoverOffset` is cleared, so the pill stays beside the thumb instead of
    /// freezing at a stale position). Row keys land exactly, so the pill names the month
    /// on screen even as estimates shift.
    fn pill_month(&self) -> Option<MonthMark> {
        if !self.active() {
            return None;
        }
        let months = self.months.borrow();
        if months.is_empty() {
            return None;
        }
        if self.is_dragging() {
            let start = self.visible.borrow().as_ref().map(|r| r.start)?;
            return month_for_row(&months, start).cloned();
        }
        if let Hover::Year { year, month, .. } = self.hover.get()
            && let Some(found) = months.iter().find(|m| m.year == year && m.month == month)
        {
            return Some(found.clone());
        }
        let total = self.total_rows.get().max(1) as f32;
        if let Hover::Rail(frac) = self.hover.get() {
            // `round` inverts `row / total` exactly; `floor` can slip one row down when
            // the `f32` product lands a hair under the integer (e.g. 28.999998).
            let row = (frac * total).round() as usize;
            return month_for_row(&months, row.min(self.total_rows.get().saturating_sub(1))).cloned();
        }
        let start = self.visible.borrow().as_ref().map(|r| r.start)?;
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
        // The thumb lives in the same row-fraction space as the ticks: the presented
        // first row over the total rows. Offset fractions drift from tick fractions by
        // 10-15 px because Rune estimates every unmeasured row with one height; row
        // fractions put the thumb exactly on its tick after a seek. While dragging the
        // thumb tracks the live scroll instead (offset space), so the pointer never
        // slips off it; the Down anchor is read back from the drawn position, so the
        // hand-off between the two spaces moves nothing. Falls back to the offset
        // mapping only before the first visible range arrives.
        let thumb_frac = if self.is_dragging() {
            None
        } else {
            match self.visible.borrow().as_ref() {
                Some(range) if self.total_rows.get() > 0 => Some(range.start as f32 / self.total_rows.get() as f32),
                _ => None,
            }
        };
        match thumb_frac {
            Some(frac) => {
                self.thumb_y.set([0.0, INSET + frac * track - THUMB.1 / 2.0 - GRIP.1]);
            }
            None => {
                self.thumb_y
                    .set([0.0, thumb_centre(offset, max, height) - THUMB.1 / 2.0 - GRIP.1]);
            }
        }
        let clamped = offset.clamp(0.0, max.max(0.0));
        self.seek_frac.set(if max > 0.0 { clamped / max * 100.0 } else { 0.0 });
        let markers = self.markers.borrow();
        let tops = self.tick_tops.borrow();
        for (marker, top) in markers.iter().zip(tops.iter()) {
            let half = if marker.year_start { YEAR_HALF } else { DOT_HALF };
            top.set([0.0, INSET + marker.frac * track - half]);
        }
        if let Some(at) = self.preview() {
            let frac = if max > 0.0 { at / max } else { 0.0 };
            self.pill_y.set([0.0, INSET + frac * track - PILL_HALF]);
        }
        // The pill sits on its own month's tick, in the same row-fraction space as the
        // ticks and the thumb: a focused pill at the End lands on the visible row's
        // tick instead of sliding to the track end with the live offset, so it stays
        // beside the thumb. While dragging the pill tracks the live scroll instead
        // (offset space, like the thumb), so both glide together.
        if !self.is_dragging()
            && let Some(month) = self.pill_month()
            && self.total_rows.get() > 0
        {
            let frac = month.row as f32 / self.total_rows.get() as f32;
            self.pill_y.set([0.0, INSET + frac * track - PILL_HALF]);
        }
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
            self.total_rows.set(0);
            self.height.set(viewport_h);
            self.last_version.set(u64::MAX);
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
        let changed = version != self.last_version.get() || height_bits != self.last_height_bits.get();
        let (months, total) = build_months(items, layout);
        let total_rows = layout.rows.len();
        let track = (viewport_h - 2.0 * INSET).max(1.0);
        // No overflow: no ticks, like `timelineMarkers` returning [] when its maximum
        // is not positive (timeline.ts:96-124).
        let max_exact = (total - viewport_h).max(0.0);
        let markers = if max_exact <= 0.0 {
            Vec::new()
        } else {
            timeline_markers(&months, total_rows, track, max_exact)
        };
        let mut keys = Vec::with_capacity(total_rows);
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
        *self.months.borrow_mut() = months;
        *self.markers.borrow_mut() = markers;
        *self.row_keys.borrow_mut() = keys;
        self.total_rows.set(total_rows);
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
        if changed {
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
    /// the next month on a different row, so every seek visibly moves. Exact content
    /// offsets are never mixed with Rune's estimated live offset/maximum, which drift by
    /// tens of thousands of points; Home and End keep their instant offset jumps to the
    /// ends.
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
            let current = {
                let start = self.visible.borrow().as_ref().map(|r| r.start).unwrap_or(0);
                month_for_row(&months, start)
                    .and_then(|m| months.iter().position(|x| x == m))
                    .unwrap_or(0)
            };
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
    }

    /// Scenes: arm a real keyboard-focus preview, applied once months lay out. No hover
    /// preview is set, so the pill follows the focused scroll and the focus ring shows.
    pub fn arm_focus_preview(&self) {
        self.armed.set(Arm::Focus);
        self.focus_request.set(FocusRequest::Requested);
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

    pub(crate) fn seek_percent(&self) -> f64 {
        f64::from(self.seek_frac.get())
    }
}

/// Where the thumb's centre sits for `offset` of `max` in a list `height` tall: the
/// offset-space mapping the thumb draws with while dragging (it tracks the live scroll
/// then, so the pointer never slips off it).
pub(crate) fn thumb_centre(offset: f32, max: f32, height: f32) -> f32 {
    let fraction = if max > 0.0 { (offset / max).clamp(0.0, 1.0) } else { 0.0 };
    INSET + fraction * (height - 2.0 * INSET).max(1.0)
}

/// The thumb centre's place along the track at the press, in points: the Down anchor the
/// Move arm re-maps as `anchor + total travel`. This is the same clamped mapping
/// `thumb_centre` draws with while dragging, minus the rail-top inset. The Down handler
/// transitions to `Dragging` (which redraws the thumb in offset space) before reading
/// it, so the anchor always equals the displayed thumb centre's place on the track: a
/// fractional maximum or a rubber-banded (negative) offset at press draws the thumb
/// clamped, and the anchor matches it instead of storing raw `offset / max.max(1) * track`
/// below zero or mid-track.
pub(crate) fn press_anchor(offset: f32, max: f32, height: f32) -> f32 {
    thumb_centre(offset, max, height) - INSET
}

/// The scroll offset for a thumb whose centre sits `dy` points along the track from the
/// press anchor `from`, with the live maximum and height: every Move re-maps the whole
/// anchored travel, never one step from a stale live offset.
pub(crate) fn dragged_offset(from: f32, dy: f32, max: f32, height: f32) -> f32 {
    let track = (height - 2.0 * INSET).max(1.0);
    (from + dy / track * max).clamp(0.0, max.max(0.0))
}
