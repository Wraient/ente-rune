//! Focus-machine probes: reversed focus/blur order, stale blurs and a focused year
//! without a hover sample. Kept out of the state tests to stay under the 800-line cap.
#![forbid(unsafe_code)]

use super::*;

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

/// A focused year with no hover sample must not borrow the slider's scroll preview, and a
/// focused slider must still show the presented row's month.
#[test]
fn focused_year_without_hover_has_no_pill() {
    use crate::layout::Grid;
    use crate::machine::{Layout, LayoutState};
    use jiff::civil::date;
    let item = crate::Item {
        owner_id: 0,
        id: 1,
        creation_time: 1,
        day: date(2026, 5, 20),
        kind: crate::FileKind::Image,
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
    // Publish a presented row, so the "no pill" fallback is the year focus's doing and
    // not a missing range.
    live.set_visible(0..1);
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
        "a focused year with no hover sample does not borrow the slider preview"
    );
    live.focus_event(FocusEvent::Slider {
        inside: true,
        visible: true,
    });
    live.refresh();
    assert_eq!(
        live.pill_label().as_deref(),
        Some("May 2026"),
        "slider focus shows the presented row's month"
    );
}
