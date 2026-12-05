//! The scrubber's thumb, interaction and focus state machines and their opacity outputs.
#![forbid(unsafe_code)]

use super::metrics::{ACTIVE, REST};

/// The last seek a drag issued: a row key, or the explicit top of the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DragSeek {
    Top,
    Row(usize),
}

/// A scene's armed hover/focus preview, applied once the months are laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Arm {
    None,
    Hover(f32),
    /// Keyboard-focus preview, plus a real focus request for the slider.
    Focus,
}

/// A pending keyboard-focus request for the slider (focus scene), consumed by the poll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FocusRequest {
    Idle,
    Requested,
}

/// The drawn look is derived from an explicit overflow/interaction/focus machine, never numeric
/// hover flags. Rune owns the drag origin; we retain the pointer's position during a drag
/// so releasing outside returns to resting instead of leaving the thumb active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThumbLook {
    Hidden,
    Resting,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerState {
    Outside,
    Inside,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InteractionState {
    Resting,
    Pointed,
    Dragging(PointerState),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThumbState {
    Hidden(InteractionState),
    Visible(InteractionState),
}

/// Focus inside the strip: none, the slider, or a year button. `visible` is Rune's
/// `:focus-visible` modality (keyboard focus), never generic pointer focus. Only the
/// slider keeps the scroll-position preview; a year keeps its own marker preview.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum StripFocus {
    None,
    Slider {
        visible: bool,
    },
    Year {
        visible: bool,
        year: i32,
        month: u8,
        frac: f32,
    },
}

impl StripFocus {
    pub(crate) fn visible(self) -> bool {
        match self {
            Self::None => false,
            Self::Slider { visible } | Self::Year { visible, .. } => visible,
        }
    }

    pub(crate) fn slider(self) -> bool {
        matches!(self, Self::Slider { .. })
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ThumbEvent {
    Overflow(bool),
    Pointer(PointerState),
    Grab,
    Release,
}

/// A focus transfer. Each variant names the control that sent it, so a stale blur from
/// the old control (Rune may focus the new one first) cannot clear the new focus.
#[derive(Clone, Copy, Debug)]
pub(crate) enum FocusEvent {
    Slider {
        inside: bool,
        visible: bool,
    },
    Year {
        inside: bool,
        visible: bool,
        year: i32,
        month: u8,
        frac: f32,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ThumbEffect {
    ThumbOpacity(f32),
    TicksOpacity(f32),
}

impl ThumbState {
    pub(crate) fn look(self, focus_visible: bool) -> ThumbLook {
        match self {
            Self::Hidden(InteractionState::Resting | InteractionState::Pointed | InteractionState::Dragging(_)) => {
                ThumbLook::Hidden
            }
            Self::Visible(InteractionState::Resting) => {
                if focus_visible {
                    ThumbLook::Active
                } else {
                    ThumbLook::Resting
                }
            }
            Self::Visible(InteractionState::Pointed | InteractionState::Dragging(_)) => ThumbLook::Active,
        }
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn interaction_step(state: InteractionState, event: ThumbEvent) -> InteractionState {
    use InteractionState::{Dragging, Pointed, Resting};
    use PointerState::{Inside, Outside};
    match (state, event) {
        (Resting | Pointed, ThumbEvent::Pointer(Outside)) => Resting,
        (Resting | Pointed, ThumbEvent::Pointer(Inside)) => Pointed,
        (Dragging(_), ThumbEvent::Pointer(pointer)) => Dragging(pointer),
        (Resting, ThumbEvent::Grab) => Dragging(Outside),
        (Pointed, ThumbEvent::Grab) => Dragging(Inside),
        (Dragging(pointer), ThumbEvent::Grab) => Dragging(pointer),
        (Dragging(Outside) | Resting, ThumbEvent::Release) => Resting,
        (Dragging(Inside) | Pointed, ThumbEvent::Release) => Pointed,
        (Resting | Pointed | Dragging(_), ThumbEvent::Overflow(_)) => state,
    }
}

/// The total focus transition table. A blur for a control that no longer owns focus is
/// stale and changes nothing; this is what makes the reversed focus/blur order safe.
/// `None` means the focus owner did not change, so the caller must not rewrite opacity or
/// hover from a stale blur.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn focus_step(state: &mut StripFocus, thumb: ThumbState, event: FocusEvent) -> Option<Vec<ThumbEffect>> {
    use StripFocus::{None, Slider, Year};
    let next = match (*state, event) {
        (None, FocusEvent::Slider { inside: true, visible }) => Slider { visible },
        (None, FocusEvent::Slider { inside: false, .. }) => None,
        (
            None,
            FocusEvent::Year {
                inside: true,
                visible,
                year,
                month,
                frac,
            },
        ) => Year {
            visible,
            year,
            month,
            frac,
        },
        (None, FocusEvent::Year { inside: false, .. }) => None,
        (Slider { .. }, FocusEvent::Slider { inside: true, visible }) => Slider { visible },
        (Slider { .. }, FocusEvent::Slider { inside: false, .. }) => None,
        (
            Slider { .. },
            FocusEvent::Year {
                inside: true,
                visible,
                year,
                month,
                frac,
            },
        ) => Year {
            visible,
            year,
            month,
            frac,
        },
        (Slider { .. }, FocusEvent::Year { inside: false, .. }) => *state,
        (Year { .. }, FocusEvent::Slider { inside: true, visible }) => Slider { visible },
        (Year { .. }, FocusEvent::Slider { inside: false, .. }) => *state,
        (
            Year { .. },
            FocusEvent::Year {
                inside: true,
                visible,
                year,
                month,
                frac,
            },
        ) => Year {
            visible,
            year,
            month,
            frac,
        },
        (
            Year {
                year: own_year,
                month: own_month,
                ..
            },
            FocusEvent::Year {
                inside: false,
                year,
                month,
                ..
            },
        ) if (own_year, own_month) == (year, month) => None,
        // A blur for a year that no longer owns focus is stale (Rune may focus the new
        // year before blurring the old one).
        (Year { .. }, FocusEvent::Year { inside: false, .. }) => *state,
    };
    let changed = next != *state;
    *state = next;
    if !changed {
        return Option::None;
    }
    let (thumb_opacity, ticks_opacity) = opacities(thumb.look(next.visible()));
    Some(vec![
        ThumbEffect::ThumbOpacity(thumb_opacity),
        ThumbEffect::TicksOpacity(ticks_opacity),
    ])
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn thumb_step(state: &mut ThumbState, focus_visible: bool, event: ThumbEvent) -> Vec<ThumbEffect> {
    *state = match (*state, event) {
        (ThumbState::Hidden(i) | ThumbState::Visible(i), ThumbEvent::Overflow(false)) => ThumbState::Hidden(i),
        (ThumbState::Hidden(i) | ThumbState::Visible(i), ThumbEvent::Overflow(true)) => ThumbState::Visible(i),
        (ThumbState::Hidden(i), ThumbEvent::Pointer(_) | ThumbEvent::Grab | ThumbEvent::Release) => {
            ThumbState::Hidden(interaction_step(i, event))
        }
        (ThumbState::Visible(i), ThumbEvent::Pointer(_) | ThumbEvent::Grab | ThumbEvent::Release) => {
            ThumbState::Visible(interaction_step(i, event))
        }
    };
    let (thumb_opacity, ticks_opacity) = opacities(state.look(focus_visible));
    vec![
        ThumbEffect::ThumbOpacity(thumb_opacity),
        ThumbEffect::TicksOpacity(ticks_opacity),
    ]
}

/// The drawn opacities for one look: the thumb rests at 0.3 while the ticks hide
/// completely, and both read 1 while hovering, dragging or keyboard-focused
/// (DateScrubber.tsx:166-186).
pub(crate) fn opacities(look: ThumbLook) -> (f32, f32) {
    match look {
        ThumbLook::Hidden => (0.0, 0.0),
        ThumbLook::Resting => (REST, 0.0),
        ThumbLook::Active => (ACTIVE, 1.0),
    }
}
