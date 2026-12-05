//! The rail's mount event and the held-drag retirement it drives, split out of
//! `scrubber.rs` to keep each file under the 800-line cap.
#![forbid(unsafe_code)]

use super::{
    PointerState, ScrollLive, ScrubberShow, ScrubberShowEffect, ScrubberShowEvent, ThumbEvent, opacities, show_step,
};
use crate::timeline::MonthMark;

impl ScrollLive {
    /// Whether the rail mounts: Electron only renders the scrubber with months, overflow
    /// and a viewport taller than 64 (`FileList.tsx:228-231`).
    pub(crate) fn shows(&self) -> bool {
        matches!(self.show.get(), ScrubberShow::Shown)
    }

    /// The rail no longer mounts (the timeline fits, or the width gate turned it off): the
    /// pointer release on a removed grip never arrives, so retire any held drag and hover
    /// before a later remount can restore `Visible(Dragging)` and swallow hover.
    pub(crate) fn rail_hidden(&self) {
        if self.is_dragging() {
            self.transition(ThumbEvent::Release);
        }
        if self.pointer_over() {
            self.transition(ThumbEvent::Pointer(PointerState::Outside));
        }
        self.clear_hover();
    }

    /// The width gate suppressed the rail without a month scan: hide it through the same
    /// mount machine, so a later width change remounts at rest (one event for the view).
    pub(crate) fn rail_suppressed(&self) {
        self.apply_show_event(ScrubberShowEvent::WidthSuppressed);
    }

    /// Step the mount machine and run its effects in order. This is the only place a
    /// `ScrubberShow` transition happens; `sync_months` (overflow) and `rail_suppressed`
    /// (width gate) both enter here.
    pub(super) fn apply_show_event(&self, event: ScrubberShowEvent) {
        let mut state = self.show.get();
        let effects = show_step(&mut state, event);
        self.show.set(state);
        for effect in effects {
            match effect {
                ScrubberShowEffect::Overflow(overflow) => {
                    self.transition(ThumbEvent::Overflow(overflow));
                }
                ScrubberShowEffect::SnapOpacity => {
                    // The first mounted frame lands at the machine's target: CSS
                    // transitions do not run on the official first mount
                    // (DateScrubber.tsx:166-168).
                    let (thumb, ticks) = opacities(self.thumb.get().look(self.strip_focus.get().visible()));
                    self.thumb_opacity.snap(thumb);
                    self.tick_opacity.snap(ticks);
                }
                ScrubberShowEffect::RetireDrag => self.rail_hidden(),
            }
        }
    }
}

/// Electron's `showScrubber` eligibility from the laid-out timeline: months exist, the
/// content overflows and the viewport is taller than 64 (`FileList.tsx:228-231`). Both the
/// month-scan and month-cache paths ask the same question, so a width-gate round trip
/// cannot leave the rail hidden.
pub(super) fn mount_eligible(months: &[MonthMark], max_exact: f32, viewport_h: f32) -> bool {
    !months.is_empty() && max_exact > 0.0 && viewport_h > 64.0
}
