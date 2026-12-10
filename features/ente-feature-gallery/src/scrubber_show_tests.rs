//! The rail mount machine's total transition table and its two entry paths.
#![forbid(unsafe_code)]

use super::*;
use crate::scrubber::{
    ScrubberShow::{Hidden, Shown},
    ScrubberShowEffect::{Overflow, RetireDrag, SnapOpacity},
    ScrubberShowEvent::{Layout, WidthSuppressed},
    show_step,
};

/// Every state × event pair is named, so the mount decision cannot be re-encoded as a
/// flag or an unhandled pair.
#[test]
fn show_step_names_every_state_and_event_pair() {
    let mut state = Hidden;
    assert_eq!(show_step(&mut state, Layout { can_show: false }), Vec::new());
    assert_eq!(state, Hidden, "a short library stays hidden");

    let mut state = Hidden;
    assert_eq!(
        show_step(&mut state, Layout { can_show: true }),
        vec![Overflow(true), SnapOpacity],
        "the first mount publishes overflow before snapping opacity"
    );
    assert_eq!(state, Shown);

    let mut state = Shown;
    assert_eq!(show_step(&mut state, Layout { can_show: true }), Vec::new());
    assert_eq!(state, Shown, "a shown rail with overflow stays shown");

    let mut state = Shown;
    assert_eq!(show_step(&mut state, Layout { can_show: false }), vec![RetireDrag]);
    assert_eq!(state, Hidden, "a fitting timeline hides the rail");

    let mut state = Hidden;
    assert_eq!(show_step(&mut state, WidthSuppressed), vec![RetireDrag]);
    assert_eq!(state, Hidden, "the width gate is idempotent while hidden");

    let mut state = Shown;
    assert_eq!(show_step(&mut state, WidthSuppressed), vec![RetireDrag]);
    assert_eq!(state, Hidden, "the width gate hides a shown rail");
}

/// The width gate enters the same machine as the overflow decision: it hides the rail and
/// retires a held drag without running a month scan.
#[test]
fn width_gate_suppression_uses_the_mount_machine() {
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
    let mut at = ScrollPos::default();
    at.max = [0.0, total - 300.0];
    at.viewport = [1063.0, 300.0];
    let live = ScrollLive::default();
    live.follow(at);
    live.sync_months(&items, &layout, 300.0);
    assert!(live.shows(), "the short viewport mounts the rail");
    live.transition(ThumbEvent::Pointer(PointerState::Inside));
    live.transition(ThumbEvent::Grab);
    assert!(live.is_dragging());
    live.rail_suppressed();
    assert!(!live.shows(), "the width gate hides the rail");
    assert!(!live.is_dragging(), "the width gate retires the held drag");
}

/// A rail hover at a tick's fraction uses the same maximum the tick was placed with, so it
/// previews that tick's month even when Rune's live maximum differs from the laid-out one.
#[test]
fn offset_space_hover_uses_the_marker_maximum() {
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
    // The last date row plus the last tile row fill this viewport; only the tile row
    // alone does not, so there is exactly one reachable tail row (offset space).
    let tail: f32 = rows[1..].iter().map(|r| r.height(&grid)).sum();
    let viewport = tail - 1.0;
    let max_exact = total - viewport;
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
    at.max = [0.0, max_exact * 10.0];
    at.viewport = [1063.0, viewport];
    live.follow(at);
    live.sync_months(&items, &layout, viewport);
    assert!((live.max_exact_for_test() - max_exact).abs() < 0.01);
    let months = live.months_for_test();
    assert_eq!(months.len(), 2, "two months: {months:?}");
    let first = months[0].clone();
    let frac = first.offset / max_exact;
    live.transition(ThumbEvent::Pointer(PointerState::Inside));
    live.set_hover_frac(frac);
    live.refresh();
    assert_eq!(
        live.pill_label().as_deref(),
        Some(first.label.as_str()),
        "the tick's fraction previews its own month, not the live-max neighbour"
    );
}

/// The width gate hides the rail without invalidating the month cache. Re-enabling the
/// overlay at the same layout version and height must re-evaluate mount eligibility on the
/// cache-hit path and remount the rail (and its accessible slider).
#[test]
fn width_gate_round_trip_remounts_the_scrubber() {
    use crate::machine::GalleryEvent;
    use crate::scrubber_view;
    use ente_ui::tokens::Palette;

    let mut gallery = crate::Gallery::fixture(60);
    gallery.handle(
        GalleryEvent::Resized {
            width: 920.0,
            scale: 1.0,
        },
        None,
    );
    let mut at = ScrollPos::default();
    at.max = [0.0, 9_000.0];
    at.viewport = [896.0, 700.0];
    gallery.scroll.follow(at);
    let p = Palette::for_dark(true);
    let shown = Overlays {
        scrubber: true,
        back_to_top: false,
    };
    let hidden = Overlays {
        scrubber: false,
        back_to_top: false,
    };
    let _ = scrubber_view::overlays::<crate::Gallery>(&gallery, &p, shown);
    assert!(gallery.scroll.shows(), "the eligible rail mounts");
    let _ = scrubber_view::overlays::<crate::Gallery>(&gallery, &p, hidden);
    assert!(!gallery.scroll.shows(), "the width gate hides the rail");
    let _ = scrubber_view::overlays::<crate::Gallery>(&gallery, &p, shown);
    assert!(
        gallery.scroll.shows(),
        "re-enabling the overlay remounts the rail despite the month-cache hit"
    );
}
