//! Headless behaviour probes for the date scrubber: the press-anchored drag (#35), the
//! year ticks, month pill and keyboard seeking (#13). Pure month math lives in
//! `timeline.rs`; the thumb/focus machines are unit-tested beside their steps.

#![forbid(unsafe_code)]

use crate::scrubber::{BACK_TO_TOP_AFTER, INSET, Overlays};
use ente_ui::tokens::{Palette, Width};
use rune::{App, AppSpec, Cx, Env, Key, KeyEvent, Mods};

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
    probe_harness_with("scrubber-probe", fixture_600)
}

fn probe_harness_2000() -> rune::Runtime<crate::Gallery> {
    probe_harness_with("scrubber-probe-2000", fixture_2000)
}

fn fixture_600() -> crate::Gallery {
    crate::Gallery::fixture(600).with_manual_decoder()
}

fn fixture_2000() -> crate::Gallery {
    crate::Gallery::fixture(2000).with_manual_decoder()
}

fn probe_harness_with(name: &'static str, fixture: fn() -> crate::Gallery) -> rune::Runtime<crate::Gallery> {
    let spec = AppSpec {
        setup: Some(|g: &mut crate::Gallery, waker| g.start(&waker)),
        poll: Some(|g: &mut crate::Gallery, now, tx| g.poll(now, tx)),
        ..AppSpec::new(
            name,
            (1063.0, 623.0),
            fixture,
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

#[test]
fn hovering_the_strip_shows_year_ticks_and_month_pill() {
    // Electron parity (issue #13): hovering the strip shows year ticks and the floating
    // month pill (DateScrubber.tsx:109-112, :153-190, :312-328). The ticks stay mounted at
    // rest like the official's and only fade in, so the test pins their opacity.
    let mut rt = probe_harness();
    let ticks_opacity = |rt: &rune::Runtime<crate::Gallery>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("scrubber-ticks"))
            .map(|e| e.opacity)
    };
    assert!(rt.find("scrubber-pill").is_none(), "pill hidden at rest");
    assert_eq!(ticks_opacity(&rt), Some(0.0), "year ticks transparent at rest");
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.find("scrubber-pill").is_some(), "hover shows the month pill");
    assert!(rt.find("scrubber-year-2026").is_some(), "hover mounts year ticks");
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
    let pill_text = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.text)
        .find(|t| months.iter().any(|m| t.starts_with(m)) && !t.contains(','));
    assert!(pill_text.is_some(), "pill names the hovered month");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(ticks_opacity(&rt), Some(1.0), "ticks fade fully in");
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
    let slider_json = |rt: &rune::Runtime<crate::Gallery>| {
        let json = rt.accessibility_json();
        let mut out: Vec<serde_json::Value> = Vec::new();
        let mut stack = vec![json];
        while let Some(v) = stack.pop() {
            if v.get("role").and_then(|r| r.as_str()) == Some("slider")
                && v.get("name").and_then(|n| n.as_str()) == Some("Browse photos by date")
            {
                out.push(v.clone());
            }
            if let Some(children) = v.get("children").and_then(|c| c.as_array()) {
                stack.extend(children.iter().cloned());
            }
        }
        out
    };
    let sliders = slider_json(&rt);
    assert_eq!(sliders.len(), 1, "one named slider in the a11y tree: {sliders:?}");
    assert_eq!(
        sliders[0].get("orientation").and_then(|o| o.as_str()),
        Some("vertical"),
        "slider is vertical: {}",
        sliders[0]
    );
    let range = |v: &serde_json::Value| {
        v.get("range")
            .and_then(|r| r.as_array())
            .map(|a| a.iter().filter_map(serde_json::Value::as_f64).collect::<Vec<_>>())
    };
    let top_range = range(&sliders[0]).expect("slider has a numeric range");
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
    let sliders = slider_json(&rt);
    let end_range = range(&sliders[0]).expect("slider keeps its range at the end");
    assert!(
        (end_range[0] - 100.0).abs() < 1.0,
        "bottom of the list reads 100: {end_range:?}"
    );
}

#[test]
fn arrow_keys_walk_months_home_and_end_jump() {
    // Keyboard seeking (DateScrubber.tsx:273-295): arrows move exactly one month per press,
    // Home/End jump, on both a 600- and a 2000-photo fixture. Pointer presses never focus
    // (`keyboard_focus_only`); the slider is focused by keyboard.
    for n in [600usize, 2000] {
        let mut rt = if n == 600 {
            probe_harness()
        } else {
            probe_harness_2000()
        };
        rt.update(|_, tx| tx.focus("scrubber-thumb", true));
        rt.frame(1.0 / 60.0);
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.key.as_deref() == Some("scrubber-thumb") && e.focused),
            "keyboard focus reaches the slider ({n} photos)"
        );
        let (x, y) = rt.find("scrubber").expect("scrubber mounted");
        rt.pointer_move(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("scrubber-pill").is_some(), "hover shows the pill first");
        // Expected visible stops newest-first, derived from fixture dates and layout,
        // the first month of each date row, so packed same-row months are one stop.
        // A handler that skips a month or gets stuck fails here on the 2000-photo
        // fixture, where exact offsets and estimated maxima drift far apart.
        let expected: Vec<((i32, u8), usize)> = {
            use crate::layout::Row;
            use crate::machine::LayoutState;
            let LayoutState::Measured(layout) = &rt.state.model.layout else {
                panic!("measured");
            };
            let mut seen = std::collections::HashSet::new();
            let mut out = Vec::new();
            for (idx, item) in rt.state.model.items.iter().enumerate() {
                let key = (item.day.year() as i32, item.day.month() as u8);
                if !seen.insert(key) {
                    continue;
                }
                let mut first = idx;
                while first > 0 && rt.state.model.items[first - 1].day == item.day {
                    first -= 1;
                }
                let row = layout
                    .rows
                    .iter()
                    .position(|r| matches!(r, Row::Dates(cells) if cells.iter().any(|c| c.first == first)))
                    .expect("dates row introducing the month");
                if out.last().is_none_or(|&(_, r)| r != row) {
                    out.push((key, row));
                }
            }
            out
        };
        assert!(expected.len() > 3, "multi-year fixture ({n} photos): {expected:?}");
        // Months shown by the top visible row: a packed date row introduces several
        // months at once, so the row -- not a single month -- is the seek target.
        let visible_months = |rt: &rune::Runtime<crate::Gallery>| {
            let range = rt.state.model.visible.clone().expect("visible rows");
            let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
                panic!("measured")
            };
            match &layout.rows[range.start] {
                crate::layout::Row::Title => vec![{
                    let day = rt.state.model.items[0].day;
                    (day.year() as i32, day.month() as u8)
                }],
                crate::layout::Row::Dates(cells) => cells
                    .iter()
                    .map(|c| {
                        let day = rt.state.model.items[c.first].day;
                        (day.year() as i32, day.month() as u8)
                    })
                    .collect(),
                crate::layout::Row::Tiles(groups) => groups
                    .first()
                    .map(|g| {
                        let day = rt.state.model.items[g.start].day;
                        vec![(day.year() as i32, day.month() as u8)]
                    })
                    .unwrap_or_default(),
            }
        };
        let press = |rt: &mut rune::Runtime<crate::Gallery>, key: Key| {
            rt.key(KeyEvent {
                key,
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
            settle(rt);
        };
        assert_eq!(rt.state.scroll.scroll_at()[0], 0.0);
        // Full Down walk: every press lands exactly on the next visible stop.
        for (i, (want, row)) in expected.iter().enumerate().skip(1) {
            press(&mut rt, Key::Down);
            assert!(
                visible_months(&rt).contains(want),
                "Down #{i} shows month {want:?} ({n} photos): {:?}",
                visible_months(&rt)
            );
            assert_eq!(
                rt.state.model.visible.clone().unwrap().start,
                *row,
                "Down #{i} lands row {row} ({n} photos)"
            );
        }
        // End jumps to the oldest scroll; Down at the end is a no-op there.
        press(&mut rt, Key::End);
        let [deep, max] = rt.state.scroll.scroll_at();
        assert!(
            (deep - max).abs() < 1.0,
            "End jumps to the oldest scroll: {deep} vs {max}"
        );
        press(&mut rt, Key::Down);
        let [still, max] = rt.state.scroll.scroll_at();
        assert!(
            (still - max).abs() < 1.0,
            "Down at the last month stays at the end: {still} vs {max}"
        );
        // Up walk back through every stop: each press lands on the previous one,
        // proving End did not stick the seeker mid-list.
        for (want, row) in expected.iter().rev().skip(1) {
            press(&mut rt, Key::Up);
            assert!(
                visible_months(&rt).contains(want),
                "Up returns to month {want:?} ({n} photos): {:?}",
                visible_months(&rt)
            );
            assert_eq!(
                rt.state.model.visible.clone().unwrap().start,
                *row,
                "Up returns to row {row} ({n} photos)"
            );
        }
        press(&mut rt, Key::Home);
        assert_eq!(rt.state.scroll.scroll_at()[0], 0.0, "Home jumps to the newest photos");
        assert!(rt.find("scrubber-pill").is_some(), "pill follows keyboard seeking");
    }
}

#[test]
fn year_buttons_seek_their_month() {
    // Year ticks are buttons seeking their year's first month (DateScrubber.tsx:209-257).
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let deep = rt.state.scroll.scroll_at()[0];
    assert!(deep > 1000.0, "fixture scrolled deep first: {deep}");
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    let (bx, by) = rt.find("scrubber-year-2026").expect("2026 tick mounted");
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let after = rt.state.scroll.scroll_at()[0];
    assert!(after < 500.0, "2026 seeks back near the top: {after} (was {deep})");
}

#[test]
fn hover_fade_runs_then_stops_with_no_idle_frames() {
    // The thumb's 250 ms opacity fade (DateScrubber.tsx:166-168) is a time-based Rune tween:
    // hovering retargets the live opacities, the view smooths them over 0.25 s, then idle
    // holds zero frames with no wake armed. A 144 Hz-equivalent run lands in ~250 ms too.
    let mut rt = probe_harness();
    let opacity = |rt: &rune::Runtime<crate::Gallery>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("scrubber-thumb"))
            .map(|e| e.opacity)
            .unwrap_or(-1.0)
    };
    assert!((opacity(&rt) - 0.3).abs() < 0.02, "resting thumb: {}", opacity(&rt));
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    let early = opacity(&rt);
    assert!(
        early > 0.3 && early < 1.0,
        "tween starts from rest toward active: {early}"
    );
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!((opacity(&rt) - 1.0).abs() < 0.02, "hovered thumb: {}", opacity(&rt));
    let landed = opacity(&rt);
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(opacity(&rt), landed, "landed tween publishes nothing more");
    assert!(
        rt.wake_deadline().is_none(),
        "no timer keeps the scrubber awake at rest"
    );
    assert!(!rt.animating, "no animation runs after the fade");
    // 144 Hz-equivalent: the 250 ms tween is still running at ~150 ms and done after.
    let mut rt = probe_harness();
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    for _ in 0..22 {
        rt.frame(1.0 / 144.0);
    }
    let mid_144 = opacity(&rt);
    assert!(
        mid_144 > 0.3 && mid_144 < 1.0,
        "144 Hz still running at ~150 ms (a 104 ms fade would have landed): {mid_144}"
    );
    for _ in 0..14 {
        rt.frame(1.0 / 144.0);
    }
    assert!(
        (opacity(&rt) - 1.0).abs() < 0.03,
        "144 Hz lands after ~250 ms: {}",
        opacity(&rt)
    );
}

#[test]
fn hover_storm_settles_with_no_armed_timer() {
    // Regression scan (hover moves, fade timer, idle): a burst of hover moves across the
    // strip leaves the pill tracking and the host idle, with no armed wake.
    let mut rt = probe_harness();
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    for i in 0..1000 {
        let yy = y + ((i % 40) as f32 - 20.0);
        rt.pointer_move(x, yy);
        if i % 100 == 0 {
            rt.frame(1.0 / 60.0);
        }
    }
    settle(&mut rt);
    assert!(rt.find("scrubber-pill").is_some(), "pill survives a hover storm");
    assert!(!rt.animating, "no animation runs after the storm");
    assert!(rt.wake_deadline().is_none(), "no timer armed after the storm");
}

#[test]
fn tick_tops_follow_a_mid_hover_resize() {
    // Regression scan (resize): tick positions re-multiply from their track fractions
    // through the live height, so a taller list spreads them without a view run.
    let mut rt = probe_harness();
    let ticks = |rt: &rune::Runtime<crate::Gallery>| {
        rt.elements()
            .into_iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("scrubber-year-") || k.starts_with("scrubber-dot-"))
            })
            .map(|e| e.rect)
            .collect::<Vec<_>>()
    };
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    let before = ticks(&rt);
    assert!(!before.is_empty(), "hover mounts ticks");
    let lowest_before = before.iter().map(|r| r[1]).fold(f32::NAN, f32::max);
    let height_before = rt.state.scroll.viewport_h();
    rt.set_viewport((1063.0, 823.0), 1.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let height_after = rt.state.scroll.viewport_h();
    assert!(
        height_after > height_before + 100.0,
        "{height_after} vs {height_before}"
    );
    // Hover again so the pill and ticks stay mounted after the relayout.
    let (x2, y2) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x2, y2);
    rt.frame(1.0 / 60.0);
    let after = ticks(&rt);
    // A taller track suppresses fewer ticks, so the count legitimately grows; what must
    // hold is that the laid-out ticks spread down the fresh geometry.
    assert!(after.len() >= before.len(), "{} vs {}", after.len(), before.len());
    let lowest_after = after.iter().map(|r| r[1]).fold(f32::NAN, f32::max);
    assert!(
        lowest_after - lowest_before > 5.0,
        "ticks spread down the taller track: {lowest_after} vs {lowest_before}"
    );
}

#[test]
fn dragging_scrubber_scrolls_and_loads_tiles_then_back_to_top_returns_home() {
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
                    Width::Wide,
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
    let scrolled_offset = rt.state.scroll.scroll_at()[0];
    assert!(scrolled_offset > BACK_TO_TOP_AFTER, "offset={scrolled_offset}");
    assert_eq!(rt.state.scroll.back_to_top_live().get(), 1.0);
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
        rt.state.scroll.scroll_at()[0] < 1.0,
        "offset={}",
        rt.state.scroll.scroll_at()[0]
    );
    assert_eq!(rt.state.scroll.back_to_top_live().get(), 0.0);
    assert_eq!(rt.state.model.visible.as_ref().map(|r| r.start), Some(0));
    assert!(rt.state.settled());
}

#[test]
fn scrubber_drag_keeps_tracking_across_a_mid_drag_resize() {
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
                    Width::Wide,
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
    let [deep, max_old] = rt.state.scroll.scroll_at();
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
    let [clamped, max_new] = rt.state.scroll.scroll_at();
    let height_new = rt.state.scroll.viewport_h();
    assert!(
        max_new < deep - 1.0,
        "resize must shrink the maximum below the press offset: max_new={max_new} press={deep}"
    );
    assert!((clamped - max_new).abs() < 1.0, "clamped={clamped} max={max_new}");

    // Walk the pointer back up: the widened maximum is live, so each step maps from
    // the press anchor through the new maximum and lands below it. The press sat at the
    // old track end, so here press-anchored and incremental tracking agree; the
    // coalesced-moves probe is the one that distinguishes them.
    rt.pointer_move(sx, sy - 40.0);
    rt.frame(1.0 / 60.0);
    let after_first = rt.state.scroll.scroll_at()[0];
    rt.pointer_move(sx, sy - 80.0);
    rt.frame(1.0 / 60.0);
    let after_second = rt.state.scroll.scroll_at()[0];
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
        "first step missed below the new end: {after_first} vs {expect_first}"
    );
}

/// Two pointer moves arriving before one frame (what a 125 Hz mouse does at 60 fps):
/// both Moves read the same stale live offset, so only the summed travel must count.
#[test]
fn scrubber_coalesced_moves_apply_the_whole_travel() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [deep, max] = rt.state.scroll.scroll_at();
    let height = rt.state.scroll.viewport_h();
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);

    rt.pointer_move(sx, sy - 30.0);
    rt.pointer_move(sx, sy - 60.0);
    rt.frame(1.0 / 60.0);

    let after = rt.state.scroll.scroll_at()[0];
    let track = (height - 2.0 * INSET).max(1.0);
    let expect = (deep - 60.0 / track * max).clamp(0.0, max);
    assert!(
        (after - expect).abs() < 2.0,
        "pointer moved 60 up but offset is {after}, expected {expect} (deep={deep}, max={max})"
    );
}

/// Over-dragging far past the top clamps the request; coming back 20 pt while the
/// pointer is still far above the track must keep the offset at 0, as the official
/// scrubber maps the pointer's absolute position (`offsetAtPointer`).
#[test]
fn scrubber_overshoot_stays_clamped_until_the_pointer_reenters() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [deep, _max] = rt.state.scroll.scroll_at();
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);

    rt.pointer_move(sx, sy - 2000.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.scroll.scroll_at()[0] < 1.0, "dragged past the top");

    rt.pointer_move(sx, sy - 1980.0);
    rt.frame(1.0 / 60.0);
    let after = rt.state.scroll.scroll_at()[0];
    assert!(
        after < 1.0,
        "pointer is still above the track (deep={deep}); absolute mapping keeps 0, got {after}"
    );
}

/// A resize that shortens the list grows the maximum; the next step must use the live
/// maximum and height, not the press-time ones.
#[test]
fn scrubber_resize_growing_the_max_requests_the_new_end() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [deep, max_old] = rt.state.scroll.scroll_at();
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);

    rt.set_viewport((1063.0, 423.0), 1.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [after_resize, max_new] = rt.state.scroll.scroll_at();
    let height_new = rt.state.scroll.viewport_h();
    assert!(
        max_new > max_old + 1.0,
        "resize must grow the max: {max_new} vs {max_old}"
    );
    assert!(
        (after_resize - deep).abs() < 1.0,
        "press offset must survive: {after_resize} vs {deep}"
    );

    rt.pointer_move(sx, sy - 40.0);
    rt.frame(1.0 / 60.0);
    let after = rt.state.scroll.scroll_at()[0];
    // The pointer was at the old track's bottom; the shorter track puts it below the new
    // bottom, so the absolute mapping asks for the new end.
    assert!(
        (after - max_new).abs() < 2.0,
        "after={after} max_new={max_new} height_new={height_new} max_old={max_old}"
    );
}

/// Pressing the thumb while the list is rubber-banded past the top (Rune reports the
/// negative offset through `on_scroll_offset`, as its `watch_tests.rs` overscroll test
/// shows) must move the thumb on the very first point of travel: the clamped anchor
/// starts at the drawn top instead of below zero.
#[test]
fn scrubber_press_during_overscroll_moves_on_the_first_point() {
    use rune::TouchPhase;

    let mut rt = probe_harness();
    // Rubber-band past the top edge with a downward touch drag, until the overscroll
    // exceeds one track-point of content: otherwise a 1-pt move escapes the dead zone
    // on its own and the test cannot tell the anchor is below zero.
    rt.touch(1, TouchPhase::Started, 300.0, 100.0, 0.0);
    for i in 1..=20 {
        rt.touch(
            1,
            TouchPhase::Moved,
            300.0,
            100.0 + 25.0 * i as f32,
            f64::from(i) * 0.016,
        );
        rt.frame(1.0 / 60.0);
        let [offset, max] = rt.state.scroll.scroll_at();
        let height = rt.state.scroll.viewport_h();
        if offset < -max / (height - 2.0 * INSET).max(1.0) {
            break;
        }
    }
    let [overscrolled, max] = rt.state.scroll.scroll_at();
    let height = rt.state.scroll.viewport_h();
    let track = (height - 2.0 * INSET).max(1.0);
    assert!(
        overscrolled < -max / track,
        "touch drag past the top must rubber-band deeper than one track-point: {overscrolled} (max={max}, track={track})"
    );
    rt.touch(1, TouchPhase::Ended, 300.0, 600.0, 0.321);

    // Press the thumb while the published offset is still the negative one; the Down
    // arm reads it raw from the live values.
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);

    // One point of travel must move the thumb at once, not die inside the clamp.
    rt.pointer_move(sx, sy + 1.0);
    rt.frame(1.0 / 60.0);
    let after = rt.state.scroll.scroll_at()[0];
    assert!(
        after > 1.0,
        "thumb did not move on the first point after an overscrolled press: {after} (max={max}, track={track})"
    );
    rt.pointer_up(sx, sy + 1.0);
}

// Thumb/focus machine and geometry unit tests live in `scrubber_probe_tests.rs` (moved to
// keep this file under the 800-line cap).
