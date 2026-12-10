//! Trash/archive flows over the mutate contract: [`machine`] types, [`step`] transitions.
//! Views/wiring land in G1/T2/T4 (`docs/design/trash-archive.md`).

#![forbid(unsafe_code)]

pub mod machine;
pub mod step;

#[cfg(test)]
mod machine_tests;

pub use machine::{
    ConfirmKind, FailedOp, FileOpsEffect, FileOpsEvent, FileOpsState, PendingOp, SelectionFile, TrashPageData,
    TrashViewEffect, TrashViewEvent, TrashViewState,
};
pub use step::{step_file_ops, step_trash_view};
