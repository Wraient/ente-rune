//! The scrubber's view: the rail with its thumb slider, year ticks, month pill and the
//! back-to-top button, drawn from `ScrollLive`. State machines and geometry live in
//! `scrubber.rs`; month math in `timeline.rs`.
//!
//! Source: web/apps/photos/src/components/date-scrubber/DateScrubber.tsx at ente 82415ed.

#![forbid(unsafe_code)]

use ente_ui::icons;
use ente_ui::tokens::{Palette, type_};
use rune::{
    Color, Curve, Easing, El, Key, KeyEvent, Live, Orientation, Phase, PointerEvent, Shadow, Transition, el, icon, text,
};

use crate::Gallery;
use crate::scrubber::{
    BACK_TO_TOP, BACK_TO_TOP_MARGIN, DOT, DOT_RIGHT, FocusEvent, GRIP, INSET, Overlays, PILL_BORDER, PILL_PAD,
    PILL_RADIUS, PILL_RIGHT, PointerState, ScrollLive, THUMB, THUMB_RIGHT, TRACK_WIDTH, ThumbEvent, YEAR_BUTTON,
    YEAR_DASH, YEAR_LABEL_RIGHT, drag_grab, drag_track,
};
use crate::timeline::Marker;
use crate::view::VIEWPORT;

/// The overlays for the list they're drawn over (stacked after the viewport in a column).
/// Skips the month scan while the scrubber hides, and reuses the cached months while the
/// layout version and viewport height are unchanged (`sync_months` owns the cache).
pub fn overlays<S: 'static>(g: &Gallery, p: &Palette, which: Overlays) -> Vec<El> {
    let mut out = Vec::new();
    // Push back-to-top below the scrubber so expanded or fading year labels (right:32)
    // win hits over its [W-64, W-24] corner instead of stealing clicks for the top; at
    // rest `scrubber-ticks` is opacity 0 so hits outside the 24 px rail still reach it.
    if which.back_to_top {
        out.push(back_to_top(&g.scroll, p));
    }
    if which.scrubber {
        let viewport_h = rune::memo::layout_size(VIEWPORT).map_or_else(|| g.scroll.viewport_h(), |size| size[1]);
        // The rail's committed window top, like the web's `railRef.current` rect measured
        // on every move: a degraded-sync banner above the grid moves it mid-drag. The
        // committed rect is one build behind a layout change, so a Move that arrives before
        // the rebuild uses the previous top (the one the hit test used); the next Move picks
        // up the new one, and the banner journey covers that frame. `_with` re-runs the view
        // only when the top changes, not when the rail only resizes.
        let rail_top = rune::memo::window_layout_with("scrubber", |rect| rect[1]).unwrap_or(0.0);
        g.scroll.set_rail_top(rail_top);
        g.scroll.sync_months(&g.model.items, &g.model.layout, viewport_h);
        if g.scroll.shows() {
            out.push(scrubber::<S>(&g.scroll, p));
        }
    } else {
        g.scroll.rail_suppressed();
    }
    out
}

fn scrubber<S: 'static>(live: &ScrollLive, p: &Palette) -> El {
    let (hovered, moved, dragged, grip_focus, stepped, limited, keyed) = (
        live.clone(),
        live.clone(),
        live.clone(),
        live.clone(),
        live.clone(),
        live.clone(),
        live.clone(),
    );
    let thumb = el()
        .size(THUMB.0, THUMB.1)
        .absolute(GRIP.0, GRIP.1)
        .radius(THUMB.0 / 2.0)
        .fill(p.text_muted);
    // The thumb is a named vertical slider (DateScrubber.tsx:260-272): arrows move one
    // month, Home/End jump to the ends. Its number tracks the live scroll; the month name
    // the web also announces (`aria-valuetext`) has no live binding, so it stays unexposed
    // (docs/parity/ledger.md). A pointer press never *takes* focus (`preventDefault`
    // upstream, `keyboard_focus_only` here), but an already-focused handle stays focused
    // (`preserve_focus_on_press`), matching DateScrubber.tsx:122-125.
    let grip = el()
        .key("scrubber-thumb")
        .role("slider")
        .label_static("Browse photos by date")
        .orientation(Orientation::Vertical)
        .range_value(live.aria_percent(), 0.0, 100.0)
        .live_range_value(&live.aria_value)
        .focusable(true)
        .keyboard_focus_only()
        .preserve_focus_on_press(true)
        .size(THUMB.0 + 2.0 * GRIP.0, THUMB.1 + 2.0 * GRIP.1)
        .absolute(TRACK_WIDTH - THUMB_RIGHT - THUMB.0 - GRIP.0, 0.0)
        .live_offset(&live.thumb_y)
        .live_opacity(live.thumb_opacity.smooth_with(Curve::tween(0.25, Easing::EASE_IN_OUT)))
        .cursor(rune::Cursor::ResizeNs)
        .on_key_preview(move |_: &mut S, ev: &KeyEvent, tx| match ev.key {
            // Electron: Right/Down are older, Left/Up are newer (DateScrubber.tsx:279-289).
            // Rune sends +1 for both Up and Right, so consume the horizontal keys here
            // before on_step sees them.
            Key::Right => {
                keyed.seek_key(&Key::Down, tx);
                true
            }
            Key::Left => {
                keyed.seek_key(&Key::Up, tx);
                true
            }
            _ => false,
        })
        .on_step(move |_: &mut S, delta, tx| {
            // Arrow keys keep Electron's direction (DateScrubber.tsx:279-289): Left/Up
            // newer, Right/Down older. Left/Right are consumed above; Rune maps Up and
            // AccessKit Increment to +1, so the exposed value is inverted (newest = 100)
            // to keep Increment raising the reading.
            let key = if delta < 0 { Key::Down } else { Key::Up };
            stepped.seek_key(&key, tx);
        })
        .on_step_limit(move |_: &mut S, end, tx| {
            let key = if end { Key::End } else { Key::Home };
            limited.seek_key(&key, tx);
        })
        .on_focus_change_any(move |inside, tx| {
            grip_focus.focus_event(FocusEvent::Slider {
                inside,
                visible: inside && tx.focus_visible(),
            });
        })
        .on_drag_any(move |d, tx| {
            match d.phase {
                // Press-anchored drag, matching the official scrubber: the web stores a
                // grab offset at Down and seeks `offsetAtPointer(clientY - grabOffset)`
                // every move (DateScrubber.tsx:69-75, :126-134, :147). The grab offset
                // subtracts the rail's live top, so a banner inserted above the grid or a
                // resize mid-drag rebases the anchor with the pointer instead of leaving
                // it on the old rail. `dy` would ignore that shift.
                Phase::Down => {
                    // Capture the pre-press drawn centre; all phases retain row space.
                    let track_position = dragged.thumb_y.get()[1] + GRIP.1 + THUMB.1 / 2.0 - INSET;
                    d.data = drag_grab(d.window_point()[1], dragged.rail_top(), track_position);
                    dragged.transition(ThumbEvent::Grab);
                    dragged.refresh();
                }
                Phase::Move => {
                    let position = drag_track(d.window_point()[1], dragged.rail_top(), d.data);
                    dragged.seek_track(position, tx);
                    dragged.refresh();
                    // The pill tracks the scroll through lives; only a new month
                    // rebuilds its text.
                    if dragged.pill_text_current() {
                        tx.live_only();
                    }
                }
                Phase::Up => {
                    dragged.transition(ThumbEvent::Release);
                    dragged.clear_hover();
                    dragged.refresh();
                }
            }
        })
        .child(thumb);
    let mut rail = el()
        .key("scrubber")
        .pin(None, Some(0.0), Some(0.0), Some(0.0))
        .w(TRACK_WIDTH)
        .wheel_scrolls(VIEWPORT)
        .on_hover_change_any(move |inside, tx| {
            hovered.transition(ThumbEvent::Pointer(if inside {
                PointerState::Inside
            } else {
                PointerState::Outside
            }));
            if !inside {
                // Leaving clears the hover preview; dragging keeps its live-scroll preview
                // and keyboard focus keeps its own (DateScrubber.tsx `onPointerLeave`).
                hovered.clear_hover();
            }
            hovered.refresh();
            let _ = tx;
        })
        .on_pointer_move_any(move |at: PointerEvent, tx: &mut rune::Tx| {
            // Every move re-maps the pointer's place on the rail
            // (DateScrubber.tsx:140-142). Positions publish through lives; the view
            // only runs when the pill's month changes.
            if moved.is_dragging() {
                tx.live_only();
                return;
            }
            let track = (moved.height.get() - 2.0 * INSET).max(1.0);
            moved.set_hover_frac((at.y - INSET) / track);
            moved.refresh();
            if moved.pill_text_current() {
                tx.live_only();
            }
        });

    let mut dots = 0;
    let ticks: Vec<El> = live
        .ticks()
        .into_iter()
        .map(|(marker, top)| {
            if marker.year_start {
                year_tick(live, p, &marker, &top)
            } else {
                let key = format!("scrubber-dot-{dots}");
                dots += 1;
                el().key(key)
                    .a11y_hidden()
                    .absolute(TRACK_WIDTH - DOT_RIGHT - DOT, 0.0)
                    .size(DOT, DOT)
                    .live_offset(&top)
                    .radius(DOT / 2.0)
                    .fill(p.text_muted)
            }
        })
        .collect();
    if !ticks.is_empty() {
        rail = rail.child(
            el().key("scrubber-ticks")
                .absolute(0.0, 0.0)
                .live_opacity(live.tick_opacity.smooth_with(Curve::tween(0.25, Easing::EASE_IN_OUT)))
                .children(ticks),
        );
    }
    if let Some(label) = live.pill_label() {
        live.mark_pill_built(&label);
        rail = rail.child(month_pill(live, p, &label));
    } else {
        live.mark_pill_built("");
    }
    // The handle paints last so thumb presses win over the 24 px year buttons beneath it.
    rail.child(grip)
}

/// Hovering a year button or its expanded pill snaps the preview pill to that year's
/// month (`DateScrubber.tsx:218-221` `onPointerMove`).
fn hover_year(live: &ScrollLive, year: i32, month: u8, frac: f32, tx: &mut rune::Tx) {
    live.set_hover_marker(year, month, frac);
    live.refresh();
    if live.pill_text_current() {
        tx.live_only();
    }
}

/// Seeks a year marker's first month. While the strip is active, also snap the preview pill
/// to that year's month. A resting activation skips the preview: `preview()`/`pill_month()`
/// already return `None` when inactive, so this guard is defensive and leaves `hover` clean
/// for the next activation instead of storing a resting marker.
fn seek_year(live: &ScrollLive, year: i32, month: u8, frac: f32, key: Option<&str>, tx: &mut rune::Tx) {
    if live.active() {
        live.set_hover_marker(year, month, frac);
        live.refresh();
    }
    if let Some(key) = key {
        tx.scroll_key_to(key, 0.0);
    }
}

/// A year tick: a 24 × 24 button seeking the year's first month, with its 8 × 2 dash and
/// year label (DateScrubber.tsx:209-257, en-US/translation.json:529 `jump_to_date`). The
/// buttons stay mounted at rest with `pointer-events: none` semantics (`opacity: 0` skips
/// pointer hit-testing and resting pointer clicks return early), keeping the `<button>`
/// enabled in the accessibility tree so `Action::Click` seeks even when resting
/// (DateScrubber.tsx:170,185,215). The `a11y_hidden` wrapper extends the hit area across
/// the year label and its 8 px rail gap, forwards hover and seeks on press, and focuses the
/// year button; without it the label would drop hover and expose `back-to-top` underneath
/// (DateScrubber.tsx:248 sets `pointerEvents: "none"` on `.date-year-label`, letting clicks
/// fall into `.back-to-top` in FileList.tsx:931-934; improved here as a bug fix,
/// docs/parity/ledger.md). `keyboard_focus_only` records that a press must focus the year
/// button, never the wrapper.
fn year_tick(live: &ScrollLive, p: &Palette, marker: &Marker, top: &Live<[f32; 2]>) -> El {
    let (pressed, hovered, focused) = (live.clone(), live.clone(), live.clone());
    let (pill_pressed, pill_hovered) = (live.clone(), live.clone());
    let key = pressed.marker_key(marker);
    let pill_key = key.clone();
    let (year, month, frac) = (marker.year, marker.month, marker.frac);
    let year_key = format!("scrubber-year-{}", marker.year);
    let pill_focus_key = year_key.clone();
    let pill = el()
        .px(PILL_PAD.0)
        .py(PILL_PAD.1)
        .radius(PILL_RADIUS)
        .border(PILL_BORDER, p.divider)
        .fill(p.elevated)
        .box_shadow(Shadow {
            x: 0.0,
            y: 2.0,
            blur: 3.0,
            spread: 0.0,
            color: Color::BLACK.alpha(0.1),
            ..Shadow::default()
        })
        .child(text(marker.year.to_string()).font(type_::MINI).color(p.text_muted));
    el().key(year_key)
        .role("button")
        .press_on_return()
        .label(format!("Jump to {}", marker.label))
        .focusable(true)
        .absolute(TRACK_WIDTH - YEAR_BUTTON, 0.0)
        .size(YEAR_BUTTON, YEAR_BUTTON)
        .live_offset(top)
        .on_pointer_move_any(move |_, tx| hover_year(&hovered, year, month, frac, tx))
        .on_press_tx_any(move |tx| {
            // Pointer presses require an active strip (matching `pointer-events: none` at
            // rest), while AccessKit `Action::Click` / Return (`press_point().is_none()`)
            // seek unconditionally like an enabled `<button>`'s `onClick`.
            if tx.press_point().is_some() && !pressed.active() {
                return;
            }
            seek_year(&pressed, year, month, frac, key.as_deref(), tx);
        })
        .on_focus_change_any(move |inside, tx| {
            focused.focus_event(FocusEvent::Year {
                inside,
                visible: inside && tx.focus_visible(),
                year,
                month,
                frac,
            });
        })
        .child(
            el().size(YEAR_DASH.0, YEAR_DASH.1)
                .absolute(YEAR_BUTTON - 8.0 - YEAR_DASH.0, YEAR_BUTTON / 2.0)
                .fill(p.text_muted),
        )
        .child(
            el().pin(None, Some(-0.5), Some(YEAR_BUTTON), None)
                .pr(YEAR_LABEL_RIGHT - YEAR_BUTTON)
                .a11y_hidden()
                .keyboard_focus_only()
                .on_pointer_move_any(move |_, tx| hover_year(&pill_hovered, year, month, frac, tx))
                .on_press_tx_any(move |tx| {
                    if !pill_pressed.active() {
                        return;
                    }
                    seek_year(&pill_pressed, year, month, frac, pill_key.as_deref(), tx);
                    tx.focus(pill_focus_key.clone(), false);
                })
                .child(pill),
        )
}

/// The floating month pill (DateScrubber.tsx:312-328): the previewed month on
/// `background.elevatedPaper`, mounted instantly while ticks fade around it.
fn month_pill(live: &ScrollLive, p: &Palette, label: &str) -> El {
    el().key("scrubber-pill")
        .role("tooltip")
        .pin(None, Some(0.0), Some(PILL_RIGHT), None)
        .live_offset(&live.pill_y)
        .px(PILL_PAD.0)
        .py(PILL_PAD.1)
        .radius(PILL_RADIUS)
        .border(PILL_BORDER, p.divider)
        .fill(p.elevated)
        .box_shadow(Shadow {
            x: 0.0,
            y: 2.0,
            blur: 3.0,
            spread: 0.0,
            color: Color::BLACK.alpha(0.1),
            ..Shadow::default()
        })
        .transition(Transition::none())
        .child(text(label).font(type_::SMALL).color(p.text))
}

fn back_to_top(live: &ScrollLive, p: &Palette) -> El {
    let pressed = live.clone();
    el().key("back-to-top")
        .role("button")
        .press_on_return()
        .label("scroll to top")
        .focusable(true)
        .size(BACK_TO_TOP, BACK_TO_TOP)
        .pin(None, None, Some(BACK_TO_TOP_MARGIN), Some(BACK_TO_TOP_MARGIN))
        .radius(BACK_TO_TOP / 2.0)
        .center()
        .fill(p.fill_faint)
        .hover_fill(p.fill_faint_hover)
        .live_opacity(&live.back_to_top)
        .on_press_tx_any(move |tx| {
            // A retained AccessKit node can still deliver Click after the scrubber hid
            // the button; an invisible button must do nothing.
            if pressed.back_to_top.get() <= 0.5 {
                return;
            }
            tx.scroll_to(VIEWPORT, 0.0, 0.0);
            // Upstream unmounts the button at the 500 threshold; never leave keyboard
            // focus on an invisible control (FileList.tsx:967-976).
            tx.blur();
        })
        .child(icon(&icons::ARROW_UP, 24.0).color(p.text))
}
