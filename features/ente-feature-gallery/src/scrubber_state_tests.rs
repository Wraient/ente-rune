//! ScrollLive state-machine and geometry tests: the thumb/focus machines, scan reuse,
//! marker gaps, End's zero-tail fallback and relayout/visibility invalidation. Mounted
//! probes stay in `scrubber_probe_tests.rs`.
#![forbid(unsafe_code)]

use super::*;

/// Thumb/focus machine and geometry unit tests (moved from `scrubber_tests.rs`).
#[test]
fn the_thumb_runs_between_the_insets_as_the_web_places_it() {
    assert_eq!(thumb_centre(0.0, 25_000.0, 587.0), 24.0);
    assert_eq!(thumb_centre(25_000.0, 25_000.0, 587.0), 563.0);
    assert_eq!(thumb_centre(12_500.0, 25_000.0, 587.0), 293.5);
    assert_eq!(thumb_centre(10.0, 0.0, 587.0), 24.0, "nothing to scroll");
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
    assert_eq!(live.back_to_top.get(), 0.0, "hovering the strip hides back to top");
    live.transition(ThumbEvent::Pointer(PointerState::Outside));
    assert_eq!(live.back_to_top.get(), 1.0, "leaving restores it past the threshold");
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    assert_eq!(live.back_to_top.get(), 0.0, "keyboard focus hides it");
    live.focus_event(FocusEvent::Slider {
        inside: false,
        visible: false,
    });
    assert_eq!(live.back_to_top.get(), 1.0, "blur restores it");
    live.transition(ThumbEvent::Grab);
    assert_eq!(live.back_to_top.get(), 0.0, "dragging hides it");
    live.transition(ThumbEvent::Pointer(PointerState::Inside));
    live.transition(ThumbEvent::Release);
    assert_eq!(live.back_to_top.get(), 0.0, "a drag released inside keeps it hidden");
    live.transition(ThumbEvent::Pointer(PointerState::Outside));
    assert_eq!(live.back_to_top.get(), 1.0, "an inactive strip restores it");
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
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    assert_eq!(live.thumb_opacity.get(), ACTIVE);
    assert_eq!(live.preview(), Some(0.0));
    live.focus_event(FocusEvent::Slider {
        inside: false,
        visible: false,
    });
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
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    live.transition(ThumbEvent::Release);
    live.transition(ThumbEvent::Pointer(PointerState::Outside));
    assert_eq!(live.thumb_opacity.get(), ACTIVE);
    live.focus_event(FocusEvent::Slider {
        inside: false,
        visible: false,
    });
    assert_eq!(live.thumb_opacity.get(), REST);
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
    let _ = crate::scrubber_view::overlays::<crate::Gallery>(&gallery, &p, hidden_which);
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
    let _ = crate::scrubber_view::overlays::<crate::Gallery>(&gallery, &p, shown_which);
    assert!(!gallery.scroll.months_for_test().is_empty(), "months built");
    let scans_after_first = gallery.scroll.scans_for_test();
    assert!(scans_after_first > scans_before, "shown overlays scan once");
    gallery.scroll.set_hover_frac(0.5);
    let _ = crate::scrubber_view::overlays::<crate::Gallery>(&gallery, &p, shown_which);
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
    // Focus first: `focus_event` clears any earlier hover sample, so the pointer must
    // establish one afterwards or the assertion would pass without `seek_key` clearing it.
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    assert!(rt.find("scrubber-pill").is_some(), "hover shows the pill");
    assert!(
        rt.state.scroll.hover_for_test().is_some(),
        "hover armed through the runtime"
    );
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

/// Back to top follows Electron `FileList.tsx:931-934`: past 500 points it hides while the
/// scrubber is hovered, dragged or keyboard-focused, and returns when the strip is inactive.
#[test]
fn back_to_top_hides_while_the_scrubber_is_active_and_returns_after_leave() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [deep, _max] = rt.state.scroll.scroll_at();
    assert!(deep > 500.0, "fixture is past the back-to-top threshold: {deep}");
    let opacity = |rt: &rune::Runtime<crate::Gallery>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("back-to-top"))
            .map(|e| e.opacity)
    };
    assert_eq!(opacity(&rt), Some(1.0), "visible past 500 with the strip inactive");

    // Hovering the rail hides the button; its old rectangle no longer takes the press.
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(opacity(&rt), Some(0.0), "hovering the scrubber hides back to top");
    // Give the hidden Click a focus to preserve: the slider stays focused and the
    // button remains hidden.
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    assert_eq!(opacity(&rt), Some(0.0), "keyboard focus also hides back to top");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("scrubber-thumb") && e.focused)
    );
    assert!(
        rt.accessibility_action("back-to-top", rune::accesskit::Action::Click, None),
        "the retained AccessKit node still accepts Click"
    );
    settle(&mut rt);
    assert!(
        (rt.state.scroll.scroll_at()[0] - deep).abs() < 1.0,
        "a hidden back-to-top ignores a retained AccessKit Click"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("scrubber-thumb") && e.focused),
        "the hidden Click must not blur the slider"
    );
    // Blur first: keyboard focus-visible keeps the button hidden on its own.
    rt.update(|_, tx| tx.blur());
    rt.frame(1.0 / 60.0);
    // Leaving the strip restores it.
    rt.pointer_move(x - 200.0, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(opacity(&rt), Some(1.0), "leaving the strip restores the button");

    // Keyboard focus inside the strip hides it too; blur restores it.
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    assert_eq!(opacity(&rt), Some(0.0), "focused scrubber hides back to top");
    rt.update(|_, tx| tx.blur());
    rt.frame(1.0 / 60.0);
    assert_eq!(opacity(&rt), Some(1.0), "blur restores the button");

    // A drag hides it; releasing inside the strip keeps it hidden until the pointer leaves.
    let (sx, sy) = rt.find("scrubber-thumb").expect("thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    assert_eq!(opacity(&rt), Some(0.0), "dragging hides back to top");
    rt.pointer_up(sx, sy);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(opacity(&rt), Some(0.0), "a drag released inside keeps the strip active");
    rt.pointer_move(x - 200.0, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(opacity(&rt), Some(1.0), "the button returns with the strip inactive");
}

/// A relayout must not divide the previous layout's visible row by the new row count, and
/// a fresh visible range must reposition the thumb and pill immediately.
#[test]
fn relayout_drops_a_stale_visible_row_and_set_visible_repositions() {
    use crate::layout::Grid;
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;

    let grid = Grid::for_width(1063.0);
    let layout_of = |items: &[crate::Item], version: u64| {
        let days: Vec<jiff::civil::Date> = items.iter().map(|i| i.day).collect();
        let rows = crate::layout::rows(&days, &grid);
        LayoutState::Measured(Layout {
            width: 1063.0,
            scale: 1.0,
            grid,
            rows,
            version,
            target_px: 200,
        })
    };
    let items_a: Vec<crate::Item> = (0..30)
        .map(|i| crate::Item {
            id: 30 - i as i64,
            creation_time: 30 - i as i64,
            day: date(2026, 11, 1).checked_sub(jiff::Span::new().days(i as i64)).unwrap(),
        })
        .collect();
    let items_b: Vec<crate::Item> = (0..10)
        .map(|i| crate::Item {
            id: 10 - i as i64,
            creation_time: 10 - i as i64,
            day: if i < 5 { date(2026, 11, 20) } else { date(2026, 11, 19) },
        })
        .collect();
    let layout_a = layout_of(&items_a, 1);
    let layout_b = layout_of(&items_b, 2);
    let mut at = ScrollPos::default();
    at.offset = [0.0, 0.0];
    at.max = [0.0, 9_000.0];
    at.viewport = [1063.0, 300.0];

    let live = ScrollLive::default();
    live.follow(at);
    live.sync_months(&items_a, &layout_a, 300.0);
    live.set_visible(20..25);
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    live.refresh();

    // The smaller layout is laid out while `visible` still starts at row 20.
    live.sync_months(&items_b, &layout_b, 300.0);
    let centre = live.thumb_y.get()[1] + GRIP.1 + THUMB.1 / 2.0;
    assert!(
        (INSET..=300.0 - INSET).contains(&centre),
        "a stale row must not push the thumb past the rail: centre {centre}"
    );
    assert!(
        (centre - INSET).abs() < 0.1,
        "without a fresh range the thumb falls back to the recorded offset: {centre}"
    );

    // The viewport's fresh range arrives: row 1 of a 2-row tail is halfway down.
    live.set_visible(1..4);
    assert!(live.active(), "focused scrubber is active after relayout");
    assert_eq!(live.preview(), Some(0.5), "row 1 of the 2-row tail is halfway");
    let track = 300.0 - 2.0 * INSET;
    let expected = INSET + 0.5 * track;
    let centre = live.thumb_y.get()[1] + GRIP.1 + THUMB.1 / 2.0;
    assert!(
        (centre - expected).abs() < 0.1,
        "set_visible repositions the thumb: {centre} vs {expected}"
    );
    let pill_centre = live.pill_y.get()[1] + PILL_HALF;
    assert!(
        (pill_centre - centre).abs() < 0.1,
        "the pill follows the fresh thumb position: {pill_centre} vs {centre}"
    );
}

/// A height-only resize keeps the same rows: the presented-row stamp stays valid, so the
/// focused pill keeps its month instead of going blank until the next scroll.
#[test]
fn height_only_resize_keeps_the_focused_pill_and_presented_row() {
    use crate::layout::Grid;
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;

    let grid = Grid::for_width(1063.0);
    let items: Vec<crate::Item> = (0..10)
        .map(|i| crate::Item {
            id: 10 - i as i64,
            creation_time: 10 - i as i64,
            day: if i < 5 { date(2026, 11, 20) } else { date(2026, 11, 19) },
        })
        .collect();
    let days: Vec<jiff::civil::Date> = items.iter().map(|i| i.day).collect();
    let layout = LayoutState::Measured(Layout {
        width: 1063.0,
        scale: 1.0,
        grid,
        rows: crate::layout::rows(&days, &grid),
        version: 1,
        target_px: 200,
    });
    let mut at = ScrollPos::default();
    at.offset = [0.0, 0.0];
    at.max = [0.0, 9_000.0];
    at.viewport = [1063.0, 300.0];
    let live = ScrollLive::default();
    live.follow(at);
    live.sync_months(&items, &layout, 300.0);
    live.set_visible(1..4);
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    live.refresh();
    let label = live.pill_label();
    assert_eq!(label.as_deref(), Some("November 2026"), "focused pill has its month");

    // Same layout version, shorter viewport: the range does not change, so Rune sends no
    // new report. The start row (1) is still valid; only the track mapping changes.
    live.sync_months(&items, &layout, 200.0);
    assert_eq!(
        live.pill_label(),
        label,
        "a height-only resize keeps the focused pill's month"
    );
    let centre = live.thumb_y.get()[1] + GRIP.1 + THUMB.1 / 2.0;
    let expected = INSET + 0.25 * (200.0 - 2.0 * INSET);
    assert!(
        (centre - expected).abs() < 0.1,
        "the thumb re-maps row 1 of the 4-row tail: {centre} vs {expected}"
    );
}

/// A width-only relayout that keeps every row key keeps the presented-row stamp, so the
/// focused pill does not go blank while Rune has no new range to report.
#[test]
fn width_only_relayout_keeps_the_focused_pill() {
    use crate::layout::Grid;
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;

    let grid = Grid::for_width(1063.0);
    let items: Vec<crate::Item> = (0..10)
        .map(|i| crate::Item {
            id: 10 - i as i64,
            creation_time: 10 - i as i64,
            day: if i < 5 { date(2026, 11, 20) } else { date(2026, 11, 19) },
        })
        .collect();
    let days: Vec<jiff::civil::Date> = items.iter().map(|i| i.day).collect();
    let layout = LayoutState::Measured(Layout {
        width: 1063.0,
        scale: 1.0,
        grid,
        rows: crate::layout::rows(&days, &grid),
        version: 1,
        target_px: 200,
    });
    let mut at = ScrollPos::default();
    at.offset = [0.0, 0.0];
    at.max = [0.0, 9_000.0];
    at.viewport = [1063.0, 300.0];
    let live = ScrollLive::default();
    live.follow(at);
    live.sync_months(&items, &layout, 300.0);
    live.set_visible(1..4);
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    live.refresh();
    let label = live.pill_label();
    assert_eq!(label.as_deref(), Some("November 2026"), "focused pill has its month");

    // A wider layout with the same column count keeps every row key but bumps the
    // version; the presented range stays valid and must be re-stamped.
    let wide = Grid::for_width(1068.0);
    let rows = crate::layout::rows(&days, &wide);
    let LayoutState::Measured(first) = &layout else {
        panic!("measured");
    };
    assert_eq!(rows, first.rows, "the width change keeps the same rows");
    let layout2 = LayoutState::Measured(Layout {
        width: 1068.0,
        scale: 1.0,
        grid: wide,
        rows,
        version: 2,
        target_px: 200,
    });
    live.sync_months(&items, &layout2, 300.0);
    assert_eq!(
        live.pill_label(),
        label,
        "a width-only relayout keeps the focused pill's month"
    );
}

/// A 300-pt list viewport can overflow by ~24 pt while End still shows the title row, so the
/// tail row index is zero. Drag seeks and the no-hover pill must use the clamped offset
/// fraction there instead of collapsing every Move onto the last row.
#[test]
fn short_viewport_end_drag_and_focused_pill_share_offset_space() {
    let mut rt = probe_harness_sized("scrubber-short", (1063.0, 300.0), fixture_1);
    let height = rt.state.scroll.viewport_h();
    assert!((height - 300.0).abs() < 0.5, "list viewport is 300 pt: {height}");
    let [_offset, max] = rt.state.scroll.scroll_at();
    assert!(
        max > 1.0 && max < 100.0,
        "the one-item fixture overflows slightly: {max}"
    );
    let track = height - 2.0 * INSET;
    let centre = |rt: &rune::Runtime<crate::Gallery>, key: &str| {
        let e = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap();
        e.rect[1] + e.rect[3] / 2.0
    };

    let (sx, sy) = rt.find("scrubber-thumb").expect("thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(sx, sy + 20.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [after_small, max] = rt.state.scroll.scroll_at();
    assert!(
        after_small > 0.0 && after_small < max * 0.5,
        "20 pt of drag must not jump to the last row: {after_small} of {max}"
    );
    let expected = INSET + after_small / max * track;
    assert!(
        (centre(&rt, "scrubber-thumb") - expected).abs() < 2.0,
        "the thumb draws the dragged offset fraction: {} vs {expected}",
        centre(&rt, "scrubber-thumb")
    );

    rt.pointer_move(sx, sy + 400.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [bottom, max] = rt.state.scroll.scroll_at();
    assert!(
        (bottom - max).abs() < 1.0,
        "the drag reaches the end: {bottom} of {max}"
    );
    rt.pointer_move(sx, sy + 100.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [up, _max] = rt.state.scroll.scroll_at();
    assert!(up < bottom - 1.0, "dragging back up leaves the end: {up} vs {bottom}");
    rt.pointer_up(sx, sy + 100.0);
    rt.frame(1.0 / 60.0);

    // Focused End: the pill and thumb share the offset endpoint.
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::End,
        mods: Mods::default(),
    });
    settle(&mut rt);
    let thumb = centre(&rt, "scrubber-thumb");
    let pill = centre(&rt, "scrubber-pill");
    assert!(
        (pill - thumb).abs() < 1.0,
        "focused pill stays beside the thumb at a zero-row endpoint: {pill} vs {thumb}"
    );
}

/// The oldest-month snap is the live scroll endpoint, not the whole final reachable row:
/// 12 points before End the first visible row can already be the tail row, and must keep
/// its own month. The endpoint change then marks the pill for a text rebuild.
#[test]
fn oldest_month_snap_uses_the_live_endpoint_not_the_tail_row() {
    use crate::layout::Grid;
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;

    let mut items = Vec::new();
    let mut id = 26i64;
    for _ in 0..15 {
        items.push(crate::Item {
            id,
            creation_time: id,
            day: date(2026, 11, 1),
        });
        id -= 1;
    }
    for _ in 0..10 {
        items.push(crate::Item {
            id,
            creation_time: id,
            day: date(2026, 10, 1),
        });
        id -= 1;
    }
    items.push(crate::Item {
        id,
        creation_time: id,
        day: date(2026, 9, 1),
    });
    let grid = Grid::for_width(1063.0);
    let days: Vec<jiff::civil::Date> = items.iter().map(|i| i.day).collect();
    let rows = crate::layout::rows(&days, &grid);
    let total: f32 = rows.iter().map(|r| r.height(&grid)).sum();
    let viewport = 587.0;
    let max = total - viewport;
    let layout = LayoutState::Measured(Layout {
        width: 1063.0,
        scale: 1.0,
        grid,
        rows,
        version: 1,
        target_px: 200,
    });
    let at = |offset: f32| {
        let mut at = ScrollPos::default();
        at.offset = [0.0, offset];
        at.max = [0.0, max];
        at.viewport = [1063.0, viewport];
        at
    };
    let live = ScrollLive::default();
    live.follow(at(max - 12.0));
    live.sync_months(&items, &layout, viewport);
    live.set_visible(6..7);
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    live.refresh();
    assert_eq!(
        live.pill_label().as_deref(),
        Some("October 2026"),
        "12 points before End the tail row still names its own month"
    );
    live.follow(at(max));
    assert_eq!(
        live.pill_label().as_deref(),
        Some("September 2026"),
        "the exact endpoint snaps to the oldest month"
    );
    assert!(live.take_pill_dirty(), "the endpoint label change requests a view run");
}

/// A new control can focus before the old one blurs (Rune does not guarantee the order);
/// the stale blur must not clear the new focus.
#[test]
fn focus_transfer_survives_new_focus_before_old_blur() {
    let live = ScrollLive::default();
    let mut at = ScrollPos::default();
    at.offset = [0.0, 0.0];
    at.max = [0.0, 9_000.0];
    at.viewport = [1063.0, 587.0];
    live.follow(at);
    live.focus_event(FocusEvent::Year {
        inside: true,
        visible: true,
        year: 2026,
        month: 5,
        frac: 0.5,
    });
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    // The old year's blur arrives last and is stale.
    live.focus_event(FocusEvent::Year {
        inside: false,
        visible: false,
        year: 2026,
        month: 5,
        frac: 0.5,
    });
    assert_eq!(
        live.focus_for_test(),
        crate::scrubber::StripFocus::Slider { visible: true },
        "a stale year blur must not clear slider focus"
    );
    assert_eq!(live.preview(), Some(0.0), "the slider keeps its scroll preview");
}

/// The same reversed order between two year buttons: the old year's blur must not clear
/// the year that focused first.
#[test]
fn year_to_year_focus_transfer_survives_reversed_order() {
    let live = ScrollLive::default();
    live.focus_event(FocusEvent::Year {
        inside: true,
        visible: true,
        year: 2026,
        month: 5,
        frac: 0.5,
    });
    live.focus_event(FocusEvent::Year {
        inside: true,
        visible: true,
        year: 2026,
        month: 6,
        frac: 0.6,
    });
    // The old year's blur arrives last and is stale.
    live.focus_event(FocusEvent::Year {
        inside: false,
        visible: false,
        year: 2026,
        month: 5,
        frac: 0.5,
    });
    assert_eq!(
        live.focus_for_test(),
        crate::scrubber::StripFocus::Year {
            visible: true,
            year: 2026,
            month: 6,
            frac: 0.6,
        },
        "a stale year blur must not clear the new year's focus"
    );
}

/// A stale year blur must not rewrite the hover preview (the pointer may have moved to
/// the rail after the year gained focus).
#[test]
fn stale_year_blur_leaves_the_hover_preview_alone() {
    let live = ScrollLive::default();
    live.focus_event(FocusEvent::Year {
        inside: true,
        visible: true,
        year: 2026,
        month: 6,
        frac: 0.6,
    });
    live.set_hover_frac(0.3);
    assert_eq!(live.hover_for_test(), Some(0.3));
    live.focus_event(FocusEvent::Year {
        inside: false,
        visible: false,
        year: 2026,
        month: 5,
        frac: 0.5,
    });
    assert_eq!(
        live.hover_for_test(),
        Some(0.3),
        "a stale blur must not restore the old year's preview"
    );
}

/// A focused year with no hover sample must not borrow the slider's scroll preview.
#[test]
fn focused_year_without_hover_has_no_pill() {
    use crate::layout::Grid;
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;
    let item = crate::Item {
        id: 1,
        creation_time: 1,
        day: date(2026, 5, 20),
    };
    let grid = Grid::for_width(1063.0);
    let rows = crate::layout::rows(&[item.day], &grid);
    let layout = LayoutState::Measured(Layout {
        width: 1063.0,
        scale: 1.0,
        grid,
        rows,
        version: 1,
        target_px: 200,
    });
    let live = ScrollLive::default();
    live.sync_months(&[item], &layout, 587.0);
    let mut at = ScrollPos::default();
    at.offset = [0.0, 0.0];
    at.max = [0.0, 9_000.0];
    at.viewport = [1063.0, 587.0];
    live.follow(at);
    live.focus_event(FocusEvent::Year {
        inside: true,
        visible: true,
        year: 2026,
        month: 5,
        frac: 0.5,
    });
    live.set_hover_frac(0.5);
    live.refresh();
    assert!(live.pill_label().is_some(), "the year's own marker previews");
    live.clear_hover();
    live.refresh();
    assert!(
        live.pill_label().is_none(),
        "no hover sample and no slider focus means no pill"
    );
}
