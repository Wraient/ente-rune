//! Hidden flows over the mutate contract (`docs/design/hidden.md`).

#![forbid(unsafe_code)]

pub mod fixture;
pub mod machine;
pub mod screen;
pub mod step;
pub mod view;

#[cfg(test)]
mod machine_tests;
#[cfg(test)]
mod view_tests;

pub use machine::{
    AUTH_WINDOW_MICROS, HiddenAlbum, HiddenContent, HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenItem,
    HiddenOpsEffect, HiddenOpsEvent, HiddenOpsState, HiddenOverviewData, HiddenPage, HiddenPasswordEffect,
    HiddenPasswordEvent, HiddenPasswordHint, HiddenPasswordShown, HiddenPasswordState, HiddenViewEffect,
    HiddenViewEvent, HiddenViewState, MAX_HIDDEN_SELECTION, PageState, PendingOp, SelectionFile,
};
pub use screen::{Destination, HiddenScreen};
pub use step::{step_hidden_gate, step_hidden_ops, step_hidden_password, step_hidden_view};
pub use view::{VIEWPORT_HIDDEN, hidden_view};
