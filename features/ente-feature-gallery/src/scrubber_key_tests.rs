//! Keyboard and wheel seeking probes: month-by-month stops, Home/End and pill text.
#![forbid(unsafe_code)]

use super::*;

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
        let label_of = |(year, month): (i32, u8)| format!("{} {}", names[month as usize - 1], year);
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
            assert_eq!(
                pill_own_text(&rt),
                Some(label_of(*want)),
                "Down #{i} rebuilds the pill text for {want:?} ({n} photos)"
            );
        }
        // End jumps to the oldest scroll; Down at the end is a no-op there.
        press(&mut rt, Key::End);
        let [deep, max] = rt.state.scroll.scroll_at();
        assert!(
            (deep - max).abs() < 1.0,
            "End jumps to the oldest scroll: {deep} vs {max}"
        );
        assert_eq!(
            pill_own_text(&rt),
            Some(month_key_label(expected.last().unwrap().0)),
            "End snaps the pill to the oldest month ({n} photos)"
        );
        press(&mut rt, Key::Down);
        let [still, max] = rt.state.scroll.scroll_at();
        assert!(
            (still - max).abs() < 1.0,
            "Down at the last month stays at the end: {still} vs {max}"
        );
        assert_eq!(
            pill_own_text(&rt),
            expected.last().map(|(want, _)| label_of(*want)),
            "End names the oldest month, not the viewport's top row ({n} photos)"
        );
        // Up walk back through every stop, starting with the oldest month's header:
        // End can sit below that header, and the first Up aligns it instead of skipping
        // to the previous month (timeline.ts:77-83).
        for (want, row) in expected.iter().rev() {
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
            assert_eq!(
                pill_own_text(&rt),
                Some(label_of(*want)),
                "Up rebuilds the pill text for {want:?} ({n} photos)"
            );
        }
        press(&mut rt, Key::Home);
        assert_eq!(rt.state.scroll.scroll_at()[0], 0.0, "Home jumps to the newest photos");
        assert_eq!(
            pill_own_text(&rt),
            expected.first().map(|(want, _)| label_of(*want)),
            "Home rebuilds the pill text for the newest month ({n} photos)"
        );
    }
}

/// A wheel scroll while the slider is keyboard-focused must rebuild the pill's text, not
/// only move its live position (the visible range changes in the same frame).
#[test]
fn wheel_scroll_while_focused_updates_the_pill_text() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    assert!(rt.find("scrubber-pill").is_some(), "focus shows the pill");
    let month_label = |view: &rune::Runtime<crate::Gallery>| -> Option<String> {
        let [offset, max] = view.state.scroll.scroll_at();
        let start = view.state.model.visible.as_ref()?.start;
        let crate::machine::LayoutState::Measured(layout) = &view.state.model.layout else {
            return None;
        };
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
        let label = |row: &crate::layout::Row| {
            let crate::layout::Row::Dates(cells) = row else {
                return None;
            };
            view.state
                .model
                .items
                .get(cells.first()?.first)
                .map(|item| format!("{} {}", names[item.day.month() as usize - 1], item.day.year()))
        };
        if max > 0.0 && (offset - max).abs() < 1.0 {
            layout.rows.iter().rev().find_map(label)
        } else {
            layout.rows.iter().take(start + 1).rev().find_map(label)
        }
    };
    let before = pill_own_text(&rt).expect("focused pill before the wheel");
    for _ in 0..4 {
        rt.wheel(500.0, 300.0, -300.0);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt);
    let [offset, _max] = rt.state.scroll.scroll_at();
    assert!(offset > 500.0, "the wheel scrolled the list: {offset}");
    // Cross a month boundary: a stale pill would still show `before`, so requiring the
    // new month is what fails when the text does not rebuild.
    let mut guard = 0;
    while month_label(&rt).as_ref() == Some(&before) && guard < 200 {
        rt.wheel(500.0, 300.0, -300.0);
        rt.frame(1.0 / 60.0);
        guard += 1;
    }
    settle(&mut rt);
    let expected = month_label(&rt).expect("month after the wheel");
    assert_ne!(expected, before, "the wheel crossed a month");
    assert_eq!(
        pill_own_text(&rt),
        Some(expected),
        "the focused pill text follows a wheel scroll"
    );
}
/// Electron's handle maps Right/Down to older and Left/Up to newer
/// (DateScrubber.tsx:279-289); Rune sends +1 for both Up and Right, so the
/// horizontal keys are consumed before on_step.
#[test]
fn right_and_left_follow_electron_directions() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    // Start on a month row, not the title row: Left/Right step between month stops.
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::default(),
    });
    settle(&mut rt);
    let start = rt.state.model.visible.as_ref().unwrap().start;
    rt.key(KeyEvent {
        key: Key::Right,
        mods: Mods::default(),
    });
    settle(&mut rt);
    let older = rt.state.model.visible.as_ref().unwrap().start;
    assert!(older > start, "Right moves older: {older} vs {start}");
    rt.key(KeyEvent {
        key: Key::Left,
        mods: Mods::default(),
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        start,
        "Left moves newer again"
    );
}

/// PageUp/PageDown reach on_step as ±10 and step one month; recorded as a ledger
/// difference from the official handle, which only handles Home/End and arrows.
#[test]
fn page_keys_step_one_month() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::default(),
    });
    settle(&mut rt);
    let start = rt.state.model.visible.as_ref().unwrap().start;
    // The next seek stop is the next month mark on a different row, the same rule
    // `seek_key` uses; requiring exactly that row fails a handler that skips a month.
    let next_row = {
        let months = rt.state.scroll.months_for_test();
        let current = months
            .iter()
            .position(|m| m.row == start)
            .expect("Down lands on a month row");
        months
            .iter()
            .skip(current + 1)
            .find(|m| m.row != start)
            .map(|m| m.row)
            .expect("another month row")
    };
    rt.key(KeyEvent {
        key: Key::PageDown,
        mods: Mods::default(),
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        next_row,
        "PageDown steps exactly one month"
    );
    rt.key(KeyEvent {
        key: Key::PageUp,
        mods: Mods::default(),
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        start,
        "PageUp steps one month newer"
    );
}
