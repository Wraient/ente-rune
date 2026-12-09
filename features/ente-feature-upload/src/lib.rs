//! Upload session UI over the engine contract. [`machine`] holds types, [`step`] the
//! pure transition; view/panel/link land in U2–U4 (`docs/design/upload.md`).

#![forbid(unsafe_code)]

pub mod machine;
pub mod step;

#[cfg(test)]
mod machine_tests;

pub use machine::{ChoicePhase, FileUiState, UploadFileUi, UploadUiEffect, UploadUiEvent, UploadUiState};
pub use step::step;
