//! Row-space probe and pin tests for the scrubber: the coordinate-space fix, pill
//! clearing, z-order, scan reuse and gap pins. Unit geometry/machine tests moved here from
//! `scrubber_tests.rs` to keep that file under the 800-line cap.

#![forbid(unsafe_code)]

#[path = "scrubber_end_tests.rs"]
mod end_tests;

#[path = "scrubber_state_tests.rs"]
mod state_tests;

#[path = "scrubber_tail_tests.rs"]
mod tail_tests;

#[path = "scrubber_show_tests.rs"]
mod show_tests;

#[path = "scrubber_focus_tests.rs"]
mod focus_tests;

#[path = "scrubber_a11y_tests.rs"]
mod a11y_tests;

use crate::scrubber::{
    ACTIVE, FocusEvent, GRIP, INSET, Overlays, PILL_HALF, PointerState, REST, ScrollLive, THUMB, ThumbEvent,
    thumb_centre,
};
use ente_ui::tokens::{Palette, Width};
use rune::ScrollPos;
use rune::{App, AppSpec, Cx, Env, Key, KeyEvent, Mods};

/// Deterministic fixture settle: runs virtual frames and drains the manual decode executor
/// synchronously after each frame until layout, decodes, animations and backoff wakes are idle.
pub(super) fn settle(rt: &mut rune::Runtime<crate::Gallery>) {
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

pub(super) fn probe_harness() -> rune::Runtime<crate::Gallery> {
    probe_harness_sized("scrubber-probe", (1063.0, 623.0), fixture_600)
}

fn fixture_600() -> crate::Gallery {
    crate::Gallery::fixture(600).with_manual_decoder()
}

fn fixture_1() -> crate::Gallery {
    crate::Gallery::fixture(1).with_manual_decoder()
}

fn probe_view(g: &crate::Gallery, cx: &mut Cx<crate::Gallery>) -> rune::El {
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
        crate::selection::SelectionActions::Ready,
        Width::Wide,
    )
    // Test-only decoy: the pill helper must read the mounted pill, never a month-shaped
    // string elsewhere in the tree.
    .child(rune::text("June 2024").absolute(0.0, 0.0).opacity(0.0))
}

/// A probe at a chosen window size; the list viewport is 36 pt shorter than the window.
pub(super) fn probe_harness_sized(
    name: &'static str,
    size: (f32, f32),
    fixture: fn() -> crate::Gallery,
) -> rune::Runtime<crate::Gallery> {
    let spec = AppSpec {
        setup: Some(|g: &mut crate::Gallery, waker| g.start(&waker)),
        poll: Some(|g: &mut crate::Gallery, now, tx| g.poll(now, tx)),
        ..AppSpec::new(name, size, fixture, probe_view)
    };
    let mut rt = App::new(spec).headless_runtime(size, Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

thread_local! {
    /// The item list for the next `custom_fixture()` call on this test thread.
    static CUSTOM_ITEMS: std::cell::RefCell<Option<Vec<crate::Item>>> =
        const { std::cell::RefCell::new(None) };
}

fn custom_fixture() -> crate::Gallery {
    gallery_with(
        CUSTOM_ITEMS
            .with(|slot| slot.borrow_mut().take())
            .expect("custom items for this probe"),
    )
}

/// A probe over an explicit item list (set before the runtime starts on this thread).
pub(super) fn probe_harness_items(
    name: &'static str,
    size: (f32, f32),
    items: Vec<crate::Item>,
) -> rune::Runtime<crate::Gallery> {
    CUSTOM_ITEMS.with(|slot| *slot.borrow_mut() = Some(items));
    probe_harness_sized(name, size, custom_fixture)
}

/// A gallery over an explicit item list (the fixture calendar), for layouts whose
/// month/row geometry a test derives from its own dates.
pub(super) fn gallery_with(items: Vec<crate::Item>) -> crate::Gallery {
    crate::Gallery {
        model: crate::machine::Model::new(crate::machine::Source::Fixture, crate::fixture::calendar(), items),
        scroll: ScrollLive::default(),
        services: crate::services::Services::new(),
        opened: None,
    }
    .with_manual_decoder()
}

/// The pill's own text: the descendant of the element keyed `scrubber-pill`, never a
/// month-shaped string elsewhere in the tree.
pub(super) fn pill_text(rt: &rune::Runtime<crate::Gallery>) -> Option<String> {
    let elements = rt.elements();
    let pill = elements.iter().find(|e| e.key.as_deref() == Some("scrubber-pill"))?;
    elements
        .iter()
        .find(|e| e.path.starts_with(&(pill.path.clone() + "/")) && e.text.is_some())
        .and_then(|e| e.text.clone())
}

/// The one named slider node in the accessibility tree.
pub(super) fn slider_json(rt: &rune::Runtime<crate::Gallery>) -> serde_json::Value {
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

/// The slider's exposed `[value, min, max]` numbers.
pub(super) fn slider_range(rt: &rune::Runtime<crate::Gallery>) -> Vec<f64> {
    slider_json(rt)
        .get("range")
        .and_then(|r| r.as_array())
        .map(|a| a.iter().filter_map(serde_json::Value::as_f64).collect())
        .expect("slider has a numeric range")
}

/// The pill helper reads the mounted pill's own text, not the probe view's decoy month.
#[test]
fn pill_text_reads_only_the_mounted_pill() {
    let mut rt = probe_harness();
    assert_eq!(
        pill_text(&rt),
        None,
        "no pill at rest, even with a month-shaped decoy mounted"
    );
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    let elements = rt.elements();
    let pill = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("scrubber-pill"))
        .expect("hover shows the pill");
    assert!(
        (pill.rect[3] - 2.0 * PILL_HALF).abs() < 0.01,
        "PILL_HALF is the built pill's half-height: {} vs {}",
        pill.rect[3],
        2.0 * PILL_HALF
    );
    let own = elements
        .iter()
        .find(|e| e.path.starts_with(&(pill.path.clone() + "/")) && e.text.is_some())
        .and_then(|e| e.text.clone())
        .expect("the pill's own text");
    assert_eq!(pill_text(&rt), Some(own.clone()), "reads the pill's own descendant");
    assert_ne!(own, "June 2024", "the hovered month is not the decoy");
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
        let names = [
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
        let expected_label = format!("{} {year}", names[day.month() as usize - 1]);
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

/// HIGH pill cleared when the pointer leaves; a drag previews while down, focus keeps it.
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
    assert!(
        rt.state.scroll.hover_for_test().is_none(),
        "leave retires the hover sample"
    );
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
    // A drag previews at the live scroll row while the pointer is down; releasing
    // inside clears it, matching upstream `stopDragging` (DateScrubber.tsx:103-107,
    // :312-328): with no hoverOffset and not dragging or focused, the pill unmounts.
    let (sx, sy) = rt.find("scrubber-thumb").expect("thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(sx, sy + 60.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert!(rt.state.scroll.is_dragging(), "dragging tracks the pointer");
    assert!(rt.find("scrubber-pill").is_some(), "dragging shows the pill");
    // Rendered, not only live: the pill drawn during the drag sits on the thumb drawn
    // in the same frame.
    let elements = rt.elements();
    let rendered_thumb = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("scrubber-thumb"))
        .expect("thumb mounted during the drag");
    let rendered_pill = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("scrubber-pill"))
        .expect("pill mounted during the drag");
    let rendered_thumb_centre = rendered_thumb.rect[1] + rendered_thumb.rect[3] / 2.0;
    let rendered_pill_centre = rendered_pill.rect[1] + rendered_pill.rect[3] / 2.0;
    assert!(
        (rendered_pill_centre - rendered_thumb_centre).abs() < 1.0,
        "rendered pill sits beside the rendered thumb during the drag: \
         {rendered_pill_centre} vs {rendered_thumb_centre}"
    );
    // The pill names the month upstream `monthAt` reports for the visible row's exact
    // top: exact row tops with first-equal-position grouping, derived from the fixture
    // dates and layout with an independent search (not the production helpers).
    let pill = pill_text(&rt).expect("pill names the thumb's month during the drag");
    let expected = {
        use crate::layout::Row;
        use std::collections::HashSet;
        let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
            panic!("measured")
        };
        let range = rt.state.model.visible.clone().expect("visible rows");
        let names = [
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
                            probe.push((
                                top,
                                format!("{} {}", names[item.day.month() as usize - 1], item.day.year()),
                            ));
                        }
                    }
                }
            }
            row_tops.push(top);
            top += row.height(&layout.grid);
        }
        row_tops.push(top);
        let top_row = row_tops[range.start];
        let bottom = (top - rt.state.scroll.viewport_h()).max(0.0).floor();
        if top_row >= bottom {
            probe.last().map(|(_, label)| label.clone())
        } else {
            // Keep the first month of an offset group: packed months share a row and the
            // row preview names the first one (the oldest-month snap is the End branch).
            let idx = probe
                .iter()
                .rposition(|(offset, _)| *offset <= top_row + 1.0)
                .unwrap_or(0);
            let group = probe[idx].0;
            let first = probe.iter().position(|(offset, _)| *offset == group).unwrap_or(idx);
            Some(probe[first].1.clone())
        }
    };
    assert_eq!(
        pill,
        expected.as_deref().unwrap_or(""),
        "pill names the upstream month for the visible row"
    );
    rt.pointer_up(sx, sy + 60.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert!(
        !rt.state.scroll.is_dragging(),
        "release ends the drag where the pointer stays inside"
    );
    assert!(
        rt.find("scrubber-pill").is_none(),
        "release clears the drag preview like upstream stopDragging"
    );
    assert!(
        rt.state.scroll.hover_for_test().is_none(),
        "release retires the hover sample"
    );
    // A later scroll answer must not remount the pill without a new pointer move.
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 0.0));
    settle(&mut rt);
    assert!(
        rt.find("scrubber-pill").is_none(),
        "post-release scroll does not remount a cleared pill"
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
    let slider = slider_json(&rt);
    assert_eq!(
        slider.get("orientation").and_then(|o| o.as_str()),
        Some("vertical"),
        "slider is vertical"
    );
    let top_range = slider_range(&rt);
    assert!(
        (top_range[0] - 100.0).abs() < 1.0 && top_range[1] == 0.0 && top_range[2] == 100.0,
        "top of the list reads 100 (newest) of 0-100: {top_range:?}"
    );
    // A partial scroll publishes a fractional percentage, so two nearby month stops keep
    // distinct announced values instead of rounding together (#86).
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 50_000.0));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let partial = rt.state.scroll.aria_percent();
    assert!(partial > 1.0 && partial < 100.0, "a true partial percentage: {partial}");
    assert_ne!(partial, partial.round(), "aria-valuenow is unrounded: {partial}");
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
        (rt.state.scroll.aria_percent() - 0.0).abs() < 1.0,
        "live value tracks the scroll to the oldest end: {}",
        rt.state.scroll.aria_percent()
    );
    let slider = slider_json(&rt);
    assert!(
        (range_value(&slider) - 0.0).abs() < 1.0,
        "bottom of the list reads 0 (oldest): {slider:?}"
    );
}

fn range_value(slider: &serde_json::Value) -> f64 {
    slider
        .get("range")
        .and_then(|r| r.as_array())
        .and_then(|a| a.first())
        .and_then(serde_json::Value::as_f64)
        .expect("slider exposes its value")
}

/// The accessibility tree publishes the exact live offset, not a rounded or stale whole
/// percent: two interior samples must match `100 - offset/max*100` and differ (#72.5, #86).
#[test]
fn slider_value_exposes_the_exact_interior_offset() {
    let mut rt = probe_harness();
    let mut values = Vec::new();
    for fraction in [0.253_f32, 0.747] {
        let max = rt.state.scroll.scroll_at()[1];
        rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, max * fraction));
        rt.frame(1.0 / 60.0);
        settle(&mut rt);
        let [offset, max] = rt.state.scroll.scroll_at();
        assert!(
            offset > max * 0.1 && offset < max * 0.9,
            "the scroll lands at an interior offset: {offset} of {max}"
        );
        let expected = f64::from(100.0 - offset / max * 100.0);
        assert!(
            (expected - expected.round()).abs() > 0.01,
            "the sample must exercise rounding, not an exact integer: {expected}"
        );
        let value = range_value(&slider_json(&rt));
        assert!(
            (value - expected).abs() < 0.01,
            "the exposed value is the exact interior offset: {value} vs {expected}"
        );
        values.push(value);
    }
    assert!(
        values[0] - values[1] > 40.0,
        "the two samples differ by the quarter of the range: {values:?}"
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
            owner_id: 0,
            id: 2,
            creation_time: 2,
            day: date(2026, 1, 15),
            kind: crate::FileKind::Image,
        },
        crate::Item {
            owner_id: 0,
            id: 1,
            creation_time: 1,
            day: date(2025, 12, 20),
            kind: crate::FileKind::Image,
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
