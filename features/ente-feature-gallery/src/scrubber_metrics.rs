//! Scrubber geometry constants shared by the state machine and its view.
#![forbid(unsafe_code)]

/// The scrubber strip along the list's right edge.
pub(crate) const TRACK_WIDTH: f32 = 24.0;
/// The thumb's centre runs from this far under the list's top to this far over its bottom.
pub(crate) const INSET: f32 = 24.0;
/// The thumb: 8 × 36, radius 4, 8 in from the list's right edge.
pub(crate) const THUMB: (f32, f32) = (8.0, 36.0);
pub(crate) const THUMB_RIGHT: f32 = 8.0;
/// The thumb's hit area reaches 7 past its sides and 4 past its ends (`inset: -4px -7px`).
pub(crate) const GRIP: (f32, f32) = (7.0, 4.0);
/// The thumb's opacity at rest, and with the pointer over the strip or dragging it.
pub(crate) const REST: f32 = 0.3;
pub(crate) const ACTIVE: f32 = 1.0;
/// Year ticks: 24 × 24 buttons at the strip's right (`date-year-target`), each with an 8 × 2
/// dash 8 in from the right (DateScrubber.tsx:209-241) and a year label 32 right of the
/// rail (DateScrubber.tsx:243-256). Month ticks are 3 × 3 dots 11 right
/// (DateScrubber.tsx:193-207).
pub(crate) const YEAR_BUTTON: f32 = 24.0;
pub(crate) const YEAR_DASH: (f32, f32) = (8.0, 2.0);
pub(crate) const YEAR_LABEL_RIGHT: f32 = 32.0;
pub(crate) const YEAR_HALF: f32 = 12.0;
pub(crate) const DOT: f32 = 3.0;
pub(crate) const DOT_RIGHT: f32 = 11.0;
pub(crate) const DOT_HALF: f32 = 1.5;
/// The floating month pill 88 right of the rail (DateScrubber.tsx:312-328): 14 px month
/// text on `background.elevatedPaper` with a 6 px radius, 5 × 8 padding (MUI `py 0.5` plus
/// the 0.5 px border drawn outside the box; Rune draws it inside, so the padding grows by
/// the border to hold 27 pt), a 0.5 px `stroke.faint` border and a
/// `0 2px 3px rgba(0,0,0,0.1)` shadow.
pub(crate) const PILL_RIGHT: f32 = 88.0;
pub(crate) const PILL_HALF: f32 = 13.5;
pub(crate) const PILL_PAD: (f32, f32) = (8.0, 5.0);
pub(crate) const PILL_RADIUS: f32 = 6.0;
pub(crate) const PILL_BORDER: f32 = 0.5;
/// Back to top: MUI's small Fab (40), 24 in from the list's right and bottom, shown past 500.
pub(crate) const BACK_TO_TOP: f32 = 40.0;
pub(crate) const BACK_TO_TOP_MARGIN: f32 = 24.0;
pub(crate) const BACK_TO_TOP_AFTER: f32 = 500.0;

/// Where the thumb's centre sits for `offset` of `max` in a list `height` tall: the
/// fallback used before the first presented-row range is available. Once mounted,
/// every input phase uses the same row-space mapping.
pub(crate) fn thumb_centre(offset: f32, max: f32, height: f32) -> f32 {
    let fraction = if max > 0.0 { (offset / max).clamp(0.0, 1.0) } else { 0.0 };
    INSET + fraction * (height - 2.0 * INSET).max(1.0)
}
