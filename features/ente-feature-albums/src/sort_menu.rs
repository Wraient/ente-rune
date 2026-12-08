//! The sort control's open/closed phase, separate from the list machine.
//!
//! The trigger opens a menu with the three `CollectionsSortOptions` categories
//! (`CollectionsSortOptions.tsx:14-58`): Name, Created and Updated. Picking a category that
//! is already active flips its direction; picking another applies that category's default
//! (`SortOptions.tsx:53-62`): name ascending, created and updated descending. The menu
//! closes on pick, on Escape/outside press (`Close`) and on a second trigger press. `Open`
//! carries the sort it opened on, so the click-flips-active policy lives in this machine,
//! not in the view.

#![forbid(unsafe_code)]

use crate::machine::{SortBy, SortCategory};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortMenuState {
    #[default]
    Closed,
    Open {
        sort: SortBy,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortMenuEvent {
    Toggle { current: SortBy },
    Close,
    Pick(SortCategory),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortMenuEffect {
    Rebuild,
    ChangeSort(SortBy),
}

/// Total transition table; no wildcard arms.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut SortMenuState, event: SortMenuEvent) -> Vec<SortMenuEffect> {
    match (*state, event) {
        (SortMenuState::Closed, SortMenuEvent::Toggle { current }) => {
            *state = SortMenuState::Open { sort: current };
            vec![SortMenuEffect::Rebuild]
        }
        (SortMenuState::Closed, SortMenuEvent::Close | SortMenuEvent::Pick(_)) => Vec::new(),
        (SortMenuState::Open { .. }, SortMenuEvent::Toggle { .. } | SortMenuEvent::Close) => {
            *state = SortMenuState::Closed;
            vec![SortMenuEffect::Rebuild]
        }
        (SortMenuState::Open { sort }, SortMenuEvent::Pick(category)) => {
            let next = if sort.category() == category {
                sort.flipped()
            } else {
                category.default_sort()
            };
            *state = SortMenuState::Closed;
            vec![SortMenuEffect::ChangeSort(next)]
        }
    }
}
