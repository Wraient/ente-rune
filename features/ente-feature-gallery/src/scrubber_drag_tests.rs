//! Press-anchored drag probes: coalesced reversals and relayouts that change row keys.
#![forbid(unsafe_code)]

use super::*;

/// Two drag moves handled before the presented range catches up must still honour the
/// second (reversal) row: the presented start can lag the row the drag just issued.
#[test]
fn scrubber_drag_reversal_seeks_the_pointer_row_before_the_range_catches_up() {
    let mut rt = probe_harness();
    // Establish a non-zero presented row so the coalesced pair starts from a known row.
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::default(),
    });
    settle(&mut rt);
    let start = rt.state.model.visible.as_ref().unwrap().start;
    assert!(start > 0);
    let height = rt.state.scroll.viewport_h();
    let track = (height - 2.0 * INSET).max(1.0);
    let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
        panic!("measured");
    };
    let rows = end_row(layout, height);
    assert!(rows > start + 2);
    let y = |row: usize| INSET + row as f32 / rows as f32 * track;
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    // Evidence the drag reaches seek_track: one observed step to start + 1.
    rt.pointer_move(sx, y(start + 1));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        start + 1,
        "the drag's first step seeks"
    );
    // Both moves in one frame: seek one row down, then back before the presented range
    // publishes either request.
    rt.pointer_move(sx, y(start + 2));
    rt.pointer_move(sx, y(start + 1));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        start + 1,
        "the reversal back to the previous row must move the viewport"
    );
}
/// A held drag whose row keys change under it must re-seek the same row index in the new
/// layout instead of trusting the record made against the old keys.
#[test]
fn scrubber_drag_reseeks_after_a_relayout_changes_row_keys() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.focus("scrubber-thumb", true));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::default(),
    });
    settle(&mut rt);
    let start = rt.state.model.visible.as_ref().unwrap().start;
    let target = start + 2;
    let height = rt.state.scroll.viewport_h();
    let track = (height - 2.0 * INSET).max(1.0);
    let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
        panic!("measured");
    };
    let rows = end_row(layout, height);
    assert!(rows > target);
    let y = |row: usize, rows: usize, track: f32| INSET + row as f32 / rows as f32 * track;
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(sx, y(target, rows, track));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(rt.state.model.visible.as_ref().unwrap().start, target);

    // Fewer columns regroup every date and tile row, so every row key changes.
    rt.set_viewport((700.0, 623.0), 1.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let after_resize = rt.state.model.visible.as_ref().expect("visible after resize").start;
    assert_ne!(after_resize, target, "the relayout changed the presented row");
    let height = rt.state.scroll.viewport_h();
    let track = (height - 2.0 * INSET).max(1.0);
    let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
        panic!("measured");
    };
    let rows = end_row(layout, height);
    assert!(rows > target);
    rt.pointer_move(sx, y(target, rows, track));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        target,
        "the held drag re-seeks the row index after the keys changed"
    );
}
