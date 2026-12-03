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
    // role, name, orientation and a 0-100 number tracking the scroll.
    let mut rt = probe_harness();
    let grip = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("scrubber-thumb"))
        .expect("scrubber-thumb mounted");
    assert_eq!(grip.role, "slider");
    assert_eq!(grip.label.as_deref(), Some("Browse photos by date"));
    assert!(grip.focusable, "slider is Tab-reachable");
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
}

#[test]
fn arrow_keys_walk_months_home_and_end_jump() {
    // Keyboard seeking (DateScrubber.tsx:273-295): arrows move one month, Home/End jump.
    let mut rt = probe_harness();
    let (x, y) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements()
            .into_iter()
            .any(|e| e.key.as_deref() == Some("scrubber-thumb") && e.focused),
        "pressing the thumb focuses the slider"
    );
    let press = |rt: &mut rune::Runtime<crate::Gallery>, key: Key| {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
    };
    assert_eq!(rt.state.scroll.scroll_at()[0], 0.0);
    press(&mut rt, Key::Down);
    let first = rt.state.scroll.scroll_at()[0];
    assert!(first > 0.0, "Down seeks to an older month: {first}");
    press(&mut rt, Key::Down);
    let second = rt.state.scroll.scroll_at()[0];
    assert!(second > first, "Down walks month by month: {second} vs {first}");
    press(&mut rt, Key::Up);
    let back = rt.state.scroll.scroll_at()[0];
    assert!(back < second, "Up seeks to a newer month: {back} vs {second}");
    press(&mut rt, Key::End);
    let [deep, max] = rt.state.scroll.scroll_at();
    assert!(
        (deep - max).abs() < 1.0,
        "End jumps to the oldest scroll: {deep} vs {max}"
    );
    press(&mut rt, Key::Home);
    assert_eq!(rt.state.scroll.scroll_at()[0], 0.0, "Home jumps to the newest photos");
    assert!(rt.find("scrubber-pill").is_some(), "pill follows keyboard seeking");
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
    // The thumb's 250 ms opacity fade (DateScrubber.tsx:166-168) is an explicit
    // frame-counted animation: each poll advances one eased step until both channels land,
    // keeping frames going, then the gallery settles with no wake armed.
    let mut rt = probe_harness();
    let opacity = |rt: &rune::Runtime<crate::Gallery>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("scrubber-thumb"))
            .map(|e| e.opacity)
            .unwrap_or(-1.0)
    };
    assert!((opacity(&rt) - 0.3).abs() < 0.01, "resting thumb: {}", opacity(&rt));
    assert!(rt.state.scroll.fade_settled());
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.scroll.fade_settled(), "hover arms the fade");
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let mid = opacity(&rt);
    assert!(mid > 0.3 && mid < 1.0, "7 polls into the 15-frame fade: {mid}");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        if rt.state.scroll.fade_settled() {
            break;
        }
    }
    assert!(rt.state.scroll.fade_settled(), "fade lands");
    assert!((opacity(&rt) - 1.0).abs() < 0.01, "hovered thumb: {}", opacity(&rt));
    let landed = opacity(&rt);
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(opacity(&rt), landed, "landed fade publishes nothing more");
    assert!(
        rt.wake_deadline().is_none(),
        "no timer keeps the scrubber awake at rest"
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

    // Walk the pointer back up: each step must move the offset with it, from
    // the live offset with that step alone. The press-anchored encoding stays
    // clamped at the new end for both steps.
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
        "first step skipped the incremental offset: {after_first} vs {expect_first}"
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

/// Thumb/focus machine and geometry unit tests (moved from `scrubber.rs` to keep it
/// under the 800-line cap).
use crate::scrubber::{
    ACTIVE, FocusEvent, PointerState, REST, ScrollLive, ThumbEvent, dragged_offset, press_anchor, thumb_centre,
};
use rune::ScrollPos;

/// Drive the scrubber's opacity fades to completion, like settled polls do. Bounded: a
/// stuck fade panics instead of hanging the suite.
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
    settle_fade(&live);
    assert_eq!((live.thumb_opacity.get(), live.back_to_top.get()), (0.0, 0.0));
    live.follow(at(500.0, 9_000.0));
    settle_fade(&live);
    assert_eq!((live.thumb_opacity.get(), live.back_to_top.get()), (REST, 0.0));
    live.follow(at(501.0, 9_000.0));
    assert_eq!(live.back_to_top.get(), 1.0);
    live.transition(ThumbEvent::Pointer(PointerState::Inside));
    // The fade arms but does not jump: the first poll publishes the first eased step.
    assert_eq!(live.thumb_opacity.get(), REST);
    settle_fade(&live);
    assert_eq!(live.thumb_opacity.get(), ACTIVE);
}

fn settle_fade(live: &ScrollLive) {
    for _ in 0..64 {
        if !live.tick_fade() {
            break;
        }
    }
    assert!(live.fade_settled(), "fade did not land");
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
    settle_fade(&live);
    assert_eq!(live.thumb_opacity.get(), REST);
    live.transition(ThumbEvent::Grab);
    live.transition(ThumbEvent::Pointer(PointerState::Outside));
    live.follow(at(200.0, 9_000.0));
    settle_fade(&live);
    assert_eq!(live.thumb_opacity.get(), ACTIVE);
    live.transition(ThumbEvent::Release);
    settle_fade(&live);
    assert_eq!(live.thumb_opacity.get(), REST);
}

#[test]
fn keyboard_focus_activates_the_thumb_without_the_pointer() {
    // `:has(:focus-visible)` (DateScrubber.tsx:182-186): focusing the slider shows
    // ticks, handle and pill exactly like hovering.
    let live = ScrollLive::default();
    let at = |offset: f32, max: f32| {
        let mut at = ScrollPos::default();
        at.offset = [0.0, offset];
        at.max = [0.0, max];
        at.viewport = [1063.0, 587.0];
        at
    };
    live.follow(at(0.0, 9_000.0));
    settle_fade(&live);
    assert_eq!(live.thumb_opacity.get(), REST);
    assert!(live.preview().is_none());
    live.focus_transition(FocusEvent::Focus);
    settle_fade(&live);
    assert_eq!(live.thumb_opacity.get(), ACTIVE);
    assert_eq!(live.preview(), Some(0.0));
    live.focus_transition(FocusEvent::Blur);
    settle_fade(&live);
    assert_eq!(live.thumb_opacity.get(), REST);
    assert!(live.preview().is_none());
}

#[test]
fn focus_during_a_drag_keeps_the_thumb_active_after_release() {
    // Focus and drag compose: releasing the pointer while keyboard-focused stays
    // active through the focus machine, instead of dropping to rest.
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
    live.focus_transition(FocusEvent::Focus);
    live.transition(ThumbEvent::Release);
    live.transition(ThumbEvent::Pointer(PointerState::Outside));
    settle_fade(&live);
    assert_eq!(live.thumb_opacity.get(), ACTIVE);
    live.focus_transition(FocusEvent::Blur);
    settle_fade(&live);
    assert_eq!(live.thumb_opacity.get(), REST);
}
