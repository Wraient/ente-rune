//! Rune input adapters; geometry always uses the measured, untransformed viewer root.
use crate::{KeyInput, Modifiers, ViewerKey};
use rune::{Drag, Key, KeyEvent, Phase};

#[derive(Default)]
pub(crate) enum PointerState {
    #[default]
    Idle,
    Pressed {
        at: [f32; 2],
    },
    Panning {
        last: [f32; 2],
    },
}

pub(crate) enum PointerEvent {
    Down { at: [f32; 2] },
    Move { at: [f32; 2] },
    Up,
    Cancel,
}

pub(crate) enum PointerEffect {
    Pan { dx: f32, dy: f32 },
}

pub(crate) fn drag_event(d: &Drag) -> PointerEvent {
    match d.phase {
        Phase::Down => PointerEvent::Down { at: [d.x, d.y] },
        Phase::Move => PointerEvent::Move { at: [d.x, d.y] },
        Phase::Up if d.cancelled() => PointerEvent::Cancel,
        Phase::Up => PointerEvent::Up,
    }
}

/// Rune owns click-slop, touch/double-tap classification and capture cancellation;
/// this machine only translates incremental drag travel into viewer pan events.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn pointer_step(state: &mut PointerState, event: PointerEvent) -> Vec<PointerEffect> {
    match (&*state, event) {
        (
            PointerState::Idle | PointerState::Pressed { .. } | PointerState::Panning { .. },
            PointerEvent::Down { at },
        ) => {
            *state = PointerState::Pressed { at };
            vec![]
        }
        (PointerState::Pressed { at: start }, PointerEvent::Move { at }) => {
            let (dx, dy) = (at[0] - start[0], at[1] - start[1]);
            // PhotoSwipe gestures.js:14: a drag starts past 10 pt, not on
            // every sub-pixel move.
            if dx.abs().max(dy.abs()) <= 10.0 {
                return vec![];
            }
            *state = PointerState::Panning { last: at };
            vec![PointerEffect::Pan { dx, dy }]
        }
        (PointerState::Panning { last }, PointerEvent::Move { at }) => {
            let (dx, dy) = (at[0] - last[0], at[1] - last[1]);
            *state = PointerState::Panning { last: at };
            vec![PointerEffect::Pan { dx, dy }]
        }
        (PointerState::Idle, PointerEvent::Move { .. }) => vec![],
        // Rune already emits the release position as Move before Up
        // (45e2375 runtime/input/pointer/press.rs:265-269).
        (
            PointerState::Idle | PointerState::Pressed { .. } | PointerState::Panning { .. },
            PointerEvent::Up | PointerEvent::Cancel,
        ) => {
            *state = PointerState::Idle;
            vec![]
        }
    }
}

pub(crate) fn key_input(ev: &KeyEvent) -> KeyInput {
    let key = match &ev.key {
        Key::Escape => ViewerKey::Escape,
        Key::Left => ViewerKey::ArrowLeft,
        Key::Right => ViewerKey::ArrowRight,
        Key::Up => ViewerKey::ArrowUp,
        Key::Down => ViewerKey::ArrowDown,
        Key::Text(s) => match s.to_ascii_lowercase().as_str() {
            "?" => ViewerKey::Question,
            "w" => ViewerKey::W,
            "a" => ViewerKey::A,
            "s" => ViewerKey::S,
            "d" => ViewerKey::D,
            "z" => ViewerKey::Z,
            "h" => ViewerKey::H,
            "i" => ViewerKey::I,
            "f" => ViewerKey::F,
            _ => ViewerKey::Other,
        },
        _ => ViewerKey::Other,
    };
    KeyInput {
        key,
        mods: Modifiers {
            shift: ev.mods.shift,
            alt: ev.mods.alt,
            ctrl: ev.mods.ctrl,
            meta: ev.mods.logo || ev.mods.cmd,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_starts_past_ten_points() {
        // PhotoSwipe gestures.js:14. An 8 pt move stays pressed without
        // panning; a 12 pt move starts the pan with the full travel.
        let mut state = PointerState::default();
        assert!(pointer_step(&mut state, PointerEvent::Down { at: [0.0, 0.0] }).is_empty());
        assert!(pointer_step(&mut state, PointerEvent::Move { at: [8.0, 0.0] }).is_empty());
        assert!(matches!(state, PointerState::Pressed { .. }));
        let pans = pointer_step(&mut state, PointerEvent::Move { at: [12.0, 5.0] });
        assert_eq!(pans.len(), 1);
        match pans[0] {
            PointerEffect::Pan { dx, dy } => assert!((dx - 12.0).abs() < 0.001 && (dy - 5.0).abs() < 0.001),
        }
    }
}
