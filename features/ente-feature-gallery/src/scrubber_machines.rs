//! The scrubber's thumb, interaction and focus state machines and their opacity outputs.
#![forbid(unsafe_code)]

use super::metrics::{ACTIVE, REST};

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

/// Keyboard focus anywhere inside the strip (the thumb slider or a year button): the web
/// shows ticks, handle and pill under `:has(:focus-visible)` (DateScrubber.tsx:182-186).
/// Pointer presses never focus (`keyboard_focus_only`, upstream `preventDefault` on the
/// handle), so focus means the keyboard is driving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusState {
    Blurred,
    Focused,
}

/// Which control owns focus inside the strip. A focused year button previews its own
/// month while hovered/focused, but only the slider keeps the scroll-position preview
/// after a pointer leave (upstream `focused` is the handle's own focus, DateScrubber.tsx:312).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusOwner {
    None,
    Slider,
    Year,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ThumbEvent {
    Overflow(bool),
    Pointer(PointerState),
    Grab,
    Release,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum FocusEvent {
    Focus,
    Blur,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ThumbEffect {
    ThumbOpacity(f32),
    TicksOpacity(f32),
}

impl ThumbState {
    pub(crate) fn look(self, focus: FocusState) -> ThumbLook {
        match self {
            Self::Hidden(InteractionState::Resting | InteractionState::Pointed | InteractionState::Dragging(_)) => {
                ThumbLook::Hidden
            }
            Self::Visible(InteractionState::Resting) => match focus {
                FocusState::Blurred => ThumbLook::Resting,
                FocusState::Focused => ThumbLook::Active,
            },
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

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn focus_step(state: &mut FocusState, thumb: ThumbState, event: FocusEvent) -> Vec<ThumbEffect> {
    *state = match (*state, event) {
        (FocusState::Blurred, FocusEvent::Blur) => FocusState::Blurred,
        (FocusState::Blurred, FocusEvent::Focus) => FocusState::Focused,
        (FocusState::Focused, FocusEvent::Blur) => FocusState::Blurred,
        (FocusState::Focused, FocusEvent::Focus) => FocusState::Focused,
    };
    let (thumb_opacity, ticks_opacity) = opacities(thumb.look(*state));
    vec![
        ThumbEffect::ThumbOpacity(thumb_opacity),
        ThumbEffect::TicksOpacity(ticks_opacity),
    ]
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn thumb_step(state: &mut ThumbState, focus: FocusState, event: ThumbEvent) -> Vec<ThumbEffect> {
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
    let (thumb_opacity, ticks_opacity) = opacities(state.look(focus));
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
