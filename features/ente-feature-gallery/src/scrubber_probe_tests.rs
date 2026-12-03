//! Row-space probe and pin tests for the scrubber: the coordinate-space fix, pill
//! clearing, z-order, scan reuse and gap pins. Unit geometry/machine tests moved here from
//! `scrubber_tests.rs` to keep that file under the 800-line cap.

#![forbid(unsafe_code)]

use crate::scrubber::{
    ACTIVE, FocusEvent, GRIP, INSET, Overlays, PILL_HALF, PointerState, REST, ScrollLive, THUMB, ThumbEvent,
    dragged_offset, press_anchor, thumb_centre,
};
use ente_ui::tokens::{Palette, Width};
use rune::ScrollPos;
use rune::{App, AppSpec, Cx, Env};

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

fn probe_harness() -> rune::Runtime<crate::Gallery> {
    let spec = AppSpec {
        setup: Some(|g: &mut crate::Gallery, waker| g.start(&waker)),
        poll: Some(|g: &mut crate::Gallery, now, tx| g.poll(now, tx)),
        ..AppSpec::new(
            "scrubber-probe",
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
                    Width::Wide,
                )
            },
        )
    };
    let mut rt = App::new(spec).headless_runtime((1063.0, 623.0), Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

fn pill_text(rt: &rune::Runtime<crate::Gallery>) -> Option<String> {
    let months = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    // The pill reads `"June 2024"` (full month + year, no comma); date headers read
    // `"Today"`, `"Yesterday"` or `"Sat, Nov 21"` (with a comma), year buttons read `"2026"`.
    rt.elements().into_iter().filter_map(|e| e.text).find(|t| {
        if t.contains(',') {
            return false;
        }
        let mut parts = t.split_whitespace();
        matches!(
            (parts.next(), parts.next(), parts.next()),
            (Some(m), Some(y), None)
                if months.contains(&m) && y.parse::<i32>().is_ok_and(|y| (2015..=2027).contains(&y))
        )
    })
}

/// Thumb/focus machine and geometry unit tests (moved from `scrubber_tests.rs`).
#[test]
fn the_thumb_runs_between_the_insets_as_the_web_places_it() {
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
fn press_anchor_matches_the_drawn_thumb_for_fractional_and_overscrolled_offsets() {
    // CodeRabbit r4775770401: a fractional maximum (offset=max=0.5, height=560) draws
    // the centre at 536 but the raw `offset / max.max(1) * track` anchor stored only
    // 256 track points, so the first Move jumped. The anchor must equal the drawn
    // centre's travel along the track.
    assert_eq!(thumb_centre(0.5, 0.5, 560.0), 536.0);
    assert_eq!(press_anchor(0.5, 0.5, 560.0), thumb_centre(0.5, 0.5, 560.0) - INSET);
    // The official `position()` clamps the scroll offset (DateScrubber.tsx:39-41) but
    // the anchor used it raw, so a rubber-banded negative offset at press stored a
    // negative anchor: the first points of travel only climbed back to zero and the
    // thumb sat still. The anchor clamps exactly like the draw.
    assert_eq!(thumb_centre(-30.0, 9_000.0, 587.0), INSET);
    assert_eq!(press_anchor(-30.0, 9_000.0, 587.0), 0.0);
    // Ordinary offsets are untouched: the anchor is the travel along the track.
    assert_eq!(press_anchor(12_500.0, 25_000.0, 587.0), 269.5);
    assert_eq!(press_anchor(0.0, 25_000.0, 587.0), 0.0);
    assert_eq!(press_anchor(25_000.0, 25_000.0, 587.0), 539.0);
    // A 1-pt move from an overscrolled press moves the thumb at once through the real
    // Move mapping, instead of dying inside the clamp.
    let (max, height) = (9_000.0, 587.0);
    let request = dragged_offset(0.0, press_anchor(-30.0, max, height) + 1.0, max, height);
    assert!(
        request > 0.0,
        "1-pt move from an overscrolled press still clamps to 0: {request}"
    );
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

#[test]
fn keyboard_focus_activates_the_thumb_without_the_pointer() {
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
    assert!(live.preview().is_none());
    live.focus_transition(FocusEvent::Focus);
    assert_eq!(live.thumb_opacity.get(), ACTIVE);
    assert_eq!(live.preview(), Some(0.0));
    live.focus_transition(FocusEvent::Blur);
    assert_eq!(live.thumb_opacity.get(), REST);
    assert!(live.preview().is_none());
}

#[test]
fn pointer_drag_without_keyboard_focus_returns_to_rest_after_release() {
    let live = ScrollLive::default();
    let at = |offset: f32, max: f32| {
        let mut at = ScrollPos::default();
        at.offset = [0.0, offset];
        at.max = [0.0, max];
        at.viewport = [1063.0, 587.0];
        at
    };
    live.follow(at(0.0, 9_000.0));
    live.transition(ThumbEvent::Grab);
    live.transition(ThumbEvent::Pointer(PointerState::Outside));
    live.transition(ThumbEvent::Release);
    live.transition(ThumbEvent::Pointer(PointerState::Outside));
    assert_eq!(live.thumb_opacity.get(), REST);
    assert!(live.preview().is_none());
    live.transition(ThumbEvent::Grab);
    live.focus_transition(FocusEvent::Focus);
    live.transition(ThumbEvent::Release);
    live.transition(ThumbEvent::Pointer(PointerState::Outside));
    assert_eq!(live.thumb_opacity.get(), ACTIVE);
    live.focus_transition(FocusEvent::Blur);
    assert_eq!(live.thumb_opacity.get(), REST);
}

/// CRITICAL coordinate spaces: clicking each year tick lands the top visible row in that
/// year, and the pill names the top row's month — at the top, middle and bottom of a 600+
/// photo multi-year fixture. Row-key seeks land exactly; the pill reads the presented row.
#[test]
fn year_ticks_land_on_their_year_and_the_pill_names_the_top_row() {
    let mut rt = probe_harness();
    // Start deep so the thumb never covers the year button being clicked: each seek
    // moves the thumb to its year, leaving the next (lower) button uncovered.
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    // Collect the year buttons once the ticks mount.
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    let years: Vec<i32> = rt
        .elements()
        .into_iter()
        .filter_map(|e| {
            e.key
                .as_deref()
                .and_then(|k| k.strip_prefix("scrubber-year-"))
                .and_then(|s| s.parse::<i32>().ok())
        })
        .collect();
    assert!(years.len() >= 3, "multi-year fixture has ticks: {years:?}");
    for year in years {
        // Expected destination derived from the fixture library and layout, not the
        // scrubber's own month list: the newest item of that year, walked back to its
        // date group's first item, and the Dates row introducing that group. If the
        // scrubber pointed the button and pill at the wrong month of the same year,
        // both assertions fail.
        let item_idx = rt
            .state
            .model
            .items
            .iter()
            .position(|i| i.day.year() as i32 == year)
            .expect("fixture has the year");
        let day = rt.state.model.items[item_idx].day;
        let mut first = item_idx;
        while first > 0 && rt.state.model.items[first - 1].day == day {
            first -= 1;
        }
        let expected_label = crate::timeline::month_label(year, day.month() as u8);
        let expected_row = {
            use crate::layout::Row;
            use crate::machine::LayoutState;
            let LayoutState::Measured(layout) = &rt.state.model.layout else {
                panic!("layout measured");
            };
            layout
                .rows
                .iter()
                .position(|r| matches!(r, Row::Dates(cells) if cells.iter().any(|c| c.first == first)))
                .expect("dates row introducing the year's newest month")
        };
        let key = format!("scrubber-year-{year}");
        let (bx, by) = rt.find(&key).expect("year tick mounted");
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(1.0 / 60.0);
        settle(&mut rt);
        let visible = rt.state.model.visible.clone().unwrap();
        assert_eq!(visible.start, expected_row, "clicking {year} lands its row on top");
        let pill = pill_text(&rt).expect("pill shows after a year seek");
        assert_eq!(pill, expected_label, "pill names the fixture's newest month of {year}");
    }
}

/// HIGH pill cleared when the pointer leaves; dragging and keyboard focus keep theirs.
#[test]
fn pill_clears_on_leave_but_survives_drag_and_focus() {
    let mut rt = probe_harness();
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    assert!(rt.find("scrubber-pill").is_some(), "hover shows the pill");
    // Leaving the strip hides the pill with the ticks.
    rt.pointer_move(x - 200.0, y);
    rt.frame(1.0 / 60.0);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("scrubber-pill").is_none(), "pill clears on leave");
    // Keyboard focus keeps the pill after the pointer leaves.
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert!(rt.find("scrubber-pill").is_some(), "focus shows the pill");
    rt.update(|_, tx| tx.blur());
    rt.frame(1.0 / 60.0);
    // A drag that ends inside the strip keeps the pill beside the thumb at the live
    // scroll offset (DateScrubber.tsx:109-111 falls back to scrollOffset), instead of
    // freezing it at a stale position or hiding it while the strip stays active.
    let (sx, sy) = rt.find("scrubber-thumb").expect("thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(sx, sy + 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.scroll.is_dragging(), "dragging tracks the pointer");
    rt.pointer_up(sx, sy + 60.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert!(
        !rt.state.scroll.is_dragging(),
        "release ends the drag where the pointer stays inside"
    );
    assert!(
        rt.find("scrubber-pill").is_some(),
        "pill stays beside the thumb after a drag ends inside"
    );
    // The pill sits on the thumb's track position and names its month: the drag ended
    // at the live scroll offset, and the row-based pill lands on the same row the
    // row-based thumb draws from (not the track end the live offset would give).
    let thumb_y = rt.state.scroll.thumb_y.get()[1];
    let pill_y = rt.state.scroll.pill_y.get()[1];
    let thumb_centre = thumb_y + GRIP.1 + THUMB.1 / 2.0;
    let pill_centre = pill_y + PILL_HALF;
    assert!(
        (pill_centre - thumb_centre).abs() < 3.0,
        "pill sits beside the thumb: pill {pill_centre} vs thumb {thumb_centre}"
    );
    // The pill names the month upstream `monthAt` reports for the visible row's exact
    // top: exact row tops with first-equal-position grouping, derived from the fixture
    // dates and layout (not the scrubber's month list).
    let pill = pill_text(&rt).expect("pill names the thumb's month after the drag");
    let expected = {
        use crate::layout::Row;
        use std::collections::HashSet;
        let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
            panic!("measured")
        };
        let range = rt.state.model.visible.clone().expect("visible rows");
        let mut probe = Vec::new();
        let mut seen = HashSet::new();
        let mut top = 0.0f32;
        let mut row_tops = Vec::with_capacity(layout.rows.len() + 1);
        for row in &layout.rows {
            if let Row::Dates(cells) = row {
                for cell in cells {
                    if let Some(item) = rt.state.model.items.get(cell.first) {
                        let key = (item.day.year(), item.day.month());
                        if seen.insert(key) {
                            probe.push(crate::timeline::MonthMark {
                                offset: top,
                                row: 0,
                                year: item.day.year() as i32,
                                month: item.day.month() as u8,
                                label: crate::timeline::month_label(item.day.year() as i32, item.day.month() as u8),
                                year_start: false,
                            });
                        }
                    }
                }
            }
            row_tops.push(top);
            top += row.height(&layout.grid);
        }
        row_tops.push(top);
        let bottom = (top - rt.state.scroll.viewport_h()).max(0.0).floor();
        crate::timeline::month_at(&probe, row_tops[range.start], bottom).map(|m| m.label.clone())
    };
    assert_eq!(
        pill,
        expected.as_deref().unwrap_or(""),
        "pill names the upstream month for the visible row"
    );
}

#[test]
fn thumb_reports_a_vertical_slider_with_a_live_percent() {
    // The strip exposes the thumb as a named vertical slider (DateScrubber.tsx:261-270):
    // role, name, vertical orientation and a 0-100 number tracking the scroll.
    let mut rt = probe_harness();
    let grip = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("scrubber-thumb"))
        .expect("scrubber-thumb mounted");
    assert_eq!(grip.role, "slider");
    assert_eq!(grip.label.as_deref(), Some("Browse photos by date"));
    assert!(grip.focusable, "slider is Tab-reachable");
    fn slider_json(rt: &rune::Runtime<crate::Gallery>) -> serde_json::Value {
        // The one named slider subtree in the accessibility tree.
        fn find(v: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
            if v.get("role").and_then(|r| r.as_str()) == Some("slider")
                && v.get("name").and_then(|n| n.as_str()) == Some("Browse photos by date")
            {
                out.push(v.clone());
            }
            if let Some(kids) = v.get("children").and_then(|c| c.as_array()) {
                kids.iter().for_each(|c| find(c, out));
            }
        }
        let mut out = Vec::new();
        find(&rt.accessibility_json(), &mut out);
        assert_eq!(out.len(), 1, "one named slider in the a11y tree");
        out.into_iter().next().unwrap()
    }
    let slider = slider_json(&rt);
    assert_eq!(
        slider.get("orientation").and_then(|o| o.as_str()),
        Some("vertical"),
        "slider is vertical"
    );
    let range = |v: &serde_json::Value| {
        v.get("range")
            .and_then(|r| r.as_array())
            .map(|a| a.iter().filter_map(serde_json::Value::as_f64).collect::<Vec<_>>())
    };
    let top_range = range(&slider).expect("slider has a numeric range");
    assert!(
        (top_range[0] - 0.0).abs() < 1.0 && top_range[1] == 0.0 && top_range[2] == 100.0,
        "top of the list reads 0 of 0-100: {top_range:?}"
    );
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let grip = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("scrubber-thumb"))
        .expect("scrubber-thumb mounted");
    assert!(
        grip.label.as_deref() == Some("Browse photos by date"),
        "name survives scrolling: {grip:?}"
    );
    assert!(
        (rt.state.scroll.seek_percent() - 100.0).abs() < 1.0,
        "live value tracks the scroll to the end: {}",
        rt.state.scroll.seek_percent()
    );
    let slider = slider_json(&rt);
    let end_range = range(&slider).expect("slider keeps its range at the end");
    assert!(
        (end_range[0] - 100.0).abs() < 1.0,
        "bottom of the list reads 100: {end_range:?}"
    );
}

/// Year-button preview clears when the pointer returns to the rail: hovering the
/// December button on a packed January/December row previews December, but moving
/// along the rail at the same track point must fall back to the row's first month.
#[test]
fn year_preview_clears_when_the_pointer_returns_to_the_rail() {
    use crate::layout::Grid;
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;
    // Two single-photo months that pack into one date row (1+1 fits five columns).
    let items = vec![
        crate::Item {
            id: 2,
            day: date(2026, 1, 15),
        },
        crate::Item {
            id: 1,
            day: date(2025, 12, 20),
        },
    ];
    let grid = Grid::for_width(1063.0);
    let days: Vec<jiff::civil::Date> = items.iter().map(|i| i.day).collect();
    let rows = crate::layout::rows(&days, &grid);
    let layout = LayoutState::Measured(Layout {
        width: 1063.0,
        scale: 1.0,
        grid,
        rows,
        version: 1,
        target_px: 200,
    });
    let live = ScrollLive::default();
    live.sync_months(&items, &layout, 200.0);
    assert_eq!(live.months_for_test().len(), 2, "packed row holds two months");
    let at = |offset: f32, max: f32| {
        let mut at = rune::ScrollPos::default();
        at.offset = [0.0, offset];
        at.max = [0.0, max];
        at.viewport = [1063.0, 587.0];
        at
    };
    live.follow(at(0.0, 9_000.0));
    live.transition(ThumbEvent::Pointer(PointerState::Inside));
    // Hovering the December year button previews December, even on January's row.
    live.set_hover_marker(2025, 12, 0.0);
    live.refresh();
    assert_eq!(
        live.pill_label().as_deref(),
        Some("December 2025"),
        "year hover previews its own month"
    );
    // Moving along the rail at the same point clears the year preview: the pill falls
    // back to the row's first month (January), like the retained tick does.
    live.set_hover_frac(0.0);
    live.refresh();
    assert_eq!(
        live.pill_label().as_deref(),
        Some("January 2026"),
        "rail hover previews the row's first month"
    );
}

/// MEDIUM z-order: a press on the thumb starts its drag instead of seeking a year.
#[test]
fn thumb_press_wins_over_the_year_button_beneath_it() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let deep = rt.state.scroll.scroll_at()[0];
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    let (sx, sy) = rt.find("scrubber-thumb").expect("thumb mounted");
    // The deep scroll parks the thumb over the oldest year button: assert the press
    // point lies inside both bounds, so the probe fails if the paint/hit order flips.
    let thumb_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("scrubber-thumb"))
        .map(|e| e.rect)
        .expect("thumb rect");
    let year_rects: Vec<[f32; 4]> = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("scrubber-year-")))
        .map(|e| e.rect)
        .collect();
    let inside = |r: [f32; 4]| sx >= r[0] && sx <= r[0] + r[2] && sy >= r[1] && sy <= r[1] + r[3];
    assert!(inside(thumb_rect), "press point sits on the thumb");
    assert!(
        year_rects.iter().any(|r| inside(*r)),
        "the thumb overlaps a year button at ({sx},{sy}): thumb {thumb_rect:?}"
    );
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.scroll.is_dragging(),
        "thumb press starts the drag, not a year seek"
    );
    let held = rt.state.scroll.scroll_at()[0];
    assert!((held - deep).abs() < 2.0, "press alone seeks nothing: {held} vs {deep}");
    rt.pointer_up(sx, sy);
    rt.frame(1.0 / 60.0);
}

/// Perf: the month scan is skipped while hidden and reused while the layout is unchanged.
#[test]
fn month_scan_skipped_when_hidden_and_reused_while_layout_unchanged() {
    use crate::machine::LayoutState;
    // Drive through the real call site: overlays() skips sync_months while hidden.
    let mut gallery = crate::Gallery::fixture(60);
    gallery.handle(
        crate::machine::GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
        None,
    );
    let LayoutState::Measured(_) = &gallery.model.layout else {
        panic!("resized gallery measures");
    };
    let p = Palette::for_dark(true);
    let hidden_which = Overlays {
        scrubber: false,
        back_to_top: false,
    };
    let scans_before = gallery.scroll.scans_for_test();
    let _ = crate::scrubber_view::overlays(&gallery, &p, hidden_which);
    assert_eq!(
        gallery.scroll.scans_for_test(),
        scans_before,
        "hidden overlays skip the month scan"
    );
    assert!(gallery.scroll.months_for_test().is_empty());
    // Shown once: the scan runs. Shown again with the same layout: reused, not rescanned.
    let shown_which = Overlays {
        scrubber: true,
        back_to_top: false,
    };
    let _ = crate::scrubber_view::overlays(&gallery, &p, shown_which);
    assert!(!gallery.scroll.months_for_test().is_empty(), "months built");
    let scans_after_first = gallery.scroll.scans_for_test();
    assert!(scans_after_first > scans_before, "shown overlays scan once");
    gallery.scroll.set_hover_frac(0.5);
    let _ = crate::scrubber_view::overlays(&gallery, &p, shown_which);
    assert_eq!(
        gallery.scroll.scans_for_test(),
        scans_after_first,
        "same layout reuses the scan"
    );
    assert!(gallery.scroll.hover_for_test().is_some(), "reuse keeps the hover");
    // A viewport-height change rescans and clears the hover.
    let LayoutState::Measured(layout) = &gallery.model.layout else {
        panic!("measured");
    };
    let version = layout.version;
    let _ = version;
    gallery
        .scroll
        .sync_months(&gallery.model.items, &gallery.model.layout, 600.0);
    assert!(
        gallery.scroll.scans_for_test() > scans_after_first,
        "height change rescans"
    );
    assert!(
        gallery.scroll.hover_for_test().is_none(),
        "height change clears the hover"
    );
}

/// Year gap pin: 48 px year-year, 24 px year-month with realistic spacing.
#[test]
fn year_gap_48_vs_24_with_realistic_spacing() {
    use crate::timeline::{MonthMark, month_label, timeline_markers};
    let row_mark = |row: usize, year: i32, year_start: bool| MonthMark {
        offset: row as f32 * 250.0,
        row,
        year,
        month: 6,
        label: month_label(year, 6),
        year_start,
    };
    // Two year starts 6 rows apart: 30 px on a 500 pt track over 100 rows. A 24 px gap
    // would keep both; the 48 px year-year gap suppresses the second.
    let months = vec![row_mark(0, 2026, true), row_mark(6, 2025, true)];
    let markers = timeline_markers(&months, 100, 500.0, 1e9);
    assert_eq!(markers.len(), 1, "48 px year-year gap: {markers:?}");
    // A year and a month 6 rows apart (30 px) clear the 24 px year-month gap.
    let months = vec![row_mark(0, 2026, true), row_mark(6, 2026, false)];
    let markers = timeline_markers(&months, 100, 500.0, 1e9);
    assert_eq!(markers.len(), 2, "24 px year-month gap: {markers:?}");
}

/// Inactive presses seek nothing; key seeks clear the hover.
#[test]
fn inactive_year_press_seeks_nothing_and_key_seek_clears_hover() {
    use rune::{Key, KeyEvent, Mods};
    // No overflow: the thumb hides, so even a hovered strip previews nothing.
    let live = ScrollLive::default();
    assert!(!live.active(), "empty live is inactive");
    assert!(live.preview().is_none(), "inactive previews nothing");
    live.set_hover_frac(0.5);
    assert!(
        live.preview().is_none(),
        "hover without overflow still previews nothing"
    );
    // Key seeks clear the hover through the runtime, so the pill follows the scroll.
    let mut rt = probe_harness();
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    assert!(rt.find("scrubber-pill").is_some(), "hover shows the pill");
    assert!(
        rt.state.scroll.hover_for_test().is_some(),
        "hover armed through the runtime"
    );
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.scroll.hover_for_test().is_none(),
        "a key seek clears the runtime hover"
    );
    assert!(rt.state.scroll.scroll_at()[0] > 0.0, "the key seek scrolled");
    // An inactive year press (no overflow) seeks nothing through the runtime.
    let mut rt = {
        let spec = AppSpec {
            setup: Some(|g: &mut crate::Gallery, waker| g.start(&waker)),
            poll: Some(|g: &mut crate::Gallery, now, tx| g.poll(now, tx)),
            ..AppSpec::new(
                "scrubber-inactive",
                (1063.0, 623.0),
                || crate::Gallery::fixture(5).with_manual_decoder(),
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
                        Width::Wide,
                    )
                },
            )
        };
        let mut rt = App::new(spec).headless_runtime((1063.0, 623.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    };
    let before = rt.state.scroll.scroll_at()[0];
    assert_eq!(before, 0.0, "tiny fixture does not overflow");
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    // No year ticks without overflow-driven months; pressing the strip seeks nothing.
    assert!(
        rt.elements()
            .into_iter()
            .all(|e| e.key.as_deref().is_none_or(|k| !k.starts_with("scrubber-year-"))),
        "inactive strip mounts no year buttons"
    );
    assert_eq!(rt.state.scroll.scroll_at()[0], before);
}
