//! Input continuity probes through the mounted scrubber.
#![forbid(unsafe_code)]
use crate::scrubber_probe_tests::{probe_harness, probe_harness_items, settle};
use rune::{Key, KeyEvent, Mods};

fn slider_value(rt: &rune::Runtime<crate::Gallery>) -> f64 {
    fn find(v: &serde_json::Value) -> Option<f64> {
        if v.get("role").and_then(|r| r.as_str()) == Some("slider")
            && v.get("name").and_then(|n| n.as_str()) == Some("Browse photos by date")
        {
            return v
                .get("range")
                .and_then(|r| r.as_array())
                .and_then(|a| a.first())
                .and_then(serde_json::Value::as_f64);
        }
        v.get("children")
            .and_then(|c| c.as_array())
            .and_then(|kids| kids.iter().find_map(find))
    }
    find(&rt.accessibility_json()).expect("the named slider's exposed value")
}

fn centre(rt: &rune::Runtime<crate::Gallery>, key: &str) -> f32 {
    let e = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap();
    e.rect[1] + e.rect[3] / 2.0
}

fn pill_text(rt: &rune::Runtime<crate::Gallery>) -> String {
    let elements = rt.elements();
    let pill = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("scrubber-pill"))
        .unwrap();
    elements
        .iter()
        .find(|e| e.path.starts_with(&(pill.path.clone() + "/")) && e.text.is_some())
        .and_then(|e| e.text.clone())
        .expect("pill's own text")
}

fn year_destination(rt: &rune::Runtime<crate::Gallery>, year: i32) -> (usize, String) {
    let items = &rt.state.model.items;
    let idx = items.iter().position(|i| i.day.year() as i32 == year).unwrap();
    let day = items[idx].day;
    let first = items.iter().position(|i| i.day == day).unwrap();
    let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
        panic!("measured")
    };
    let row = layout
        .rows
        .iter()
        .position(|r| {
            matches!(r, crate::layout::Row::Dates(cells)
        if cells.iter().any(|c| c.first == first))
        })
        .unwrap();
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
    (row, format!("{} {year}", months[day.month() as usize - 1]))
}

#[test]
fn end_press_move_release_preserves_the_displayed_position() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::End,
        mods: Mods::default(),
    });
    settle(&mut rt);
    let before = centre(&rt, "scrubber-thumb");
    let elements = rt.elements();
    let rail = elements.iter().find(|e| e.key.as_deref() == Some("scrubber")).unwrap();
    assert!(
        (before - (rail.rect[1] + rail.rect[3] - crate::scrubber::INSET)).abs() < 1.0,
        "End must place the thumb at the shared track endpoint"
    );
    assert!(
        (centre(&rt, "scrubber-pill") - before).abs() < 1.0,
        "focused pill before Down"
    );
    let offset = rt.state.scroll.scroll_at()[0];
    let (x, y) = rt.find("scrubber-thumb").unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    assert!(
        (centre(&rt, "scrubber-thumb") - before).abs() < 0.1,
        "Down moved the thumb"
    );
    assert_eq!(rt.state.scroll.scroll_at()[0], offset, "Down sought without movement");
    rt.pointer_move(x, y - 60.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert!(rt.state.scroll.scroll_at()[0] < offset);
    let held = centre(&rt, "scrubber-thumb");
    assert!(
        (centre(&rt, "scrubber-pill") - held).abs() < 1.0,
        "held pill separated during Move"
    );
    rt.pointer_up(x, y - 60.0);
    settle(&mut rt);
    assert!((centre(&rt, "scrubber-thumb") - held).abs() < 0.1, "Up moved the thumb");
    assert!(
        (centre(&rt, "scrubber-pill") - held).abs() < 1.0,
        "the keyboard-focused pill stays beside the thumb after release"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("scrubber-thumb") && e.focused),
        "an already-focused slider keeps keyboard focus through a pointer drag"
    );
}

#[test]
fn focused_end_pill_uses_the_displayed_thumb_position() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::End,
        mods: Mods::default(),
    });
    settle(&mut rt);
    assert!(
        (centre(&rt, "scrubber-pill") - centre(&rt, "scrubber-thumb")).abs() < 1.0,
        "focused pill must stay beside the displayed thumb"
    );
}

#[test]
fn year_button_keyboard_activation_keeps_focus_and_seeks_its_named_month() {
    for activation in [Key::Enter, Key::Text(" ".into())] {
        let mut rt = probe_harness();
        rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
        settle(&mut rt);
        rt.update(|_, tx| tx.focus("scrubber-year-2025", true));
        settle(&mut rt);
        let button = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("scrubber-year-2025"))
            .unwrap();
        assert!(button.focused);
        let (expected_row, expected) = year_destination(&rt, 2025);
        assert_eq!(pill_text(&rt), expected, "focus previews the fixture month");
        rt.key(KeyEvent {
            key: activation,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("scrubber-year-2025") && e.focused)
        );
        assert_eq!(
            rt.state.model.visible.as_ref().unwrap().start,
            expected_row,
            "keyboard activation seeks the fixture's exact date row"
        );
        assert_eq!(pill_text(&rt), expected, "the pill itself names the fixture month");
    }
}

#[test]
fn back_to_top_keyboard_activation_returns_home_and_releases_focus() {
    for activation in [Key::Enter, Key::Text(" ".into())] {
        let mut rt = probe_harness();
        rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
        settle(&mut rt);
        rt.update(|_, tx| tx.focus("back-to-top", true));
        rt.frame(1.0 / 60.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("back-to-top") && e.focused)
        );
        rt.key(KeyEvent {
            key: activation,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert_eq!(rt.state.model.visible.as_ref().unwrap().start, 0);
        assert!(rt.state.scroll.scroll_at()[0] < 1.0);
        assert!(
            rt.elements().iter().all(|e| !e.focused),
            "the hidden button must not keep keyboard focus"
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("back-to-top") && e.opacity == 0.0)
        );
    }
}

#[test]
fn hovered_pill_tracks_the_pointer_not_the_month_start() {
    use crate::layout::Grid;
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;
    // One month only: hovering near the bottom first positions the pill at the
    // pointer fraction. It must stay there, not jump to the row that introduces the
    // month (DateScrubber.tsx positions the pill at `position(previewOffset)`).
    let items = vec![
        crate::Item {
            id: 3,
            creation_time: 3,
            day: date(2026, 5, 20),
            kind: crate::FileKind::Image,
        },
        crate::Item {
            id: 2,
            creation_time: 2,
            day: date(2026, 5, 20),
            kind: crate::FileKind::Image,
        },
        crate::Item {
            id: 1,
            creation_time: 1,
            day: date(2026, 5, 20),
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
    let live = crate::scrubber::ScrollLive::default();
    live.sync_months(&items, &layout, 587.0);
    assert_eq!(live.months_for_test().len(), 1, "single-month library");
    let view_h = 587.0f32;
    let mut at = rune::ScrollPos::default();
    at.offset = [0.0, 0.0];
    at.max = [0.0, 9_000.0];
    at.viewport = [1063.0, view_h];
    live.follow(at);
    live.transition(crate::scrubber::ThumbEvent::Pointer(
        crate::scrubber::PointerState::Inside,
    ));
    live.set_hover_frac(0.9);
    live.refresh();
    let track = (view_h - 2.0 * crate::scrubber::INSET).max(1.0);
    let pill_y = live.pill_y.get()[1];
    assert!(
        (pill_y - (crate::scrubber::INSET + 0.9 * track - crate::scrubber::PILL_HALF)).abs() < 1.0,
        "pill stays at the pointer fraction: {pill_y}"
    );
}

#[test]
fn resting_year_pointer_click_is_ignored_while_accessibility_click_seeks() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    settle(&mut rt);
    let before = rt.state.scroll.scroll_at()[0];
    // At rest (`opacity: 0`), pointer presses over the hidden year tick fall through
    // without seeking, matching `pointer-events: none` (DateScrubber.tsx:170). This half
    // pins the opacity hit floor (a resting tick is not hit at all, Rune hit.rs:561); the
    // press gate itself is pinned by the AccessKit half below.
    let (bx, by) = rt.find("scrubber-year-2026").unwrap();
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    settle(&mut rt);
    assert_eq!(
        rt.state.scroll.scroll_at()[0],
        before,
        "resting pointer click must seek nothing"
    );

    // While the ticks fade out (`!active()`), AccessKit Click still activates the
    // mounted `<button>` (DateScrubber.tsx:209-258) without showing a stray pill.
    let (x, y) = rt.find("scrubber").unwrap();
    rt.pointer_move(x, y);
    settle(&mut rt);
    rt.pointer_move(x - 200.0, y);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.scroll.active());

    let (expected_row, expected) = year_destination(&rt, 2026);
    assert!(rt.accessibility_action("scrubber-year-2026", rune::accesskit::Action::Click, None));
    settle(&mut rt);
    assert_eq!(rt.state.model.visible.as_ref().unwrap().start, expected_row);
    assert!(rt.find("scrubber-pill").is_none());
    assert!(rt.elements().iter().all(|e| !e.focused));

    let (x, y) = rt.find("scrubber").unwrap();
    rt.pointer_move(x, y);
    settle(&mut rt);
    assert!(rt.state.scroll.active());
    assert_ne!(
        pill_text(&rt),
        expected,
        "rail enter previews pointer position, not a stale 2026 marker"
    );
    assert!(rt.accessibility_action("scrubber-year-2026", rune::accesskit::Action::Click, None));
    settle(&mut rt);
    assert_eq!(rt.state.model.visible.as_ref().unwrap().start, expected_row);
    assert_eq!(pill_text(&rt), expected);
    assert!(rt.elements().iter().all(|e| !e.focused));
}

/// End can show a tile row whose header is the last reachable month; ArrowUp must first
/// seek that header, not jump past it to the previous month (timeline.ts:77-83).
#[test]
fn up_from_end_reaches_the_last_month_start_before_the_maximum() {
    use jiff::civil::date;
    let mut items = Vec::new();
    let mut id = 26i64;
    for _ in 0..15 {
        items.push(crate::Item {
            id,
            creation_time: id,
            day: date(2026, 11, 1),
            kind: crate::FileKind::Image,
        });
        id -= 1;
    }
    for _ in 0..10 {
        items.push(crate::Item {
            id,
            creation_time: id,
            day: date(2026, 10, 1),
            kind: crate::FileKind::Image,
        });
        id -= 1;
    }
    items.push(crate::Item {
        id,
        creation_time: id,
        day: date(2026, 9, 1),
        kind: crate::FileKind::Image,
    });
    let mut rt = super::probe_harness_items("scrubber-end-months", (1063.0, 623.0), items);
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::End,
        mods: Mods::default(),
    });
    settle(&mut rt);

    // Month rows from the fixture's own dates and the laid-out Dates rows.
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
    let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
        panic!("measured")
    };
    let mut months: Vec<(String, usize)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (idx, item) in rt.state.model.items.iter().enumerate() {
        let key = (item.day.year(), item.day.month());
        if !seen.insert(key) {
            continue;
        }
        let row = layout
            .rows
            .iter()
            .position(|r| {
                matches!(r, crate::layout::Row::Dates(cells)
                    if cells.iter().any(|c| c.first == idx))
            })
            .expect("dates row introducing the month");
        months.push((
            format!("{} {}", names[item.day.month() as usize - 1], item.day.year()),
            row,
        ));
    }
    let start = rt.state.model.visible.as_ref().unwrap().start;
    let (label, row) = months
        .iter()
        .rev()
        .find(|(_, row)| *row < start)
        .expect("a month starts above the End viewport");
    assert!(
        *row < start,
        "End starts on a tile row after the last reachable header: start {start}, month row {row}"
    );
    assert_eq!(label, "October 2026", "fixture's last header above the End viewport");
    assert_eq!(
        pill_text(&rt),
        "September 2026",
        "End snaps the pill to the oldest month, not the viewport's top row"
    );

    rt.key(KeyEvent {
        key: Key::Up,
        mods: Mods::default(),
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        *row,
        "Up from End lands on the last reachable month header, not the one before it"
    );
    assert_eq!(pill_text(&rt), *label, "the pill names that header's month");
    rt.key(KeyEvent {
        key: Key::Up,
        mods: Mods::default(),
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        months[0].1,
        "the next Up steps to the newer month"
    );
    assert_eq!(pill_text(&rt), months[0].0);
}

/// A pointer press at End without travel must keep the thumb and pill exactly where they
/// were drawn before the press (the old offset-space jump).
#[test]
fn pointer_press_at_end_without_travel_keeps_the_drawn_thumb_and_pill() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let (x, y) = rt.find("scrubber-thumb").expect("thumb mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let before_thumb = centre(&rt, "scrubber-thumb");
    let before_pill = centre(&rt, "scrubber-pill");
    let before_offset = rt.state.scroll.scroll_at()[0];
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.scroll.is_dragging(), "press starts the drag");
    assert!(
        (centre(&rt, "scrubber-thumb") - before_thumb).abs() < 0.1,
        "Down moved the thumb without travel"
    );
    assert!(
        (centre(&rt, "scrubber-pill") - before_pill).abs() < 0.1,
        "Down moved the pill without travel"
    );
    assert_eq!(
        rt.state.scroll.scroll_at()[0],
        before_offset,
        "Down sought without travel"
    );
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert!(
        (centre(&rt, "scrubber-thumb") - before_thumb).abs() < 0.1,
        "Up moved the thumb without travel"
    );
    assert!(rt.find("scrubber-pill").is_none(), "release clears the pointer preview");
}

/// Upstream year ticks are `<button>`s, so a pointer press focuses the pressed button
/// (only the handle calls `preventDefault`); the focus preview then names its month.
#[test]
fn pointer_press_on_a_year_button_focuses_it_and_seeks() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    settle(&mut rt);
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    let (expected_row, expected) = year_destination(&rt, 2024);
    let (bx, by) = rt.find("scrubber-year-2024").expect("2024 tick mounted");
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    settle(&mut rt);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("scrubber-year-2024") && e.focused),
        "a pointer press focuses the year button like the upstream <button>"
    );
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        expected_row,
        "the focused year button seeks its month"
    );
    assert_eq!(pill_text(&rt), expected);
    assert!(rt.state.scroll.scroll_at()[0] > 500.0, "the 2024 jump is past 500");
    // Pointer focus on the year is not `:focus-visible`: after the pointer leaves, the
    // pill clears and Back to top returns (upstream hides it for focus-visible only).
    rt.pointer_move(x - 200.0, y);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("scrubber-year-2024") && e.focused),
        "pointer focus stays on the year button"
    );
    assert!(
        rt.find("scrubber-pill").is_none(),
        "a focused year with no hover sample does not borrow the slider preview"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("back-to-top") && e.opacity == 1.0),
        "pointer focus does not keep Back to top hidden"
    );
}

/// AccessKit's native Increment action must step the same month stop as ArrowUp.
#[test]
fn accesskit_increment_steps_the_slider_one_month() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
        panic!("measured")
    };
    let first_month_row = layout
        .rows
        .iter()
        .position(|r| matches!(r, crate::layout::Row::Dates(_)))
        .expect("first month header");
    // The next stop is the next distinct month in the fixture items, located in the
    // laid-out date rows: neither `build_months` nor a prior seek defines the expectation,
    // so an omitted month fails the exact-row assertions.
    let items = &rt.state.model.items;
    let first_day = items.first().expect("fixture items").day;
    let first_month = (first_day.year(), first_day.month());
    let deeper = layout
        .rows
        .iter()
        .enumerate()
        .skip(first_month_row + 1)
        .find_map(|(i, row)| {
            let crate::layout::Row::Dates(cells) = row else {
                return None;
            };
            let item = cells.first().and_then(|c| items.get(c.first))?;
            ((item.day.year(), item.day.month()) != first_month).then_some(i)
        })
        .expect("another month row");
    let newest = slider_value(&rt);
    assert!((newest - 100.0).abs() < 1.0, "newest reads 100: {newest}");
    // One keyboard step older, then the native Increment steps newer again.
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::default(),
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        deeper,
        "Down reaches exactly the next month row"
    );
    let older = slider_value(&rt);
    assert!(older < newest, "moving older lowers the exposed value: {older}");
    assert!(
        rt.accessibility_action("scrubber-thumb", rune::accesskit::Action::Increment, None),
        "the slider exposes Increment"
    );
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        first_month_row,
        "Increment returns to the newer month row"
    );
    let newer = slider_value(&rt);
    assert!(newer > older, "Increment raises the exposed value: {newer} vs {older}");
    // Native Decrement moves older and lowers the value.
    assert!(
        rt.accessibility_action("scrubber-thumb", rune::accesskit::Action::Decrement, None),
        "the slider exposes Decrement"
    );
    settle(&mut rt);
    let decremented = slider_value(&rt);
    assert!(
        decremented < newer,
        "Decrement lowers the exposed value: {decremented} vs {newer}"
    );
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        deeper,
        "Decrement reaches exactly the next month row, not a skip"
    );
}

fn find_a11y_node<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if v.get("key").and_then(serde_json::Value::as_str) == Some(key) {
        return Some(v);
    }
    v.get("children")
        .and_then(serde_json::Value::as_array)
        .and_then(|kids| kids.iter().find_map(|kid| find_a11y_node(kid, key)))
}

#[test]
fn a11y_click_on_resting_year_marker_seeks_like_pointer() {
    let mut rt = probe_harness();
    let (expected_row, expected_label) = year_destination(&rt, 2025);
    let tree = rt.accessibility_json();
    let node = find_a11y_node(&tree, "scrubber-year-2025").expect("2025 a11y node");
    assert_eq!(node.get("role").and_then(serde_json::Value::as_str), Some("button"));
    assert_eq!(
        node.get("name").and_then(serde_json::Value::as_str),
        Some(format!("Jump to {expected_label}").as_str())
    );
    let actions: Vec<&str> = node
        .get("actions")
        .and_then(serde_json::Value::as_array)
        .map(|a| a.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    assert!(actions.contains(&"click"), "year button exposes click: {actions:?}");

    assert!(!rt.state.scroll.active(), "scrubber starts resting");
    assert!(
        rt.accessibility_action("scrubber-year-2025", rune::accesskit::Action::Click, None),
        "a11y Click queues on resting year button"
    );
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        expected_row,
        "a11y Click while resting seeks to 2025 just like a pointer click"
    );
    assert!(slider_value(&rt) < 100.0, "slider value leaves top");
    assert!(
        rt.find("scrubber-pill").is_none(),
        "resting a11y click shows no stray pill"
    );
    assert!(
        rt.elements().iter().all(|e| !e.focused),
        "a11y Click does not steal focus"
    );
}

#[test]
fn clicking_expanded_year_pill_does_not_reset_to_top() {
    use jiff::civil::date;

    // Multi-year 406-item library (years 2020..=2026) shaped so 2021 sits in the lower
    // track where back-to-top (40x40 at right:24, bottom:24) overlaps the year label pill
    // (right:32), matching the smoke-run failure geometry.
    let mut items = Vec::new();
    let mut next_id = 406i64;
    let mut push_year = |year: i16, month: i8, count: usize| {
        for _ in 0..count {
            items.push(crate::Item {
                id: next_id,
                creation_time: next_id,
                day: date(year, month, 15),
                kind: crate::FileKind::Image,
            });
            next_id -= 1;
        }
    };
    push_year(2026, 12, 60);
    push_year(2025, 6, 60);
    push_year(2024, 6, 60);
    push_year(2023, 6, 60);
    push_year(2022, 6, 140);
    push_year(2021, 6, 20);
    push_year(2020, 6, 6);
    assert_eq!(items.len(), 406);

    let mut rt = probe_harness_items("scrubber-pill-click", (1063.0, 623.0), items);
    // 1. Drag the thumb down to ~2023 (slider ~58, past the 500-pt back-to-top threshold).
    let rail = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("scrubber"))
        .expect("scrubber mounted");
    let (sx, sy) = rt.find("scrubber-thumb").expect("thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    let drag_y = rail.rect[1] + crate::scrubber::INSET + 0.42 * (rail.rect[3] - 2.0 * crate::scrubber::INSET);
    rt.pointer_move(sx, drag_y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(sx, drag_y);
    settle(&mut rt);
    let dragged_offset = rt.state.scroll.scroll_at()[0];
    assert!(
        dragged_offset > crate::scrubber::BACK_TO_TOP_AFTER,
        "dragged past back-to-top threshold: {dragged_offset}"
    );

    // 2. Hover the rail so the year pills expand completely.
    rt.pointer_move(sx, rail.rect[1] + rail.rect[3] / 2.0);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt);
    assert!(rt.state.scroll.active(), "rail is expanded");

    // 3. Locate the laid-out "2021" pill rect via elements() and click it (move, press,
    //    small move within slop, release).
    let (expected_row, _) = year_destination(&rt, 2021);
    let elements = rt.elements();
    let year_2021 = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("scrubber-year-2021"))
        .expect("2021 tick mounted");
    let text_2021 = elements
        .iter()
        .find(|e| e.path.starts_with(&(year_2021.path.clone() + "/")) && e.text.as_deref() == Some("2021"))
        .expect("2021 label text mounted");
    let pill_path = text_2021.path.rsplit_once('/').expect("pill parent").0;
    let pill_2021 = elements.iter().find(|e| e.path == pill_path).expect("2021 pill rect");
    let px = pill_2021.rect[0] + pill_2021.rect[2] / 2.0;
    let py = pill_2021.rect[1] + pill_2021.rect[3] / 2.0;

    // Clicking the expanded 2021 pill keeps hover on the rail (back-to-top stays hidden)
    // and seeks to 2021 instead of hitting back-to-top and jumping to the top.
    rt.pointer_move(px, py);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.scroll.active(), "moving onto expanded pill keeps rail active");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("back-to-top") && e.opacity == 0.0),
        "back-to-top stays hidden while hovering expanded pill"
    );
    rt.pointer_down(px, py);
    rt.pointer_move(px + 1.0, py);
    rt.pointer_up(px + 1.0, py);
    settle(&mut rt);

    let after_offset = rt.state.scroll.scroll_at()[0];
    assert!(
        after_offset > dragged_offset,
        "clicking expanded 2021 pill must advance down to 2021, not reset: after={after_offset}, dragged={dragged_offset}, slider={}",
        slider_value(&rt)
    );
    assert_eq!(rt.state.model.visible.as_ref().unwrap().start, expected_row);

    // Even after a brief diagonal leave (ticks fading, back-to-top target=1) or when
    // clicking the 8 px gap between pill and rail, landing on/beside the fading 2021
    // pill must seek to 2021 rather than jumping to the top.
    let gap_x = pill_2021.rect[0] + pill_2021.rect[2] + 4.0;
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, dragged_offset));
    rt.pointer_move(sx - 200.0, rail.rect[1] + rail.rect[3] * 0.5);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.scroll.active());
    rt.pointer_move(gap_x, py);
    rt.pointer_down(gap_x, py);
    rt.pointer_up(gap_x, py);
    settle(&mut rt);
    assert_eq!(rt.state.model.visible.as_ref().unwrap().start, expected_row);
    assert!(rt.state.scroll.scroll_at()[0] > dragged_offset);

    // Once settled at rest (ticks fully faded out), back-to-top owns its corner again.
    rt.pointer_move(sx - 200.0, rail.rect[1] + rail.rect[3] * 0.5);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt);
    rt.pointer_move(px, py);
    rt.pointer_down(px, py);
    rt.pointer_up(px, py);
    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt);
    assert!(
        rt.state.scroll.scroll_at()[0] < 1.0,
        "at rest, back-to-top still owns its corner: offset={}",
        rt.state.scroll.scroll_at()[0]
    );
}
