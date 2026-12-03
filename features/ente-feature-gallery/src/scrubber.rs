//! The date scrubber's thumb, year ticks and month pill, plus the back-to-top button.
//!
//! Source: web/apps/photos/src/components/date-scrubber/DateScrubber.tsx and FileList.tsx
//! (`BackToTopButton`, `setShowBackToTop(scrollOffset > 500)`). Both follow the scroll through
//! live values set from the viewport's `on_scroll_offset`, so scrolling never runs the view.
//! Months and tick placement come from `timeline.rs` (timeline.ts at the same rev).
//!
//! Rune owns the drag gesture in `Drag::data`, which carries the press-anchored thumb
//! position across its phases. At Down the thumb centre's place along the track is stored
//! (the same clamped mapping `thumb_centre` draws with, via `press_anchor`); every Move
//! re-maps `anchor + total travel` through the live max/height, so coalesced moves in one
//! frame share one anchor instead of racing on a stale live offset, overshoot stays
//! clamped until the pointer re-enters the track, and a resize mid-drag is absorbed by
//! the fresh geometry. The explicit thumb and focus machines consume overflow, pointer,
//! focus and drag events and return opacity effects; live values only publish their output.
//! The thumb's 250 ms fade (DateScrubber.tsx:166-168) is an explicit frame-counted
//! animation owned by the gallery's poll loop: hover, drag and focus changes arm the
//! thumb and tick channels toward their target opacities, and each poll advances one
//! eased step until both land, keeping frames (and the settle wait) going. Frame-counted,
//! never wall-clock: the headless snapshot flow pumps zero-dt frames while settling, which
//! would freeze a timed tween at its start, but still runs polls, so the fade lands
//! deterministically everywhere and stops itself; ticks fade with the thumb while the
//! pill mounts instantly (`.date-label` has no transition, DateScrubber.tsx:173-181).

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use rune::{Easing, Key, Live, ScrollPos};

use crate::machine::LayoutState;
use crate::timeline::{Marker, MonthMark, adjacent_month_offset, build_months, month_at, timeline_markers};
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
/// text on `background.elevatedPaper` with a 6 px radius, 4 × 8 padding, a 0.5 px
/// `stroke.faint` border and a `0 2px 3px rgba(0,0,0,0.1)` shadow.
pub(crate) const PILL_RIGHT: f32 = 88.0;
pub(crate) const PILL_HALF: f32 = 13.5;
pub(crate) const PILL_PAD: (f32, f32) = (8.0, 4.0);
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

/// The fade's 250 ms in frames at 60 fps, matching `transition: opacity 250ms ease-in-out`
/// (DateScrubber.tsx:166-168). Frame-counted, never wall-clock: the headless snapshot flow
/// pumps zero-dt frames while settling, which would freeze a timed tween at its start, but
/// still runs polls, so the fade lands deterministically everywhere and stops itself.
const FADE_FRAMES: u8 = 15;

/// One opacity channel's fade: settled at a value, or moving toward a target. Retargeting
/// restarts from the currently published value, so grabbing mid-fade never jumps.
#[derive(Clone, Copy, Debug, PartialEq)]
enum FadeState {
    Settled(f32),
    Moving { from: f32, to: f32, left: u8 },
}

#[derive(Clone, Copy, Debug)]
enum FadeEvent {
    Target { from: f32, to: f32 },
    Frame,
}

#[derive(Clone, Copy, Debug)]
enum FadeEffect {
    Value(f32),
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn fade_step(state: &mut FadeState, event: FadeEvent) -> Vec<FadeEffect> {
    match (*state, event) {
        (FadeState::Settled(at), FadeEvent::Target { to, .. }) if (at - to).abs() < f32::EPSILON => {
            vec![]
        }
        (FadeState::Settled(_) | FadeState::Moving { .. }, FadeEvent::Target { from, to }) => {
            *state = FadeState::Moving {
                from,
                to,
                left: FADE_FRAMES,
            };
            vec![]
        }
        (FadeState::Settled(_), FadeEvent::Frame) => vec![],
        (FadeState::Moving { from, to, left }, FadeEvent::Frame) => {
            let left = left.saturating_sub(1);
            let progress = 1.0 - f32::from(left) / f32::from(FADE_FRAMES);
            let value = from + (to - from) * Easing::EASE_IN_OUT.eval(progress.clamp(0.0, 1.0));
            if left == 0 {
                *state = FadeState::Settled(to);
                vec![FadeEffect::Value(to)]
            } else {
                *state = FadeState::Moving { from, to, left };
                vec![FadeEffect::Value(value)]
            }
        }
    }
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
#[derive(Clone, Copy, Debug)]
struct ArmedPreview {
    focused: bool,
    hover_frac: f32,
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
    /// The hovered point's place along the track, 0 at the top and 1 at the bottom.
    hover: Rc<Cell<Option<f32>>>,
    months: Rc<RefCell<Vec<MonthMark>>>,
    markers: Rc<RefCell<Vec<Marker>>>,
    tick_tops: Rc<RefCell<Vec<Live<[f32; 2]>>>>,
    pub(crate) thumb_y: Live<[f32; 2]>,
    pub(crate) thumb_opacity: Live<f32>,
    /// The ticks' opacity: 0 at rest, 1 while hovering, dragging or keyboard-focused.
    /// The ticks stay mounted like the official's (their CSS only fades `opacity`), so the
    /// year buttons keep their tab order; presses while inactive are ignored.
    pub(crate) tick_opacity: Live<f32>,
    thumb_fade: Rc<Cell<FadeState>>,
    ticks_fade: Rc<Cell<FadeState>>,
    /// 0-100 for the slider's accessible value.
    pub(crate) seek_frac: Live<f32>,
    pub(crate) pill_y: Live<[f32; 2]>,
    /// The label the floating pill shows; the view rebuilds the pill text when it changes,
    /// so moves that stay inside one month publish positions through lives only.
    built_label: Rc<RefCell<String>>,
    pub(crate) back_to_top: Live<f32>,
    armed: Rc<Cell<Option<ArmedPreview>>>,
}

impl Default for ScrollLive {
    fn default() -> Self {
        Self {
            at: Live::new([0.0; 2]),
            height: Live::new(0.0),
            thumb: Rc::new(Cell::new(ThumbState::Hidden(InteractionState::Resting))),
            focus: Rc::new(Cell::new(FocusState::Blurred)),
            hover: Rc::new(Cell::new(None)),
            months: Rc::new(RefCell::new(Vec::new())),
            markers: Rc::new(RefCell::new(Vec::new())),
            tick_tops: Rc::new(RefCell::new(Vec::new())),
            thumb_y: Live::new([0.0; 2]),
            thumb_opacity: Live::new(0.0),
            tick_opacity: Live::new(0.0),
            thumb_fade: Rc::new(Cell::new(FadeState::Settled(0.0))),
            ticks_fade: Rc::new(Cell::new(FadeState::Settled(0.0))),
            seek_frac: Live::new(0.0),
            pill_y: Live::new([0.0; 2]),
            built_label: Rc::new(RefCell::new(String::new())),
            back_to_top: Live::new(0.0),
            armed: Rc::new(Cell::new(None)),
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
        let (mut thumb_target, mut ticks_target) = (None, None);
        for effect in effects {
            match effect {
                ThumbEffect::ThumbOpacity(value) => thumb_target = Some(value),
                ThumbEffect::TicksOpacity(value) => ticks_target = Some(value),
            }
        }
        if let Some(to) = thumb_target {
            self.retarget(&self.thumb_fade, &self.thumb_opacity, to);
        }
        if let Some(to) = ticks_target {
            self.retarget(&self.ticks_fade, &self.tick_opacity, to);
        }
    }

    /// Arm an opacity channel toward its target from the currently published value. The
    /// fade itself advances in `tick_fade`, one eased step per poll, and stops on arrival.
    /// Retargeting the channel's current target is a no-op, so steady scroll events never
    /// restart a running fade.
    fn retarget(&self, channel: &Cell<FadeState>, live: &Live<f32>, to: f32) {
        let state = channel.get();
        let current = match state {
            FadeState::Settled(value) => value,
            FadeState::Moving { to, .. } => to,
        };
        if (current - to).abs() < f32::EPSILON {
            return;
        }
        let mut state = state;
        let from = live.get();
        for effect in fade_step(&mut state, FadeEvent::Target { from, to }) {
            match effect {
                FadeEffect::Value(value) => {
                    live.set(value);
                }
            }
        }
        channel.set(state);
    }

    /// Advance both opacity fades one eased step. Runs from the gallery's poll, so the
    /// fade lands on wall-clock, headless and snapshot frames alike; returns true while
    /// either channel is still moving, keeping frames (and the settle wait) going.
    pub(crate) fn tick_fade(&self) -> bool {
        let mut moving = false;
        for (channel, live) in [
            (&self.thumb_fade, &self.thumb_opacity),
            (&self.ticks_fade, &self.tick_opacity),
        ] {
            let mut state = channel.get();
            for effect in fade_step(&mut state, FadeEvent::Frame) {
                match effect {
                    FadeEffect::Value(value) => {
                        live.set(value);
                    }
                }
            }
            channel.set(state);
            moving |= !matches!(state, FadeState::Settled(_));
        }
        moving
    }

    /// Whether both opacity fades have landed; part of the gallery's settle condition so
    /// snapshots render the faded state, never mid-flight.
    pub fn fade_settled(&self) -> bool {
        matches!(self.thumb_fade.get(), FadeState::Settled(_)) && matches!(self.ticks_fade.get(), FadeState::Settled(_))
    }

    pub(crate) fn set_hover_frac(&self, frac: f32) {
        self.hover.set(Some(frac.clamp(0.0, 1.0)));
    }

    pub(crate) fn clear_hover(&self) {
        self.hover.set(None);
    }

    pub(crate) fn is_dragging(&self) -> bool {
        matches!(self.thumb.get(), ThumbState::Visible(InteractionState::Dragging(_)))
    }

    /// Whether ticks and pill draw: the thumb is fully opaque and months are laid out.
    pub(crate) fn active(&self) -> bool {
        matches!(self.thumb.get().look(self.focus.get()), ThumbLook::Active)
    }

    /// The previewed offset: while dragging the live scroll, while hovering the hovered
    /// point, while keyboard-focused the live scroll (`previewOffset`, DateScrubber.tsx:109-111).
    pub(crate) fn preview(&self) -> Option<f32> {
        let [offset, max] = self.at.get();
        let max = max.max(0.0);
        if self.is_dragging() {
            Some(offset.clamp(0.0, max))
        } else if let Some(frac) = self.hover.get() {
            Some((frac * max).clamp(0.0, max))
        } else if matches!(self.focus.get(), FocusState::Focused) {
            Some(offset.clamp(0.0, max))
        } else {
            None
        }
    }

    pub(crate) fn ticks(&self) -> Vec<(Marker, Live<[f32; 2]>)> {
        let markers = self.markers.borrow();
        let tops = self.tick_tops.borrow();
        markers.iter().cloned().zip(tops.iter().cloned()).collect()
    }

    /// A marker's content offset, read live: the year button seeks exactly what the
    /// pill previews for the same tick.
    pub(crate) fn marker_offset(&self, marker: &Marker) -> f32 {
        let months = self.months.borrow();
        months
            .iter()
            .find(|m| m.year == marker.year && m.year_start == marker.year_start && m.label == marker.label)
            .map_or(0.0, |m| m.offset)
            .clamp(0.0, self.at.get()[1].max(0.0))
    }

    /// The pill's month label for the current preview, if the pill draws.
    pub(crate) fn pill_label(&self) -> Option<String> {
        let preview = self.preview()?;
        let months = self.months.borrow();
        if months.is_empty() {
            return None;
        }
        let [_, max] = self.at.get();
        month_at(&months, preview, max.max(0.0).floor()).map(|m| m.label.clone())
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
        self.thumb_y
            .set([0.0, thumb_centre(offset, max, height) - THUMB.1 / 2.0 - GRIP.1]);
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
    }

    /// Recompute months and markers from the laid-out rows (runs with every view, before it
    /// builds the ticks), and refresh the live positions from the fresh geometry.
    pub(crate) fn sync_months(&self, items: &[crate::Item], layout: &LayoutState, viewport_h: f32) {
        let (months, markers) = match layout {
            LayoutState::Measured(layout) => {
                let (months, total) = build_months(items, layout);
                let max = (total - viewport_h).max(0.0);
                let track = (viewport_h - 2.0 * INSET).max(1.0);
                let markers = timeline_markers(&months, max, track);
                (months, markers)
            }
            LayoutState::Unmeasured => (Vec::new(), Vec::new()),
        };
        let ready = !months.is_empty();
        *self.months.borrow_mut() = months;
        *self.markers.borrow_mut() = markers;
        {
            let markers = self.markers.borrow();
            let mut tops = self.tick_tops.borrow_mut();
            while tops.len() < markers.len() {
                tops.push(Live::new([0.0, 0.0]));
            }
        }
        self.height.set(viewport_h);
        if ready {
            let armed = self.armed.take();
            if let Some(armed) = armed {
                // Scenes only: plant the interaction state. The opacities publish on the
                // next scroll event (`follow`), whose notify lands between views and
                // schedules the fade; setting them here would notify mid-commit and the
                // snapshot would catch the motion at zero (its frames never run).
                self.thumb.set(ThumbState::Visible(InteractionState::Pointed));
                if armed.focused {
                    self.focus.set(FocusState::Focused);
                }
                self.hover.set(Some(armed.hover_frac.clamp(0.0, 1.0)));
            }
        }
        self.refresh();
    }

    /// Keyboard seeking on the focused thumb (DateScrubber.tsx:273-295): arrows move one
    /// month (`adjacentMonthOffset`), Home and End jump to the ends. Unknown keys are left
    /// for focus navigation.
    pub(crate) fn seek_key(&self, key: &Key, tx: &mut rune::Tx) -> bool {
        let target = {
            let months = self.months.borrow();
            if months.is_empty() {
                return false;
            }
            let [offset, max] = self.at.get();
            let max = max.max(0.0);
            let offsets: Vec<f32> = months.iter().map(|m| m.offset).collect();
            match key {
                Key::Home => Some(0.0),
                Key::End => Some(max),
                Key::Down | Key::Right => {
                    adjacent_month_offset(&offsets, offset.clamp(0.0, max), true, max.floor()).or(Some(max))
                }
                Key::Up | Key::Left => {
                    adjacent_month_offset(&offsets, offset.clamp(0.0, max), false, max.floor()).or(Some(0.0))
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
        tx.scroll_to_instant(VIEWPORT, 0.0, target);
        true
    }

    /// Scenes: arm a hover preview at `frac` of the track, applied once months lay out.
    pub fn arm_hover_preview(&self, frac: f32) {
        self.armed.set(Some(ArmedPreview {
            focused: false,
            hover_frac: frac,
        }));
    }

    /// Scenes: arm a keyboard-focus preview at `frac` of the track.
    pub fn arm_focus_preview(&self, frac: f32) {
        self.armed.set(Some(ArmedPreview {
            focused: true,
            hover_frac: frac,
        }));
    }

    #[cfg(test)]
    pub(crate) fn scroll_at(&self) -> [f32; 2] {
        self.at.get()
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

/// Where the thumb's centre sits for `offset` of `max` in a list `height` tall.
pub(crate) fn thumb_centre(offset: f32, max: f32, height: f32) -> f32 {
    let fraction = if max > 0.0 { (offset / max).clamp(0.0, 1.0) } else { 0.0 };
    INSET + fraction * (height - 2.0 * INSET).max(1.0)
}

/// The thumb centre's place along the track at the press, in points: the Down anchor the
/// Move arm re-maps as `anchor + total travel`. This is the same clamped mapping
/// `thumb_centre` draws with, minus the rail-top inset, so the anchor always equals the
/// displayed thumb centre's place on the track: a fractional maximum or a rubber-banded
/// (negative) offset at press draws the thumb clamped, and the anchor matches it instead
/// of storing raw `offset / max.max(1) * track` below zero or mid-track.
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

#[cfg(test)]
mod tests {
    use super::*;
    use rune::ScrollPos;

    #[test]
    fn fade_eases_to_target_over_fifteen_polls_then_stops() {
        // The 250 ms fade is fifteen eased poll steps (DateScrubber.tsx:166-168): slow start,
        // monotonic, landing exactly, then silent.
        let live = ScrollLive::default();
        let at = |offset: f32, max: f32| {
            let mut at = ScrollPos::default();
            at.offset = [0.0, offset];
            at.max = [0.0, max];
            at.viewport = [1063.0, 587.0];
            at
        };
        assert!(!live.tick_fade(), "settled fade ticks nothing");
        live.follow(at(0.0, 9_000.0));
        let mut seen = Vec::new();
        for _ in 0..15 {
            live.tick_fade();
            seen.push(live.thumb_opacity.get());
        }
        assert!(live.fade_settled(), "fifteen polls land the fade");
        assert_eq!(live.thumb_opacity.get(), REST);
        assert!(
            seen.windows(2).all(|w| w[0] <= w[1]),
            "ease-in-out never steps back: {seen:?}"
        );
        assert!(seen[0] < REST / 15.0, "ease-in-out starts slow: {seen:?}");
        assert!(seen[14] > REST * 0.99, "last step arrives: {seen:?}");
    }

    #[test]
    fn fade_retargets_from_the_current_value_without_jumping() {
        // Grabbing mid-fade restarts toward the new target from the published value.
        let live = ScrollLive::default();
        let at = |offset: f32, max: f32| {
            let mut at = ScrollPos::default();
            at.offset = [0.0, offset];
            at.max = [0.0, max];
            at.viewport = [1063.0, 587.0];
            at
        };
        live.follow(at(0.0, 9_000.0));
        for _ in 0..5 {
            live.tick_fade();
        }
        let mid = live.thumb_opacity.get();
        assert!(mid > 0.0 && mid < REST, "mid-fade: {mid}");
        live.transition(ThumbEvent::Pointer(PointerState::Inside));
        let mut prev = mid;
        for _ in 0..15 {
            live.tick_fade();
            let now = live.thumb_opacity.get();
            assert!(now >= prev, "retarget never steps back: {prev} -> {now}");
            prev = now;
        }
        assert!(live.fade_settled());
        assert_eq!(live.thumb_opacity.get(), ACTIVE);
    }
}
