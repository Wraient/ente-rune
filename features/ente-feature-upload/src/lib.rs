//! The upload session UI: one explicit state machine over the engine upload contract
//! (`ente_sync::UploadCommand` / `UploadReply`).
//!
//! [`machine`] holds the types and the pure `step`; the view, panel and shell link land
//! in wiring slices U2–U4 (`docs/design/upload.md`). Nothing here talks to the engine:
//! effects are returned for the shell to run.

#![forbid(unsafe_code)]

pub mod machine;
pub mod step;

#[cfg(test)]
mod machine_tests;

pub use machine::{FileUiState, UploadFileUi, UploadUiEffect, UploadUiEvent, UploadUiState};
pub use step::step;
