//! Headless scene fixtures: one named [`UploadPanel`] per machine state,
//! built through the real [`dispatch`](UploadPanel::dispatch) path (no direct
//! state writes), plus the album list the choice scenes render.
//!
//! The app shell (wiring slice U3) registers [`SCENES`] in its `--scene`
//! list and mounts the matching panel; see the U2 PR body for the exact
//! registration.

use std::path::PathBuf;

use ente_sync::{SkipReason, UploadReply, UploadSession};
use ente_upload::{Failure, JobId, Outcome, Stage};

use crate::machine::{ChoicePhase, UploadUiEvent, UploadUiState};
use crate::view::{AlbumOption, UploadPanel};

/// The named scenes, one per panel state (choice sub-phases included).
pub const SCENES: &[&str] = &[
    "upload-choosing",
    "upload-creating",
    "upload-create-failed",
    "upload-uploading",
    "upload-confirm-stop",
    "upload-cancelling",
    "upload-done",
    "upload-done-retry",
];

/// Fixture albums for the choice scenes (literals; no filesystem or engine).
pub fn albums() -> Vec<AlbumOption> {
    vec![
        AlbumOption {
            id: 11,
            name: "Camera".to_string(),
            file_count: 1204,
        },
        AlbumOption {
            id: 12,
            name: "Trip to the hills".to_string(),
            file_count: 87,
        },
        AlbumOption {
            id: 13,
            name: "Family".to_string(),
            file_count: 1,
        },
    ]
}

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

fn choosing() -> UploadPanel {
    let mut panel = UploadPanel::new();
    panel.dispatch(UploadUiEvent::UploadRequested);
    panel.dispatch(UploadUiEvent::PickerChosen {
        paths: paths(&["beach.jpg", "pass.png", "clip.mp4"]),
    });
    debug_assert!(matches!(panel.state(), UploadUiState::ChoosingCollection { .. }));
    panel
}

fn session_of(panel: &UploadPanel) -> (UploadSession, Vec<JobId>) {
    match panel.state() {
        UploadUiState::Uploading { session, files, .. }
        | UploadUiState::ConfirmingStop { session, files, .. }
        | UploadUiState::Cancelling { session, files, .. }
        | UploadUiState::Done { session, files, .. } => (*session, files.iter().map(|f| f.job).collect()),
        other => panic!("fixture needs a session state, got {other:?}"),
    }
}

fn uploading() -> (UploadPanel, UploadSession, Vec<JobId>) {
    let mut panel = UploadPanel::new();
    panel.dispatch(UploadUiEvent::FilesDropped {
        paths: paths(&["beach.jpg", "pass.png", "clip.mp4"]),
        active_collection: Some(11),
    });
    let (session, jobs) = session_of(&panel);
    // One finished, one mid-PUT with a same-total advance, one pending: the
    // panel shows Done, stage + percent, and the queued row together.
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Finished {
        session,
        job: jobs[0],
        outcome: Outcome::Uploaded(101),
    }));
    for (done, total) in [(120, 400), (240, 400)] {
        panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Progress {
            session,
            job: jobs[1],
            stage: Stage::Put,
            done,
            total,
        }));
    }
    (panel, session, jobs)
}

/// One named scene: the active session, the stop dialog, the cancelling
/// tail, and the two done presentations. The choice scenes land in U2b.
pub fn scene(name: &str) -> UploadPanel {
    match name {
        "upload-choosing" => choosing(),
        "upload-creating" => {
            let mut panel = choosing();
            panel.set_name("Trip to the hills");
            panel.dispatch(UploadUiEvent::NewAlbumNamed {
                name: "Trip to the hills".to_string(),
            });
            panel
        }
        "upload-create-failed" => {
            let mut panel = choosing();
            panel.set_name("Trip to the hills");
            panel.dispatch(UploadUiEvent::NewAlbumNamed {
                name: "Trip to the hills".to_string(),
            });
            let attempt = match panel.state() {
                UploadUiState::ChoosingCollection {
                    phase: ChoicePhase::Creating { attempt, .. },
                    ..
                } => *attempt,
                other => panic!("fixture needs a creating choice, got {other:?}"),
            };
            panel.dispatch(UploadUiEvent::CollectionCreateFailed { attempt });
            panel
        }
        "upload-uploading" => {
            let (panel, _, _) = uploading();
            panel
        }
        "upload-confirm-stop" => {
            let (mut panel, _, _) = uploading();
            panel.dispatch(UploadUiEvent::CancelRequested);
            panel
        }
        "upload-cancelling" => {
            let (mut panel, _, _) = uploading();
            panel.dispatch(UploadUiEvent::CancelRequested);
            panel.dispatch(UploadUiEvent::StopConfirmed);
            panel
        }
        "upload-done" => {
            let (mut panel, session, jobs) = uploading();
            panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Finished {
                session,
                job: jobs[1],
                outcome: Outcome::AddedToCollection(102),
            }));
            panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Finished {
                session,
                job: jobs[2],
                outcome: Outcome::Uploaded(103),
            }));
            panel
        }
        "upload-done-retry" => {
            let (mut panel, session, jobs) = uploading();
            panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Failed {
                session,
                job: jobs[1],
                reason: Failure::Transient,
            }));
            panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Skipped {
                session,
                job: jobs[2],
                reason: SkipReason::TooLarge,
            }));
            panel
        }
        _ => panic!("unknown upload scene: {name}"),
    }
}
