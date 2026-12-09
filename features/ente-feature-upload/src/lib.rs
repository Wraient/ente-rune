//! Upload session UI over the engine contract. [`machine`] holds types, [`step`] the
//! pure transition; view/panel/link land in U2–U4 (`docs/design/upload.md`).

#![forbid(unsafe_code)]

pub mod choice;
pub mod fixture;
pub mod machine;
pub mod progress;
pub mod step;
pub mod stop;
pub mod view;

#[cfg(test)]
mod machine_tests;
#[cfg(test)]
mod view_tests;

pub use machine::{ChoicePhase, FileUiState, UploadFileUi, UploadUiEffect, UploadUiEvent, UploadUiState};
pub use step::step;
pub use view::{AlbumOption, UploadPanel, view};
