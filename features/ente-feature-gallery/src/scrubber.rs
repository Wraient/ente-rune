//! The date scrubber's thumb and the back-to-top button over the timeline.
//!
//! Source: web/apps/photos/src/components/date-scrubber/DateScrubber.tsx and FileList.tsx
//! (`BackToTopButton`, `setShowBackToTop(scrollOffset > 500)`). Both follow the scroll through
//! live values set from the viewport's `on_scroll_offset`, so scrolling never runs the view.
//! The scrubber's year ticks and month pill are not drawn yet (docs/parity/ledger.md).
//!
//! Rune owns the drag gesture in `Drag::data`, which carries the previous `dy` across its
//! phases. Each Move applies only its own step to the live offset, so a resize mid-drag
//! changes max/height and the steps absorb it instead of anchoring at the press offset
//! and clamping at the new end. The explicit thumb machine consumes overflow,
//! pointer and drag events and returns opacity effects; live values only publish its output.

use std::{cell::Cell, rc::Rc};

use ente_ui::icons;
use ente_ui::tokens::Palette;
use rune::{El, Live, Phase, ScrollPos, el, icon};

use crate::view::VIEWPORT;

/// The scrubber strip along the list's right edge.
const TRACK_WIDTH: f32 = 24.0;
/// The thumb's centre runs from this far under the list's top to this far over its bottom.
const INSET: f32 = 24.0;
/// The thumb: 8 × 36, radius 4, 8 in from the list's right edge.
const THUMB: (f32, f32) = (8.0, 36.0);
const THUMB_RIGHT: f32 = 8.0;
/// The thumb's hit area reaches 7 past its sides and 4 past its ends (`inset: -4px -7px`).
const GRIP: (f32, f32) = (7.0, 4.0);
/// The thumb's opacity at rest, and with the pointer over the strip or dragging it.
const REST: f32 = 0.3;
const ACTIVE: f32 = 1.0;
/// Back to top: MUI's small Fab (40), 24 in from the list's right and bottom, shown past 500.
const BACK_TO_TOP: f32 = 40.0;
const BACK_TO_TOP_MARGIN: f32 = 24.0;
const BACK_TO_TOP_AFTER: f32 = 500.0;

/// Which overlays the window's width allows: the scrubber from MUI `md` (900) up, back to top
/// from `sm` (600) up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overlays {
    pub scrubber: bool,
    pub back_to_top: bool,
}

/// The drawn look is derived from an explicit overflow/interaction machine, never numeric
/// hover flags. Rune owns the drag origin; we retain the pointer's position during a drag
/// so releasing outside returns to resting instead of leaving the thumb active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThumbLook {
    Hidden,
    Resting,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerState {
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

#[derive(Clone, Copy, Debug)]
enum ThumbEvent {
    Overflow(bool),
    Pointer(PointerState),
    Grab,
    Release,
}

#[derive(Clone, Copy, Debug)]
enum ThumbEffect {
    Opacity(f32),
}

impl ThumbState {
    fn look(self) -> ThumbLook {
        match self {
            Self::Hidden(InteractionState::Resting | InteractionState::Pointed | InteractionState::Dragging(_)) => {
                ThumbLook::Hidden
            }
            Self::Visible(InteractionState::Resting) => ThumbLook::Resting,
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
fn thumb_step(state: &mut ThumbState, event: ThumbEvent) -> Vec<ThumbEffect> {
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
    vec![ThumbEffect::Opacity(match state.look() {
        ThumbLook::Hidden => 0.0,
        ThumbLook::Resting => REST,
        ThumbLook::Active => ACTIVE,
    })]
}

/// What the overlays draw from, updated as the list scrolls.
#[derive(Clone)]
pub struct ScrollLive {
    /// `[offset, max offset]` of the timeline viewport.
    at: Live<[f32; 2]>,
    /// The viewport's height, for mapping a thumb drag back to a scroll offset.
    height: Live<f32>,
    thumb: Rc<Cell<ThumbState>>,
    thumb_y: Live<[f32; 2]>,
    thumb_opacity: Live<f32>,
    back_to_top: Live<f32>,
}

impl Default for ScrollLive {
    fn default() -> Self {
        Self {
            at: Live::new([0.0; 2]),
            height: Live::new(0.0),
            thumb: Rc::new(Cell::new(ThumbState::Hidden(InteractionState::Resting))),
            thumb_y: Live::new([0.0; 2]),
            thumb_opacity: Live::new(0.0),
            back_to_top: Live::new(0.0),
        }
    }
}

impl ScrollLive {
    /// The viewport's `on_scroll_offset`.
    pub fn follow(&self, at: ScrollPos) {
        let (offset, max, height) = (at.offset[1], at.max[1], at.viewport[1]);
        self.at.set([offset, max]);
        self.height.set(height);
        self.thumb_y
            .set([0.0, thumb_centre(offset, max, height) - THUMB.1 / 2.0 - GRIP.1]);
        self.transition(ThumbEvent::Overflow(max > 0.0));
        self.back_to_top.set(if offset > BACK_TO_TOP_AFTER { 1.0 } else { 0.0 });
    }

    fn transition(&self, event: ThumbEvent) {
        let mut state = self.thumb.get();
        let effects = thumb_step(&mut state, event);
        self.thumb.set(state);
        for effect in effects {
            match effect {
                ThumbEffect::Opacity(value) => {
                    self.thumb_opacity.set(value);
                }
            }
        }
    }
}

/// Where the thumb's centre sits for `offset` of `max` in a list `height` tall.
fn thumb_centre(offset: f32, max: f32, height: f32) -> f32 {
    let fraction = if max > 0.0 { (offset / max).clamp(0.0, 1.0) } else { 0.0 };
    INSET + fraction * (height - 2.0 * INSET).max(1.0)
}

/// The scroll offset a thumb step of `dy` from the live offset `from` asks for, with the
/// live maximum and height: each Move passes its own step, never the whole gesture.
fn dragged_offset(from: f32, dy: f32, max: f32, height: f32) -> f32 {
    let track = (height - 2.0 * INSET).max(1.0);
    (from + dy / track * max).clamp(0.0, max.max(0.0))
}

/// The overlays for the list they're drawn over (stacked after the viewport in a column).
pub fn overlays(live: &ScrollLive, p: &Palette, which: Overlays) -> Vec<El> {
    let mut out = Vec::new();
    if which.scrubber {
        out.push(scrubber(live, p));
    }
    if which.back_to_top {
        out.push(back_to_top(live, p));
    }
    out
}

fn scrubber(live: &ScrollLive, p: &Palette) -> El {
    let (hovered, dragged) = (live.clone(), live.clone());
    let thumb = el()
        .size(THUMB.0, THUMB.1)
        .absolute(GRIP.0, GRIP.1)
        .radius(THUMB.0 / 2.0)
        .fill(p.text_muted);
    let grip = el()
        .key("scrubber-thumb")
        .size(THUMB.0 + 2.0 * GRIP.0, THUMB.1 + 2.0 * GRIP.1)
        .absolute(TRACK_WIDTH - THUMB_RIGHT - THUMB.0 - GRIP.0, 0.0)
        .live_offset(&live.thumb_y)
        // The web fades it over 250 ms; it changes at once here (docs/parity/ledger.md).
        .live_opacity(&live.thumb_opacity)
        .cursor(rune::Cursor::ResizeNs)
        .on_drag_any(move |d, tx| {
            tx.live_only();
            let [offset, max] = dragged.at.get();
            let height = dragged.height.get();
            match d.phase {
                // `d.data` carries the previous `dy`, so each Move scrolls from the live
                // offset by its own step with the live maximum and height: a resize
                // mid-drag is absorbed step by step instead of re-anchoring the whole
                // gesture at the press offset and clamping at the new end.
                Phase::Down => {
                    d.data = d.dy;
                    dragged.transition(ThumbEvent::Grab);
                }
                Phase::Move => {
                    let request = dragged_offset(offset, d.dy - d.data, max, height);
                    d.data = d.dy;
                    tx.scroll_to_instant(VIEWPORT, 0.0, request);
                }
                Phase::Up => {
                    dragged.transition(ThumbEvent::Release);
                }
            }
        })
        .child(thumb);
    el().key("scrubber")
        .pin(None, Some(0.0), Some(0.0), Some(0.0))
        .w(TRACK_WIDTH)
        .a11y_hidden()
        .wheel_scrolls(VIEWPORT)
        .on_hover_change_any(move |inside, tx| {
            tx.live_only();
            hovered.transition(ThumbEvent::Pointer(if inside {
                PointerState::Inside
            } else {
                PointerState::Outside
            }));
        })
        .child(grip)
}

fn back_to_top(live: &ScrollLive, p: &Palette) -> El {
    el().key("back-to-top")
        .role("button")
        .label("scroll to top")
        .focusable(true)
        .size(BACK_TO_TOP, BACK_TO_TOP)
        .pin(None, None, Some(BACK_TO_TOP_MARGIN), Some(BACK_TO_TOP_MARGIN))
        .radius(BACK_TO_TOP / 2.0)
        .center()
        .fill(p.fill_faint)
        .hover_fill(p.fill_faint_hover)
        .live_opacity(&live.back_to_top)
        .on_press_tx_any(|tx| tx.scroll_to(VIEWPORT, 0.0, 0.0))
        .child(icon(&icons::ARROW_UP, 24.0).color(p.text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thumb_runs_between_the_insets_as_the_web_places_it() {
        // 1170×710: the list is 587 tall; at the top the thumb's centre is 24 down (its top 6
        // down, measured y 118 under a list at 112), at the end 24 up.
        assert_eq!(thumb_centre(0.0, 25_000.0, 587.0), 24.0);
        assert_eq!(thumb_centre(25_000.0, 25_000.0, 587.0), 563.0);
        assert_eq!(thumb_centre(12_500.0, 25_000.0, 587.0), 293.5);
        assert_eq!(thumb_centre(10.0, 0.0, 587.0), 24.0, "nothing to scroll");
    }

    #[test]
    fn dragging_the_thumb_scrolls_in_proportion_and_stops_at_the_ends() {
        let (max, height) = (25_000.0, 587.0);
        let track = height - 2.0 * INSET;
        assert_eq!(dragged_offset(0.0, track / 2.0, max, height), 12_500.0);
        assert_eq!(dragged_offset(100.0, -track, max, height), 0.0);
        assert_eq!(dragged_offset(24_000.0, track, max, height), max);
    }

    #[test]
    fn back_to_top_shows_past_500_and_the_thumb_only_when_there_is_somewhere_to_scroll() {
        let live = ScrollLive::default();
        let at = |offset: f32, max: f32| {
            let mut at = ScrollPos::default();
            at.offset = [0.0, offset];
            at.max = [0.0, max];
            at.viewport = [1063.0, 587.0];
            at
        };
        live.follow(at(0.0, 0.0));
        assert_eq!((live.thumb_opacity.get(), live.back_to_top.get()), (0.0, 0.0));
        live.follow(at(500.0, 9_000.0));
        assert_eq!((live.thumb_opacity.get(), live.back_to_top.get()), (REST, 0.0));
        live.follow(at(501.0, 9_000.0));
        assert_eq!(live.back_to_top.get(), 1.0);
        live.transition(ThumbEvent::Pointer(PointerState::Inside));
        assert_eq!(live.thumb_opacity.get(), ACTIVE);
    }

    #[test]
    fn thumb_stays_active_while_dragging_without_hover() {
        // Pressing the thumb without the pointer over the strip holds full opacity until
        // release: the old hover-only encoding left it at rest for the whole drag.
        let live = ScrollLive::default();
        let at = |offset: f32, max: f32| {
            let mut at = ScrollPos::default();
            at.offset = [0.0, offset];
            at.max = [0.0, max];
            at.viewport = [1063.0, 587.0];
            at
        };
        live.follow(at(0.0, 9_000.0));
        assert_eq!(live.thumb_opacity.get(), REST);
        live.transition(ThumbEvent::Grab);
        live.transition(ThumbEvent::Pointer(PointerState::Outside));
        live.follow(at(200.0, 9_000.0));
        assert_eq!(live.thumb_opacity.get(), ACTIVE);
        live.transition(ThumbEvent::Release);
        assert_eq!(live.thumb_opacity.get(), REST);
    }

    /// Deterministic fixture settle: runs virtual frames and drains the manual decode executor
    /// synchronously after each frame until layout, decodes, animations and backoff wakes are idle.
    fn settle(rt: &mut rune::Runtime<crate::Gallery>) {
        const BUDGET: u32 = 500;
        for _ in 0..BUDGET {
            rt.frame(1.0 / 60.0);
            if rt.state.drive_decodes() > 0 {
                continue;
            }
            if rt.state.settled() && !rt.animating && rt.state.model.tiles.next_wake().is_none() {
                return;
            }
        }
        panic!("gallery did not settle within {BUDGET} frames");
    }

    #[test]
    fn dragging_scrubber_scrolls_and_loads_tiles_then_back_to_top_returns_home() {
        use rune::{App, AppSpec, Cx, Env};

        let spec = AppSpec {
            setup: Some(|g: &mut crate::Gallery, waker| g.start(&waker)),
            poll: Some(|g: &mut crate::Gallery, now, tx| g.poll(now, tx)),
            ..AppSpec::new(
                "scrubber-test",
                (1063.0, 623.0),
                || crate::Gallery::fixture(600).with_manual_decoder(),
                |g: &crate::Gallery, cx: &mut Cx<crate::Gallery>| {
                    let p = Palette::for_dark(cx.system_dark());
                    crate::view::view(
                        g,
                        &p,
                        |g| g,
                        |g| g,
                        Overlays {
                            scrubber: true,
                            back_to_top: true,
                        },
                        ente_ui::tokens::Width::Wide,
                    )
                },
            )
        };
        let mut rt = App::new(spec).headless_runtime((1063.0, 623.0), Env::new(true, 1.0));
        settle(&mut rt);
        let initial_visible = rt.state.model.visible.clone().unwrap();
        assert_eq!(initial_visible.start, 0);
        let initial_painted = rt.state.stats().painted;

        // Drag `scrubber-thumb` down along the track across many rows.
        let (tx, ty) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
        rt.pointer_move(tx, ty);
        rt.pointer_down(tx, ty);
        rt.frame(1.0 / 60.0);
        for step in 1..=10 {
            rt.pointer_move(tx, ty + step as f32 * 20.0);
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_up(tx, ty + 200.0);
        settle(&mut rt);

        assert!(rt.state.settled());
        let scrolled_offset = rt.state.scroll.at.get()[0];
        assert!(scrolled_offset > BACK_TO_TOP_AFTER, "offset={scrolled_offset}");
        assert_eq!(rt.state.scroll.back_to_top.get(), 1.0);
        let scrolled_visible = rt.state.model.visible.clone().unwrap();
        assert!(
            scrolled_visible.start > initial_visible.start + 10,
            "visible did not advance: {scrolled_visible:?}"
        );
        let crate::machine::LayoutState::Measured(l) = &rt.state.model.layout else {
            panic!("expected measured layout");
        };
        let mut checked = 0;
        for row in &l.rows[scrolled_visible.clone()] {
            if let crate::layout::Row::Tiles(groups) = row {
                for group in groups {
                    for index in group.clone() {
                        let id = rt.state.model.items[index].id;
                        assert!(
                            matches!(
                                rt.state.model.tiles.get(&id).map(|t| t.state),
                                Some(crate::machine::TileState::Ready { .. })
                            ),
                            "scrolled tile {id} did not load"
                        );
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 0, "no scrolled tiles to check");
        assert!(rt.state.stats().painted > initial_painted);

        // Press `back-to-top` and let the scroll glide return to offset 0.
        let (bx, by) = rt.find("back-to-top").expect("back-to-top mounted");
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        settle(&mut rt);

        assert!(
            rt.state.scroll.at.get()[0] < 1.0,
            "offset={}",
            rt.state.scroll.at.get()[0]
        );
        assert_eq!(rt.state.scroll.back_to_top.get(), 0.0);
        assert_eq!(rt.state.model.visible.as_ref().map(|r| r.start), Some(0));
        assert!(rt.state.settled());
    }

    #[test]
    fn scrubber_drag_keeps_tracking_across_a_mid_drag_resize() {
        use rune::{App, AppSpec, Cx, Env};

        let spec = AppSpec {
            setup: Some(|g: &mut crate::Gallery, waker| g.start(&waker)),
            poll: Some(|g: &mut crate::Gallery, now, tx| g.poll(now, tx)),
            ..AppSpec::new(
                "scrubber-resize-test",
                (1063.0, 623.0),
                || crate::Gallery::fixture(600).with_manual_decoder(),
                |g: &crate::Gallery, cx: &mut Cx<crate::Gallery>| {
                    let p = Palette::for_dark(cx.system_dark());
                    crate::view::view(
                        g,
                        &p,
                        |g| g,
                        |g| g,
                        Overlays {
                            scrubber: true,
                            back_to_top: false,
                        },
                        ente_ui::tokens::Width::Wide,
                    )
                },
            )
        };
        let mut rt = App::new(spec).headless_runtime((1063.0, 623.0), Env::new(true, 1.0));
        settle(&mut rt);

        // Sit at the end so the press offset ends up above the widened maximum.
        rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
        rt.frame(1.0 / 60.0);
        settle(&mut rt);
        let [deep, max_old] = rt.state.scroll.at.get();
        assert!(max_old > 0.0, "fixture must overflow");
        assert!((deep - max_old).abs() < 1.0, "deep={deep} max={max_old}");

        // Press the thumb; the gesture now starts from the deep offset.
        let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
        rt.pointer_move(sx, sy);
        rt.pointer_down(sx, sy);
        rt.frame(1.0 / 60.0);

        // Widen mid-drag: more columns shorten the content, so the maximum
        // shrinks below the press offset and the scroll clamps to the new end.
        rt.set_viewport((2000.0, 623.0), 1.0);
        rt.frame(1.0 / 60.0);
        settle(&mut rt);
        let [clamped, max_new] = rt.state.scroll.at.get();
        let height_new = rt.state.scroll.height.get();
        assert!(
            max_new < deep - 1.0,
            "resize must shrink the maximum below the press offset: max_new={max_new} press={deep}"
        );
        assert!((clamped - max_new).abs() < 1.0, "clamped={clamped} max={max_new}");

        // Walk the pointer back up: each step must move the offset with it, from
        // the live offset with that step alone. The press-anchored encoding stays
        // clamped at the new end for both steps.
        rt.pointer_move(sx, sy - 40.0);
        rt.frame(1.0 / 60.0);
        let after_first = rt.state.scroll.at.get()[0];
        rt.pointer_move(sx, sy - 80.0);
        rt.frame(1.0 / 60.0);
        let after_second = rt.state.scroll.at.get()[0];
        assert!(
            after_first < clamped - 1.0,
            "thumb stopped following the pointer after resize: {after_first} vs {clamped}"
        );
        assert!(
            after_second < after_first - 1.0,
            "thumb stopped following the pointer on the second step: {after_second} vs {after_first}"
        );
        let track = (height_new - 2.0 * INSET).max(1.0);
        let expect_first = (clamped - 40.0 / track * max_new).clamp(0.0, max_new);
        assert!(
            (after_first - expect_first).abs() < 2.0,
            "first step skipped the incremental offset: {after_first} vs {expect_first}"
        );
    }
}
