//! Session-boundary reset for the Albums machine: a completed sign-out drops the previous
//! user's list and fences every attempt minted under it.
//!
//! Split from `machine.rs` (round-3 review) so the state machine file stays under the
//! 800-line cap; [`crate::machine::step`] still names the `SignedOut` state × event pair.

#![forbid(unsafe_code)]

use crate::machine::{AlbumsEffect, AlbumsState, ReloadState};

/// Reset to `Loading` under a newer attempt and cover generation, so no page, reload or cover
/// decode minted for the previous session can publish. Sort, viewport and visible rows
/// survive (UI preferences); the list does not.
pub(crate) fn reset(state: &mut AlbumsState) -> Vec<AlbumsEffect> {
    let attempt = issued(state).saturating_add(1);
    let visible_change = !matches!(state, AlbumsState::Loading { .. });
    let (viewport, generation, sort_by, visible) = match state {
        AlbumsState::Loading {
            viewport,
            generation,
            sort_by,
            visible,
            ..
        }
        | AlbumsState::Empty {
            viewport,
            generation,
            sort_by,
            visible,
            ..
        }
        | AlbumsState::Failed {
            viewport,
            generation,
            sort_by,
            visible,
            ..
        } => (*viewport, *generation, *sort_by, visible.clone()),
        AlbumsState::Ready(data) => (
            data.viewport,
            data.covers.generation,
            data.sort_by,
            data.visible.clone(),
        ),
    };
    *state = AlbumsState::Loading {
        attempt,
        viewport,
        generation: generation.saturating_add(1),
        sort_by,
        visible,
    };
    if visible_change {
        vec![AlbumsEffect::Rebuild]
    } else {
        Vec::new()
    }
}

/// The newest attempt this phase minted; a `Ready` background reload may be ahead of the list
/// it is refreshing.
fn issued(state: &AlbumsState) -> u64 {
    match state {
        AlbumsState::Loading { attempt, .. }
        | AlbumsState::Empty { attempt, .. }
        | AlbumsState::Failed { attempt, .. } => *attempt,
        AlbumsState::Ready(data) => {
            let reload = match data.reload {
                ReloadState::Idle { issued } => issued,
                ReloadState::InFlight { attempt } => attempt,
            };
            data.attempt.max(reload)
        }
    }
}
