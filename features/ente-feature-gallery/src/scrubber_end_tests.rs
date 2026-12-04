//! Input continuity probes through the mounted scrubber.
#![forbid(unsafe_code)]
use crate::scrubber_probe_tests::{probe_harness, settle};
use rune::{Key, KeyEvent, Mods};

fn centre(rt: &rune::Runtime<crate::Gallery>, key: &str) -> f32 {
    let e = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap();
    e.rect[1] + e.rect[3] / 2.0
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
    let rail = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("scrubber"))
        .unwrap();
    assert!(
        (before - (rail.rect[1] + rail.rect[3] - crate::scrubber::INSET)).abs() < 1.0,
        "End must place the thumb at the shared track endpoint"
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
    rt.pointer_up(x, y - 60.0);
    settle(&mut rt);
    assert!((centre(&rt, "scrubber-thumb") - held).abs() < 0.1, "Up moved the thumb");
    assert!(
        (centre(&rt, "scrubber-pill") - held).abs() < 1.0,
        "released pill separated"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("scrubber-thumb") && !e.focused),
        "pointer dragging keeps keyboard focus off the slider"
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
        let expected = button.label.unwrap().strip_prefix("Jump to ").unwrap().to_owned();
        assert!(
            rt.elements().iter().any(|e| e.text.as_deref() == Some(&expected)),
            "focus previews the named month"
        );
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
        let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
            panic!("measured")
        };
        let row = rt.state.model.visible.as_ref().unwrap().start;
        let crate::layout::Row::Dates(cells) = &layout.rows[row] else {
            panic!("year seek must present its date header")
        };
        assert!(cells.iter().any(|c| rt.state.model.items[c.first].day.year() == 2025));
        assert!(
            rt.elements().iter().any(|e| e.text.as_deref() == Some(&expected)),
            "activation keeps the named pill"
        );
    }
}

#[test]
fn back_to_top_keyboard_activation_returns_home_with_focus() {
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
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("back-to-top") && e.focused && e.opacity == 0.0)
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
            day: date(2026, 5, 20),
        },
        crate::Item {
            id: 2,
            day: date(2026, 5, 20),
        },
        crate::Item {
            id: 1,
            day: date(2026, 5, 20),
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
