//! Machine journeys: pure `step` sequences asserting exact states and effect batches.
//! Fixture paths are literals; no filesystem, engine or credentials are touched.

use std::path::PathBuf;

use ente_sync::{SkipReason, UploadRefusal, UploadReply, UploadSession};
use ente_upload::{Failure, JobId, Outcome, Stage};

use crate::machine::{ChoicePhase, FileUiState, UploadUiEffect, UploadUiEvent, UploadUiState};
use crate::step::step;

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

fn uploading_files(state: &UploadUiState) -> &Vec<crate::machine::UploadFileUi> {
    match state {
        UploadUiState::Uploading { files, .. }
        | UploadUiState::ConfirmingStop { files, .. }
        | UploadUiState::Cancelling { files, .. }
        | UploadUiState::Done { files, .. } => files,
        other => panic!("expected a session state, got {other:?}"),
    }
}

fn drop_onto_album() -> (UploadUiState, UploadSession, JobId) {
    let mut state = UploadUiState::default();
    let effects = step(
        &mut state,
        UploadUiEvent::FilesDropped {
            paths: paths(&["a.jpg", "b.jpg"]),
            active_collection: Some(7),
        },
    );
    let [
        UploadUiEffect::StartSession {
            session,
            collection: 7,
            files,
        },
    ] = &effects[..]
    else {
        panic!("expected one StartSession into 7, got {effects:?}");
    };
    let session = *session;
    let job = files[0].job;
    assert!(matches!(state, UploadUiState::Uploading { .. }));
    (state, session, job)
}

#[test]
fn button_upload_flow_reaches_uploading_with_start_effect() {
    let mut state = UploadUiState::default();
    let effects = step(&mut state, UploadUiEvent::UploadRequested);
    assert_eq!(effects, vec![UploadUiEffect::OpenFilePicker]);
    assert_eq!(state, UploadUiState::default());

    let effects = step(
        &mut state,
        UploadUiEvent::PickerChosen {
            paths: paths(&["a.jpg"]),
        },
    );
    assert!(effects.is_empty());
    assert!(matches!(state, UploadUiState::ChoosingCollection { .. }));

    let effects = step(&mut state, UploadUiEvent::CollectionChosen { collection: 3 });
    let [
        UploadUiEffect::StartSession {
            session,
            collection: 3,
            files,
        },
    ] = &effects[..]
    else {
        panic!("expected StartSession into 3, got {effects:?}");
    };
    assert_eq!(session.get(), 1);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, PathBuf::from("a.jpg"));
    assert!(matches!(state, UploadUiState::Uploading { .. }));
}

#[test]
fn drop_on_writable_active_album_skips_collection_choice() {
    let mut state = UploadUiState::default();
    let effects = step(
        &mut state,
        UploadUiEvent::FilesDropped {
            paths: paths(&["x.png"]),
            active_collection: Some(9),
        },
    );
    assert!(matches!(
        &effects[..],
        [UploadUiEffect::StartSession { collection: 9, .. }]
    ));
    assert!(matches!(state, UploadUiState::Uploading { .. }));
}

#[test]
fn drop_without_album_and_picker_cancel_paths() {
    let mut state = UploadUiState::default();
    step(
        &mut state,
        UploadUiEvent::FilesDropped {
            paths: paths(&["x.png"]),
            active_collection: None,
        },
    );
    assert!(matches!(state, UploadUiState::ChoosingCollection { .. }));
    step(&mut state, UploadUiEvent::CollectionSelectorCancelled);
    assert_eq!(state, UploadUiState::default());

    step(&mut state, UploadUiEvent::UploadRequested);
    step(&mut state, UploadUiEvent::PickerChosen { paths: vec![] });
    assert_eq!(state, UploadUiState::default());

    // An empty picker answer is a cancel, never an empty session.
    step(&mut state, UploadUiEvent::UploadRequested);
    assert!(step(&mut state, UploadUiEvent::PickerChosen { paths: vec![] }).is_empty());
    assert_eq!(state, UploadUiState::default());

    // Button and drops are inert while a session runs (official disabled states).
    let (mut running, _, _) = drop_onto_album();
    assert!(step(&mut running, UploadUiEvent::UploadRequested).is_empty());
    assert!(matches!(running, UploadUiState::Uploading { .. }));
}

#[test]
fn new_album_failure_returns_to_failed_choice_with_fallback() {
    let mut state = UploadUiState::default();
    step(&mut state, UploadUiEvent::UploadRequested);
    step(
        &mut state,
        UploadUiEvent::PickerChosen {
            paths: paths(&["a.jpg"]),
        },
    );
    let effects = step(
        &mut state,
        UploadUiEvent::NewAlbumNamed {
            name: "Trip".to_string(),
        },
    );
    assert_eq!(
        effects,
        vec![UploadUiEffect::CreateCollection {
            attempt: 1,
            name: "Trip".to_string()
        }]
    );

    // A late answer for another attempt changes nothing (wrong-album guard).
    step(
        &mut state,
        UploadUiEvent::CollectionCreated {
            attempt: 999,
            collection: 77,
        },
    );
    assert!(matches!(
        state,
        UploadUiState::ChoosingCollection {
            phase: ChoicePhase::Creating { .. },
            ..
        }
    ));

    step(&mut state, UploadUiEvent::CollectionCreateFailed { attempt: 1 });
    let UploadUiState::ChoosingCollection {
        phase: ChoicePhase::Failed { name },
        ..
    } = &state
    else {
        panic!("expected Failed phase, got {state:?}");
    };
    assert_eq!(name, "Trip");

    // Blank names never emit a create; a real name retries creation.
    assert!(step(&mut state, UploadUiEvent::NewAlbumNamed { name: "  ".to_string() }).is_empty());
    let effects = step(
        &mut state,
        UploadUiEvent::NewAlbumNamed {
            name: "Trip 2".to_string(),
        },
    );
    assert_eq!(
        effects,
        vec![UploadUiEffect::CreateCollection {
            attempt: 2,
            name: "Trip 2".to_string()
        }]
    );

    step(&mut state, UploadUiEvent::CollectionCreateFailed { attempt: 2 });
    let effects = step(&mut state, UploadUiEvent::CollectionChosen { collection: 5 });
    assert!(matches!(
        &effects[..],
        [UploadUiEffect::StartSession { collection: 5, .. }]
    ));
}

#[test]
fn progress_replies_are_monotonic_and_session_checked() {
    let (mut state, session, job) = drop_onto_album();
    let reply = |done: u64, total: u64, stage: Stage| {
        UploadUiEvent::EngineReply(UploadReply::Progress {
            session,
            job,
            stage,
            done,
            total,
        })
    };
    // Each stage reports against its own total from zero: Hash completes, then
    // Encrypt re-bases (same total, smaller done) and Put re-bases again
    // (ciphertext total). The panel must follow every stage, never freeze.
    step(&mut state, reply(100, 100, Stage::Hash));
    assert_eq!(
        uploading_files(&state)[0].state,
        FileUiState::Uploading {
            stage: Stage::Hash,
            done: 100,
            total: 100
        }
    );
    step(&mut state, reply(10, 100, Stage::Encrypt));
    assert_eq!(
        uploading_files(&state)[0].state,
        FileUiState::Uploading {
            stage: Stage::Encrypt,
            done: 10,
            total: 100
        }
    );
    step(&mut state, reply(5, 117, Stage::Put));
    assert_eq!(
        uploading_files(&state)[0].state,
        FileUiState::Uploading {
            stage: Stage::Put,
            done: 5,
            total: 117
        }
    );
    // Within a stage: repeat, regression and changed-total samples change nothing.
    step(&mut state, reply(5, 117, Stage::Put));
    step(&mut state, reply(3, 117, Stage::Put));
    step(&mut state, reply(50, 200, Stage::Put));
    assert_eq!(
        uploading_files(&state)[0].state,
        FileUiState::Uploading {
            stage: Stage::Put,
            done: 5,
            total: 117
        }
    );
    // Another session's reply is stale by identity.
    let other = UploadSession::new(session.get() + 1);
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Progress {
            session: other,
            job,
            stage: Stage::Put,
            done: 99,
            total: 117,
        }),
    );
    assert_eq!(
        uploading_files(&state)[0].state,
        FileUiState::Uploading {
            stage: Stage::Put,
            done: 5,
            total: 117
        }
    );
}

#[test]
fn stop_confirmation_restores_exactly_then_cancel_settles_to_done() {
    let (mut state, session, job) = drop_onto_album();
    let before = state.clone();
    step(&mut state, UploadUiEvent::CancelRequested);
    assert!(matches!(state, UploadUiState::ConfirmingStop { .. }));
    step(&mut state, UploadUiEvent::StopDismissed);
    assert_eq!(state, before);

    step(&mut state, UploadUiEvent::CancelRequested);
    let effects = step(&mut state, UploadUiEvent::StopConfirmed);
    assert_eq!(effects, vec![UploadUiEffect::CancelSession { session }]);
    assert!(matches!(state, UploadUiState::Cancelling { .. }));

    // A confirmed commit still wins during cancellation.
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Finished {
            session,
            job,
            outcome: Outcome::Uploaded(42),
        }),
    );
    let second = uploading_files(&state)[1].job;
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Cancelled { session, job: second }),
    );
    assert!(matches!(state, UploadUiState::Done { .. }));
}

#[test]
fn retry_from_done_resets_only_failed_files_and_close_returns_to_idle() {
    let (mut state, session, job) = drop_onto_album();
    let second = uploading_files(&state)[1].job;
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Finished {
            session,
            job,
            outcome: Outcome::Uploaded(1),
        }),
    );
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Failed {
            session,
            job: second,
            reason: Failure::Transient,
        }),
    );
    assert!(matches!(state, UploadUiState::Done { .. }));

    let effects = step(&mut state, UploadUiEvent::RetryRequested);
    assert_eq!(effects, vec![UploadUiEffect::RetrySession { session, job: None }]);
    let files = uploading_files(&state);
    assert!(matches!(files[0].state, FileUiState::Finished { .. }));
    assert_eq!(files[1].state, FileUiState::Pending);

    // Late replies after Close are inert: the session no longer exists here.
    let (mut state, session, job) = drop_onto_album();
    for file_job in [job, uploading_files(&state)[1].job] {
        step(
            &mut state,
            UploadUiEvent::EngineReply(UploadReply::Cancelled { session, job: file_job }),
        );
    }
    assert!(matches!(state, UploadUiState::Done { .. }));
    let effects = step(&mut state, UploadUiEvent::CloseRequested);
    assert_eq!(effects, vec![UploadUiEffect::DismissSession { session }]);
    assert!(matches!(state, UploadUiState::Idle { .. }));
    let idle = state.clone();
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Failed {
            session,
            job,
            reason: Failure::Transient,
        }),
    );
    assert_eq!(state, idle);
}

#[test]
fn session_refusal_marks_open_files_and_done_offers_retry() {
    let (mut state, session, _) = drop_onto_album();
    let effects = step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Refused {
            session,
            job: None,
            reason: UploadRefusal::Closed,
        }),
    );
    assert!(effects.is_empty());
    assert!(matches!(state, UploadUiState::Done { .. }));
    let UploadUiState::Done { files, .. } = &state else {
        panic!("expected Done, got {state:?}");
    };
    assert!(files.iter().all(|f| f.state
        == FileUiState::Refused {
            reason: UploadRefusal::Closed
        }));
}

#[test]
fn oversized_selection_surfaces_too_many_files_with_count() {
    let mut state = UploadUiState::default();
    let many: Vec<PathBuf> = (0..65).map(|i| PathBuf::from(format!("f{i}.jpg"))).collect();
    let effects = step(
        &mut state,
        UploadUiEvent::FilesDropped {
            paths: many,
            active_collection: Some(7),
        },
    );
    let [UploadUiEffect::StartSession { session, files, .. }] = &effects[..] else {
        panic!("expected StartSession with all 65 files, got {effects:?}");
    };
    assert_eq!(files.len(), 65);
    let session = *session;
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Refused {
            session,
            job: None,
            reason: UploadRefusal::TooManyFiles { count: 65 },
        }),
    );
    let UploadUiState::Done { files, .. } = &state else {
        panic!("expected Done, got {state:?}");
    };
    assert!(files.iter().all(|f| f.state
        == FileUiState::Refused {
            reason: UploadRefusal::TooManyFiles { count: 65 }
        }));
}

#[test]
fn skipped_files_are_terminal_and_never_retried() {
    // Legacy engine answer: Failed{Unsupported} lands as terminal Skipped.
    let (mut state, session, job) = drop_onto_album();
    let second = uploading_files(&state)[1].job;
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Finished {
            session,
            job,
            outcome: Outcome::Uploaded(1),
        }),
    );
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Failed {
            session,
            job: second,
            reason: Failure::Unsupported,
        }),
    );
    assert!(matches!(state, UploadUiState::Done { .. }));
    let UploadUiState::Done { files, .. } = &state else {
        panic!("expected Done, got {state:?}");
    };
    assert_eq!(
        files[1].state,
        FileUiState::Skipped {
            reason: SkipReason::Unsupported
        }
    );
    // Nothing retryable: Retry emits no effect and stays Done.
    assert!(step(&mut state, UploadUiEvent::RetryRequested).is_empty());
    assert!(matches!(state, UploadUiState::Done { .. }));

    // Direct Skipped replies (zero-size) take the same terminal class.
    let (mut state, session, job) = drop_onto_album();
    let second = uploading_files(&state)[1].job;
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Skipped {
            session,
            job,
            reason: SkipReason::ZeroSize,
        }),
    );
    step(
        &mut state,
        UploadUiEvent::EngineReply(UploadReply::Failed {
            session,
            job: second,
            reason: Failure::Transient,
        }),
    );
    let UploadUiState::Done { files, .. } = &state else {
        panic!("expected Done, got {state:?}");
    };
    assert_eq!(
        files[0].state,
        FileUiState::Skipped {
            reason: SkipReason::ZeroSize
        }
    );
    let effects = step(&mut state, UploadUiEvent::RetryRequested);
    assert_eq!(effects, vec![UploadUiEffect::RetrySession { session, job: None }]);
    let files = uploading_files(&state);
    assert_eq!(
        files[0].state,
        FileUiState::Skipped {
            reason: SkipReason::ZeroSize
        }
    );
    assert_eq!(files[1].state, FileUiState::Pending);
}

// --- Wiring-slice stubs (named, ignored; bodies land with their slices) ---

#[test]
fn view_progress_panel_renders_all_phases() {
    // Every UploadUiState variant is covered by a named scene (Idle renders
    // null by contract, pinned by the idle view test). Adding a variant
    // without a scene fails here.
    fn variant(state: &UploadUiState) -> &'static str {
        match state {
            UploadUiState::Idle { .. } => "Idle",
            UploadUiState::ChoosingCollection { .. } => "ChoosingCollection",
            UploadUiState::Uploading { .. } => "Uploading",
            UploadUiState::ConfirmingStop { .. } => "ConfirmingStop",
            UploadUiState::Cancelling { .. } => "Cancelling",
            UploadUiState::Done { .. } => "Done",
        }
    }
    let mut covered = std::collections::BTreeSet::new();
    for name in crate::fixture::SCENES {
        covered.insert(variant(crate::fixture::scene(name).state()));
    }
    for want in [
        "ChoosingCollection",
        "Uploading",
        "ConfirmingStop",
        "Cancelling",
        "Done",
    ] {
        assert!(covered.contains(want), "{want} has no named scene");
    }
}

#[test]
#[ignore = "slice U3 (desktop entry): Upload button disabled state + drag/drop + file picker effects"]
fn stub_desktop_entry_points_drive_the_machine() {
    unimplemented!("slice U3: wire button, drop and picker into UploadUiEvent")
}

#[test]
#[ignore = "slice U4 (shell link): effects drain to Command::Upload and replies map back"]
fn stub_engine_link_sends_start_and_maps_replies() {
    unimplemented!("slice U4: run UploadUiEffect against EngineHandle and feed UploadReply back")
}
