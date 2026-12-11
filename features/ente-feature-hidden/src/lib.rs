//! Hidden flows over the mutate contract (`docs/design/hidden.md`).

#![forbid(unsafe_code)]

pub mod machine;
pub mod step;

#[cfg(test)]
mod machine_tests;

pub use machine::{
    AUTH_WINDOW_MICROS, HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenOpsEffect, HiddenOpsEvent,
    HiddenOpsState, MAX_HIDDEN_SELECTION, PendingOp, SelectionFile,
};
pub use step::{step_hidden_gate, step_hidden_ops};
