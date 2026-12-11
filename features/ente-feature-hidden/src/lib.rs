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
    AUTH_WINDOW_MICROS, HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenOpsEffect, HiddenOpsEvent,
    HiddenOpsState, HiddenPasswordEffect, HiddenPasswordEvent, HiddenPasswordHint, HiddenPasswordPhase,
    HiddenPasswordShown, HiddenPasswordState, MAX_HIDDEN_SELECTION, PendingOp, SelectionFile,
};
pub use screen::{
    Destination, HiddenActionEffect, HiddenAlbum, HiddenBody, HiddenItem, HiddenNavEffect, HiddenScreen, hidden_albums,
};
pub use step::{step_hidden_gate, step_hidden_ops, step_hidden_password};
pub use view::{VIEWPORT_HIDDEN, hidden_view};
