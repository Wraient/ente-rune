//! Low-tail-row probes: the offset space shared by the drag, thumb, pill and ticks when
//! zero or one tail row is reachable, split from `scrubber_state_tests.rs` to stay under
//! the 800-line cap.
#![forbid(unsafe_code)]

use super::*;

/// One reachable tail row leaves the row space two stops wide; a drag must map
/// proportionally to the clamped offset instead of snapping to the two row ends (#86).
#[test]
fn one_tail_row_drag_maps_proportionally() {
    let mut rt = probe_harness_sized("scrubber-one-tail", (1063.0, 240.0), fixture_1);
    let height = rt.state.scroll.viewport_h();
    let [_offset, max] = rt.state.scroll.scroll_at();
    assert!(max > 1.0, "the one-item fixture overflows");
    let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
        panic!("measured")
    };
    let mut tail = 0.0;
    let tail_row = layout
        .rows
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, row)| {
            tail += row.height(&layout.grid);
            (tail >= height).then_some(i)
        })
        .unwrap_or(0);
    assert_eq!(tail_row, 1, "the fixture reaches exactly one tail row");
    let track = (height - 2.0 * INSET).max(1.0);
    let (sx, sy) = rt.find("scrubber-thumb").expect("thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(sx, sy + 0.25 * track);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let [after, max] = rt.state.scroll.scroll_at();
    assert!(
        (after - 0.25 * max).abs() < max * 0.1,
        "a quarter-track drag lands near a quarter of the maximum, not a row end: {after} of {max}"
    );
    rt.pointer_up(sx, sy + 0.25 * track);
    rt.frame(1.0 / 60.0);
}

/// A rail hover at or past the first tail row previews the same oldest month a drag to
/// the list end seeks (DateScrubber.tsx:60-64, :140-147); the tail row can introduce a
/// newer month than the one the endpoint reaches (#72).
#[test]
fn hover_at_the_tail_endpoint_previews_the_oldest_month() {
    use crate::layout::Grid;
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;

    let grid = Grid::for_width(1063.0);
    let mut items = Vec::new();
    for i in 0..5i64 {
        items.push(crate::Item {
            owner_id: 0,
            id: 6 - i,
            creation_time: 6 - i,
            day: date(2026, 12, 1),
            kind: crate::FileKind::Image,
        });
    }
    items.push(crate::Item {
        owner_id: 0,
        id: 1,
        creation_time: 1,
        day: date(2026, 11, 30),
        kind: crate::FileKind::Image,
    });
    let days: Vec<jiff::civil::Date> = items.iter().map(|i| i.day).collect();
    let rows = crate::layout::rows(&days, &grid);
    let total: f32 = rows.iter().map(|r| r.height(&grid)).sum();
    let layout = || {
        LayoutState::Measured(Layout {
            width: 1063.0,
            scale: 1.0,
            grid,
            rows: rows.clone(),
            version: 1,
            target_px: 200,
        })
    };
    let at = |offset: f32, max: f32, viewport: f32| {
        let mut at = ScrollPos::default();
        at.offset = [0.0, offset];
        at.max = [0.0, max];
        at.viewport = [1063.0, viewport];
        at
    };
    // A 400-pt viewport fills from the December tile row (track_rows = 2): hovering the
    // first tail row must not preview its December month when the endpoint reaches
    // November below it.
    let viewport = 400.0;
    let max = total - viewport;
    let live = ScrollLive::default();
    live.follow(at(0.0, max, viewport));
    live.sync_months(&items, &layout(), viewport);
    live.transition(ThumbEvent::Pointer(PointerState::Inside));
    let months = live.months_for_test();
    assert_eq!(months.len(), 2, "two months: {months:?}");
    assert_eq!(months.last().unwrap().label, "November 2026");
    // 0.99 of a two-row tail rounds to the first tail row, whose own month is December;
    // the endpoint must still preview the oldest month a drag there reaches.
    live.set_hover_frac(0.99);
    live.refresh();
    assert_eq!(
        live.pill_label().as_deref(),
        Some("November 2026"),
        "the rail endpoint previews the oldest month, not the tail row's first month"
    );

    // A viewport filled by the last date row plus the last tile row but not by the tile
    // row alone reaches exactly one tail row: the focused End pill must still snap to the
    // oldest month in offset space (#86).
    let tail: f32 = rows[1..].iter().map(|r| r.height(&grid)).sum();
    let viewport = tail - 1.0;
    let max = total - viewport;
    assert!(max > 1.0, "the title row still overflows: {max}");
    let live = ScrollLive::default();
    live.follow(at(max, max, viewport));
    live.sync_months(&items, &layout(), viewport);
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    live.refresh();
    assert_eq!(
        live.pill_label().as_deref(),
        Some("November 2026"),
        "End in offset space snaps to the oldest month"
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
            owner_id: 0,
            creation_time: id,
            day: date(2026, 11, 1),
            kind: crate::FileKind::Image,
        });
        id -= 1;
    }
    for _ in 0..10 {
        items.push(crate::Item {
            owner_id: 0,
            id,
            creation_time: id,
            day: date(2026, 10, 1),
            kind: crate::FileKind::Image,
        });
        id -= 1;
    }
    items.push(crate::Item {
        owner_id: 0,
        id,
        creation_time: id,
        day: date(2026, 9, 1),
        kind: crate::FileKind::Image,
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

/// A packed date row that holds two months must name the same (first) month while the
/// slider is focused and after a Grab without movement; End still snaps to the oldest
/// month (#86).
#[test]
fn packed_row_offset_space_names_one_month_across_drag_start() {
    use crate::layout::{Grid, Row};
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;

    let grid = Grid::for_width(1063.0);
    let items = vec![
        crate::Item {
            owner_id: 0,
            id: 2,
            creation_time: 2,
            day: date(2026, 1, 1),
            kind: crate::FileKind::Image,
        },
        crate::Item {
            owner_id: 0,
            id: 1,
            creation_time: 1,
            day: date(2025, 12, 31),
            kind: crate::FileKind::Image,
        },
    ];
    let days: Vec<jiff::civil::Date> = items.iter().map(|i| i.day).collect();
    // An album/feed layout without a title row: the packed date row starts at offset 0.
    let rows: Vec<Row> = crate::layout::rows(&days, &grid).into_iter().skip(1).collect();
    assert!(
        matches!(rows.first(), Some(Row::Dates(cells)) if cells.len() == 2),
        "the two months share one packed date row: {rows:?}"
    );
    let total: f32 = rows.iter().map(|r| r.height(&grid)).sum();
    // One tail row reachable: the tile row alone fills the viewport.
    let viewport = rows[1].height(&grid) - 1.0;
    let max = total - viewport;
    let layout = LayoutState::Measured(Layout {
        width: 1063.0,
        scale: 1.0,
        grid,
        rows,
        version: 1,
        target_px: 200,
    });
    let live = ScrollLive::default();
    let mut at = ScrollPos::default();
    at.offset = [0.0, 0.0];
    at.max = [0.0, max];
    at.viewport = [1063.0, viewport];
    live.follow(at);
    live.sync_months(&items, &layout, viewport);
    live.set_visible(0..2);
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    live.refresh();
    assert_eq!(
        live.pill_label().as_deref(),
        Some("January 2026"),
        "the focused packed row keeps its first month"
    );
    live.transition(ThumbEvent::Grab);
    live.refresh();
    assert_eq!(
        live.pill_label().as_deref(),
        Some("January 2026"),
        "a Grab without movement keeps the same month"
    );
    // End still snaps to the oldest month.
    at.offset = [0.0, max];
    live.follow(at);
    live.refresh();
    assert_eq!(
        live.pill_label().as_deref(),
        Some("December 2025"),
        "End snaps to the oldest month"
    );
}

/// A drag that outlives the rail (the window grows until the one-item timeline fits) loses
/// its pointer release with the unmounted grip. Hiding must retire the gesture, so a later
/// remount is resting and its hover preview works instead of early-returning as dragging.
#[test]
fn unmounting_the_rail_mid_drag_retires_the_gesture() {
    let mut rt = probe_harness_sized("scrubber-unmount", (1063.0, 240.0), fixture_1);
    assert!(rt.state.scroll.scroll_at()[1] > 1.0, "the short viewport overflows");
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.scroll.is_dragging(), "the press holds the drag");
    rt.set_viewport((1063.0, 900.0), 1.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert!(
        rt.find("scrubber").is_none(),
        "the rail unmounts when the timeline fits"
    );
    assert!(!rt.state.scroll.is_dragging(), "hiding retires the held drag");
    rt.set_viewport((1063.0, 240.0), 1.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert!(rt.find("scrubber").is_some(), "shrinking remounts the rail");
    assert!(
        !rt.state.scroll.is_dragging(),
        "a remount does not restore the old drag"
    );
    let (x, y) = rt.find("scrubber").expect("scrubber rail");
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("scrubber-pill").is_some(),
        "hover still previews after the remount"
    );
}

/// Hiding the rail clears a held drag and pointer state, so a later remount cannot restore
/// `Visible(Dragging)` and swallow hover (`rail_hidden` at the view's mount gate).
#[test]
fn hiding_the_rail_retires_a_held_drag() {
    let live = ScrollLive::default();
    let mut at = ScrollPos::default();
    at.max = [0.0, 9_000.0];
    at.viewport = [1063.0, 587.0];
    live.follow(at);
    live.transition(ThumbEvent::Pointer(PointerState::Inside));
    live.transition(ThumbEvent::Grab);
    assert!(live.is_dragging(), "the press holds the drag");
    live.rail_hidden();
    assert!(!live.is_dragging(), "hiding retires the drag");
    assert!(!live.pointer_over(), "hiding clears the pointer state");
    live.follow(at);
    assert!(!live.is_dragging(), "a remount stays resting");
}

/// Overflow can end while a drag is held: the thumb machine keeps the gesture in the
/// `Hidden(Dragging)` state. Hiding the rail must release either visibility variant.
#[test]
fn hiding_the_rail_releases_a_drag_hidden_by_overflow_end() {
    let live = ScrollLive::default();
    let at = |max: f32| {
        let mut at = ScrollPos::default();
        at.max = [0.0, max];
        at.viewport = [1063.0, 587.0];
        at
    };
    live.follow(at(9_000.0));
    live.transition(ThumbEvent::Pointer(PointerState::Inside));
    live.transition(ThumbEvent::Grab);
    assert!(live.is_dragging());
    live.follow(at(0.0));
    assert!(live.is_dragging(), "the hidden thumb still holds the drag");
    live.rail_hidden();
    assert!(!live.is_dragging(), "hiding releases the hidden drag");
    live.follow(at(9_000.0));
    assert!(!live.is_dragging(), "restored overflow does not revive it");
}

/// A held drag that seeks a row, crosses into offset space on a height change, moves to
/// the top, then returns to row space must seek that row again: the offset seek replaces
/// the row-space request instead of leaving it cached as already satisfied.
#[test]
fn drag_row_record_does_not_survive_an_offset_space_crossing() {
    let mut rt = probe_harness_sized("scrubber-crossing", (1063.0, 200.0), fixture_1);
    let tail_row = |rt: &rune::Runtime<crate::Gallery>| {
        let height = rt.state.scroll.viewport_h();
        let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
            panic!("measured")
        };
        let mut tail = 0.0;
        layout
            .rows
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, row)| {
                tail += row.height(&layout.grid);
                (tail >= height).then_some(i)
            })
            .unwrap_or(0)
    };
    let height = rt.state.scroll.viewport_h();
    let track = (height - 2.0 * INSET).max(1.0);
    let rows = tail_row(&rt);
    assert_eq!(rows, 2, "two tail rows: row space");
    let target = 2;
    let y = INSET + target as f32 / rows as f32 * track;
    let (sx, sy) = rt.find("scrubber-thumb").expect("scrubber-thumb mounted");
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(sx, y);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(rt.state.model.visible.as_ref().unwrap().start, target);

    // Grow the viewport until one tail row remains, move to the top, then restore.
    rt.set_viewport((1063.0, 240.0), 1.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(tail_row(&rt), 1, "one tail row: offset space");
    rt.pointer_move(sx, INSET - 5.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        0,
        "the offset drag reached the top"
    );
    rt.set_viewport((1063.0, 200.0), 1.0);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    rt.pointer_move(sx, y);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert_eq!(
        rt.state.model.visible.as_ref().unwrap().start,
        target,
        "returning to the row interval re-seeks after the offset crossing"
    );
}

fn fixture_30() -> crate::Gallery {
    crate::Gallery::fixture(30).with_manual_decoder()
}

/// The rail's first mounted frame draws the resting 0.3 thumb with no tween: Electron's
/// opacity is a CSS transition, which does not run on the official first mount
/// (DateScrubber.tsx:166-168), and the rail mounts before the first scroll report.
#[test]
fn first_mounted_rail_shows_the_resting_thumb() {
    use rune::{App, AppSpec, Env};

    let spec = AppSpec {
        setup: Some(|g: &mut crate::Gallery, waker| g.start(&waker)),
        poll: Some(|g: &mut crate::Gallery, now, tx| g.poll(now, tx)),
        ..AppSpec::new(
            "scrubber-first-mount",
            (1063.0, 623.0),
            super::fixture_600,
            super::probe_view,
        )
    };
    let mut rt = App::new(spec).headless_runtime((1063.0, 623.0), Env::new(true, 1.0));
    for frame in 0..120 {
        rt.frame(1.0 / 60.0);
        let opacity = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("scrubber-thumb"))
            .map(|e| e.opacity);
        if let Some(opacity) = opacity {
            assert!(
                (opacity - REST).abs() < 0.01,
                "the first mounted frame shows the resting thumb, not a tween: \
                 {opacity} at frame {frame}"
            );
            return;
        }
    }
    panic!("the scrubber never mounted");
}

/// A settled gallery keeps the resting thumb visible (the scene-capture state).
#[test]
fn settled_gallery_keeps_the_resting_thumb() {
    let rt = probe_harness();
    let opacity = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("scrubber-thumb"))
        .map(|e| e.opacity)
        .expect("the settled gallery mounts the scrubber");
    assert!(
        (opacity - REST).abs() < 0.01,
        "the settled gallery shows the resting thumb: {opacity}"
    );
}

/// Removing the banner mid-drag moves the rail back up; the held grab anchor must follow
/// the live rail top (the mirror of insertion, DateScrubber.tsx:69-75, :126-147). The
/// banner clears through the sync machine's real events, not a direct feed write.
#[test]
fn scrubber_drag_anchor_survives_the_sync_banner_being_removed() {
    use ente_sync::Event as EngineEvent;

    let mut rt = probe_harness_sized("scrubber-remove", (1063.0, 623.0), fixture_30);
    rt.update(|g, _| g.set_sync_degraded("network timeout"));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert!(rt.find("gallery-sync-error").is_some(), "the banner mounts");
    rt.update(|_, tx| tx.scroll_to_instant(crate::view::VIEWPORT, 0.0, 1e9));
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let height = rt.state.scroll.viewport_h();
    let track = (height - 2.0 * INSET).max(1.0);
    let tail_row = |rt: &rune::Runtime<crate::Gallery>| {
        let height = rt.state.scroll.viewport_h();
        let crate::machine::LayoutState::Measured(layout) = &rt.state.model.layout else {
            panic!("measured")
        };
        let mut tail = 0.0;
        layout
            .rows
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, row)| {
                tail += row.height(&layout.grid);
                (tail >= height).then_some(i)
            })
            .unwrap_or(0)
    };
    let rows = tail_row(&rt);
    let target = rows / 2;
    let rail_top = |rt: &rune::Runtime<crate::Gallery>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("scrubber"))
            .map(|e| e.rect[1])
            .expect("scrubber rail")
    };
    let top = rail_top(&rt);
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
        "the drag reaches the mid-track target before the banner clears"
    );
    let held = rt.find("scrubber-thumb").expect("thumb").1;

    // The real sync path: Failed(Sync) -> SyncDone -> Loading(Synced) -> a short
    // Timeline page built from the same items -> Live (no banner).
    rt.update(|g, _| {
        let files: Vec<ente_store::File> = g
            .model
            .items
            .iter()
            .map(|item| ente_store::File {
                owner_id: 0,
                id: item.id,
                title: String::new(),
                creation_time: item.creation_time,
                kind: "image".into(),
                width: None,
                height: None,
                visibility: "visible".into(),
            })
            .collect();
        let counts = ente_store::Counts {
            collections: 1,
            files: files.len() as i64,
            trash: 0,
        };
        let _ = crate::machine::step(
            &mut g.model,
            crate::machine::GalleryEvent::Engine(EngineEvent::SyncDone(counts)),
        );
        let _ = g.handle(crate::machine::GalleryEvent::Engine(EngineEvent::Timeline(files)), None);
    });
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    assert!(rt.find("gallery-sync-error").is_none(), "the banner is removed");
    let height_after = rt.state.scroll.viewport_h();
    let rows_after = tail_row(&rt).max(1) as f32;
    let row_step = (height_after - 2.0 * INSET).max(1.0) / rows_after;
    let lift = top - rail_top(&rt);
    assert!(
        lift > 20.0,
        "removal lifts the rail by more than a row: lift {lift}, row step {row_step}"
    );
    rt.pointer_move(sx, y + 0.5);
    rt.frame(1.0 / 60.0);
    settle(&mut rt);
    let after = rt.find("scrubber-thumb").expect("thumb").1;
    assert!(
        (after - held).abs() <= row_step + 0.5,
        "the held thumb stays under the pointer after removal: {after} vs {held}, \
         lift {lift}, row step {row_step}"
    );
}

/// `sync_months` owns the mount decision: when the timeline stops overflowing it hides
/// the rail and retires a held drag in the same event (the view only reads the result).
#[test]
fn sync_hiding_the_rail_retires_a_held_drag() {
    use crate::layout::Grid;
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;

    let grid = Grid::for_width(1063.0);
    let items: Vec<crate::Item> = (0..5)
        .map(|i| {
            let id = 5 - i;
            crate::Item {
                owner_id: 0,
                id,
                creation_time: id,
                day: date(2026, 1, 1),
                kind: crate::FileKind::Image,
            }
        })
        .collect();
    let days: Vec<jiff::civil::Date> = items.iter().map(|i| i.day).collect();
    let rows = crate::layout::rows(&days, &grid);
    let total: f32 = rows.iter().map(|r| r.height(&grid)).sum();
    let layout = LayoutState::Measured(Layout {
        width: 1063.0,
        scale: 1.0,
        grid,
        rows,
        version: 1,
        target_px: 200,
    });
    let at = |max: f32| {
        let mut at = ScrollPos::default();
        at.max = [0.0, max];
        at.viewport = [1063.0, 300.0];
        at
    };
    let live = ScrollLive::default();
    live.follow(at(total - 300.0));
    live.sync_months(&items, &layout, 300.0);
    assert!(live.shows(), "the short viewport overflows");
    live.transition(ThumbEvent::Pointer(PointerState::Inside));
    live.transition(ThumbEvent::Grab);
    assert!(live.is_dragging());
    live.follow(at(0.0));
    live.sync_months(&items, &layout, 900.0);
    assert!(!live.shows(), "the tall viewport fits");
    assert!(!live.is_dragging(), "hiding retires the held drag in sync_months");
}
