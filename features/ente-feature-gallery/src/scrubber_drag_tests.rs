//! Press-anchored drag probes: coalesced reversals, relayouts that change row keys and the
//! live rail anchor that survives a degraded-sync banner or a resize.
#![forbid(unsafe_code)]

use super::*;

/// A degraded-sync banner inserted above the grid moves the rail mid-drag. The held gesture
/// must rebase its anchor on the live rail top (DateScrubber.tsx:69-75, :126-147): a Move
/// at the same window point keeps the thumb where the pointer holds it, instead of seeking
/// a banner-height lower. The following resize must keep that anchor too.
#[test]
fn scrubber_drag_anchor_survives_the_sync_banner_and_a_resize() {
    let mut rt = probe_harness();
    // Press at End (the thumb's drawn place) and drag to mid-track, so a banner-height
    // shift cannot be absorbed by the clamp at either end.
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let height = rt.state.scroll.viewport_h();
    let track = (height - 2.0 * INSET).max(1.0);
    let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
        panic!("measured");
    };
    let rows = end_row(layout, height);
    let end = rt.state.model.visible.as_ref().unwrap().start;
    assert_eq!(end, rows, "End presents the tail row");
    // Press at the End thumb, then drag to the middle of the track: a banner-height
    // shift must miss by about that height there, not by the two-row margin near End.
    let target = rows / 2;
    assert!(rows > target, "target row {target} is mid-track below End {end}");
    let rail_top = |rt: &rune::Runtime<crate::Gallery>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("scrubber"))
            .map(|e| e.rect[1])
            .expect("scrubber rail")
    };
    let thumb_centre = |rt: &rune::Runtime<crate::Gallery>| rt.find("scrubber-thumb").expect("thumb").1;
    let top = rail_top(&rt);
    assert!(top.abs() < 1.0, "the probe rail starts at the window top: {top}");
    let y = top + INSET + target as f32 / rows as f32 * track;
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(sx, y);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        target,
        "the drag reaches the mid-track target row"
    );
    let held = thumb_centre(&rt);

    // The banner appears above the list: the rail's top moves down and the viewport
    // shrinks, while the pointer is still held at the target's window point.
    rt.update(|g, _| g.set_sync_degraded("network timeout"));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert!(rt.find("gallery-sync-error").is_some(), "the banner mounts");
    let banner_rail_top = rail_top(&rt);
    let height_after = rt.state.scroll.viewport_h();
    let crate::machine::LayoutState::Measured(after_layout) = &rt.state.model.layout else {
        panic!("measured after the banner");
    };
    let rows_after = end_row(after_layout, height_after).max(1) as f32;
    let row_step = (height_after - 2.0 * INSET).max(1.0) / rows_after;
    let shift = banner_rail_top - top;
    assert!(
        shift > 20.0,
        "the banner moves the rail down by more than a row: shift {shift}, row step {row_step}"
    );
    // A Move at the same window point: the pointer has not travelled. The fixed anchor
    // lands on the same window position (within one quantised row); the old fixed-top
    // anchor would land `shift` lower.
    rt.pointer_move(sx, y + 0.5);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let after_banner = thumb_centre(&rt);
    assert!(
        (after_banner - held).abs() <= row_step + 0.5,
        "the held thumb stays under the pointer after the banner: {after_banner} vs {held}, \
         shift {shift}, row step {row_step}"
    );

    // A taller window resizes the track under the same held gesture; the anchor still
    // holds because every Move reads the fresh height and rows.
    rt.set_viewport((1063.0, 723.0), 1.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let height_resized = rt.state.scroll.viewport_h();
    let crate::machine::LayoutState::Measured(resized_layout) = &rt.state.model.layout else {
        panic!("measured after the resize");
    };
    let rows_resized = end_row(resized_layout, height_resized).max(1) as f32;
    let row_step = (height_resized - 2.0 * INSET).max(1.0) / rows_resized;
    rt.pointer_move(sx, y + 0.5);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let after_resize = thumb_centre(&rt);
    assert!(
        (after_resize - held).abs() <= row_step + 0.5,
        "the held thumb stays under the pointer across a resize: {after_resize} vs {held}, \
         row step {row_step}"
    );
}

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

/// A keyboard seek during a held drag moves the viewport to another month; the drag's
/// requested row belongs to the pointer's old gesture, so the next Move inside that stale
/// row's interval must seek the pointer's row again (#86).
#[test]
fn keyboard_seek_during_a_drag_retires_the_requested_row() {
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
    let y = |row: usize| INSET + row as f32 / rows as f32 * track;
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(sx, y(target));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(rt.state.model.visible.as_ref().unwrap().start, target);

    // The focused slider takes a keyboard seek while the pointer is still down.
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::default(),
    });
    settle(&mut rt);
    let keyboard_row = rt.state.model.visible.as_ref().unwrap().start;
    assert_ne!(keyboard_row, target, "the key seek moved the viewport");
    // The pointer stays inside the interval it last requested before the key seek.
    rt.pointer_move(sx, y(target) + 0.25);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        target,
        "the held drag re-seeks its pointer row after the keyboard seek"
    );
}

/// A drag held at the rail's end must re-seek the list end after a banner shrinks the
/// viewport: the same last-row request is now short of the new maximum, and the same-row
/// guard must re-issue the end seek instead of leaving the viewport short.
#[test]
fn scrubber_drag_end_reseeks_after_the_banner_shrinks_the_viewport() {
    let mut rt = probe_harness();
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [start, max_before] = rt.state.scroll.scroll_at();
    assert!(
        (start - max_before).abs() < 1.0,
        "start at the end: {start} of {max_before}"
    );
    let rail_top = |rt: &rune::Runtime<crate::Gallery>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("scrubber"))
            .map(|e| e.rect[1])
            .expect("scrubber rail")
    };
    let track_now = |rt: &rune::Runtime<crate::Gallery>| (rt.state.scroll.viewport_h() - 2.0 * INSET).max(1.0);
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    // Record the last-row request while the rail is still at its old top.
    rt.pointer_move(sx, rail_top(&rt) + INSET + track_now(&rt));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [at_end, max_before] = rt.state.scroll.scroll_at();
    assert!((at_end - max_before).abs() < 1.0, "the drag reaches the end");

    // The banner shrinks the viewport (the maximum grows) while the pointer is held.
    rt.update(|g, _| g.set_sync_degraded("network timeout"));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [short, max_after] = rt.state.scroll.scroll_at();
    assert!(
        max_after > max_before + 20.0,
        "the banner moves the end farther away: {max_after} vs {max_before}"
    );
    assert!(
        short < max_after - 20.0,
        "the kept offset is short of the new end: {short} of {max_after}"
    );
    // The pointer still selects the last row at the new rail bottom; the seek must reach
    // the new end rather than no-op on the same row record.
    rt.pointer_move(sx, rail_top(&rt) + INSET + track_now(&rt));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [end, max_now] = rt.state.scroll.scroll_at();
    assert!(
        (end - max_now).abs() < 1.0,
        "the held end drag reaches the new end: {end} of {max_now}"
    );
}
