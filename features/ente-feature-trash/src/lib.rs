//! Trash/archive flows over the mutate contract: [`machine`] types, [`step`] transitions.
//! Views/wiring land in G1/T2/T4 (`docs/design/trash-archive.md`).

#![forbid(unsafe_code)]

pub mod archive;
pub mod fixture;
pub mod machine;
pub mod step;
pub mod view;
mod widgets;

#[cfg(test)]
mod machine_tests;
#[cfg(test)]
mod scene_dump_tests;
#[cfg(test)]
mod thumb_tests;
#[cfg(test)]
mod view_tests;

pub use archive::{
    ArchiveFailedOp, ArchivePageData, ArchiveViewEffect, ArchiveViewEvent, ArchiveViewState, step_archive_view,
};
pub use machine::{
    ConfirmKind, FailedOp, FileOpsEffect, FileOpsEvent, FileOpsState, PendingOp, SelectionFile, TrashPageData,
    TrashViewEffect, TrashViewEvent, TrashViewState,
};
pub use step::{step_file_ops, step_trash_view};
