//! Hidden photos/albums flows over the mutate contract: [`machine`] types,
//! [`step`] transitions. Views and shell wiring land in H2/H3
//! (`docs/design/hidden.md`).

#![forbid(unsafe_code)]

pub mod machine;
pub mod step;

#[cfg(test)]
mod machine_tests;

pub use machine::{
    AUTH_WINDOW_MICROS, HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenOpsEffect, HiddenOpsEvent,
    HiddenOpsState, PendingOp, SelectionFile,
};
pub use step::{step_hidden_gate, step_hidden_ops};
