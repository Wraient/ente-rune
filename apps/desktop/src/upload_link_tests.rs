//! Link journeys through the real machine (`step`) and real reply types.
//! Sends are recorded, never socketed: no engine, network or credentials.
//! The picker effect is partitioned exactly as `upload_shell::dispatch`
//! partitions it (the shell runs it, the link never sees it).

use std::path::PathBuf;

use ente_feature_upload::{UploadUiEffect, UploadUiEvent, UploadUiState, step};
use ente_sync::{Command, CreateAttempt, SendRefusal, SkipReason, UploadCommand, UploadReply, UploadSession};
use ente_upload::{Failure, JobId, Outcome, Stage};

use crate::upload_link::{apply_reply, drain};

type Sent = Vec<String>;

/// One machine event the way the shell dispatches it: step, run the picker
/// effect aside, queue the rest for the link.
fn drive(state: &mut UploadUiState, event: UploadUiEvent, queued: &mut Vec<UploadUiEffect>) {
    for effect in step(state, event) {
        if !matches!(effect, UploadUiEffect::OpenFilePicker) {
            queued.push(effect);
        }
    }
}

fn summarize(command: &UploadCommand) -> String {
    match command {
        UploadCommand::Start(start) => format!(
            "start session={} collection={} jobs={:?}",
            start.session.get(),
            start.collection_id,
            start.files.iter().map(|f| f.job.get()).collect::<Vec<_>>()
        ),
        UploadCommand::CreateCollection { attempt, name } => {
            format!("create attempt={} name={name}", attempt.get())
        }
        UploadCommand::Cancel { session } => format!("cancel session={}", session.get()),
        UploadCommand::Retry { session, job } => {
            format!("retry session={} job={:?}", session.get(), job.map(JobId::get))
        }
        UploadCommand::Dismiss { session } => format!("dismiss session={}", session.get()),
    }
}

fn recording_send(sent: &mut Sent) -> impl FnMut(UploadCommand) -> Result<(), (Command, SendRefusal)> + '_ {
    move |command| {
        sent.push(summarize(&command));
        Ok(())
    }
}

/// Drop two files onto album 7 and drain the start; returns the session and
/// the first file's job for scripting replies.
fn started_session() -> (UploadUiState, UploadSession, JobId) {
    let mut state = UploadUiState::default();
    let mut queued = Vec::new();
    drive(
        &mut state,
        UploadUiEvent::FilesDropped {
            paths: vec![PathBuf::from("a.jpg"), PathBuf::from("b.jpg")],
            active_collection: Some(7),
        },
        &mut queued,
    );
    let [UploadUiEffect::StartSession { session, files, .. }] = &queued[..] else {
        panic!("expected one queued start, got {queued:?}");
    };
    let (session, job) = (*session, files[0].job);
    let mut sent = Sent::new();
    let (unsent, count) = drain(queued, recording_send(&mut sent));
    assert_eq!((unsent.len(), count), (0, 1));
    assert!(matches!(state, UploadUiState::Uploading { .. }));
    (state, session, job)
}

#[test]
fn lifecycle_pick_choose_progress_done_dismiss() {
    let mut state = UploadUiState::default();
    let mut queued = Vec::new();
    drive(&mut state, UploadUiEvent::UploadRequested, &mut queued);
    assert!(queued.is_empty(), "the picker effect belongs to the shell");
    drive(
        &mut state,
        UploadUiEvent::PickerChosen {
            paths: vec![PathBuf::from("a.jpg"), PathBuf::from("b.jpg")],
        },
        &mut queued,
    );
    drive(
        &mut state,
        UploadUiEvent::CollectionChosen { collection: 7 },
        &mut queued,
    );
    let [UploadUiEffect::StartSession { session, files, .. }] = &queued[..] else {
        panic!("expected one queued start, got {queued:?}");
    };
    let (session, (first, second)) = (*session, (files[0].job, files[1].job));

    let mut sent = Sent::new();
    let (unsent, count) = drain(std::mem::take(&mut queued), recording_send(&mut sent));
    assert_eq!((unsent.len(), count), (0, 1));

    // Progress lands on the file; the uploaded file finishes; the second
    // file is ineligible (a duplicate-class `Skipped`, never a retryable
    // failure), which settles the session into Done.
    assert!(apply_reply(
        &mut state,
        UploadReply::Progress {
            session,
            job: first,
            stage: Stage::Hash,
            done: 50,
            total: 100,
        },
        &mut queued,
    ));
    assert!(apply_reply(
        &mut state,
        UploadReply::Finished {
            session,
            job: first,
            outcome: Outcome::Uploaded(42),
        },
        &mut queued,
    ));
    assert!(apply_reply(
        &mut state,
        UploadReply::Skipped {
            session,
            job: second,
            reason: SkipReason::ZeroSize,
        },
        &mut queued,
    ));
    assert!(matches!(state, UploadUiState::Done { .. }), "got {state:?}");

    drive(&mut state, UploadUiEvent::CloseRequested, &mut queued);
    assert_eq!(state, UploadUiState::Idle { next_session: 2 });
    let (unsent, count) = drain(std::mem::take(&mut queued), recording_send(&mut sent));
    assert_eq!((unsent.len(), count), (0, 1));
    assert_eq!(
        sent,
        [
            format!("start session=1 collection=7 jobs={:?}", [first.get(), second.get()]),
            "dismiss session=1".to_string(),
        ]
    );
}

#[test]
fn foreign_session_reply_changes_nothing() {
    let (mut state, session, job) = started_session();
    let before = state.clone();
    let mut queued = Vec::new();
    let foreign = UploadSession::new(session.get() + 1);
    assert!(!apply_reply(
        &mut state,
        UploadReply::Finished {
            session: foreign,
            job,
            outcome: Outcome::Uploaded(1),
        },
        &mut queued,
    ));
    assert!(!apply_reply(
        &mut state,
        UploadReply::Progress {
            session: foreign,
            job,
            stage: Stage::Put,
            done: 1,
            total: 2,
        },
        &mut queued,
    ));
    assert_eq!(state, before);
    assert!(queued.is_empty());
}

#[test]
fn create_reply_answers_only_the_minted_attempt() {
    let mut state = UploadUiState::default();
    let mut queued = Vec::new();
    drive(&mut state, UploadUiEvent::UploadRequested, &mut queued);
    drive(
        &mut state,
        UploadUiEvent::PickerChosen {
            paths: vec![PathBuf::from("a.jpg")],
        },
        &mut queued,
    );
    drive(
        &mut state,
        UploadUiEvent::NewAlbumNamed {
            name: "Trip".to_string(),
        },
        &mut queued,
    );
    assert_eq!(
        queued,
        vec![UploadUiEffect::CreateCollection {
            attempt: 1,
            name: "Trip".to_string(),
        }]
    );
    let mut sent = Sent::new();
    let (unsent, _) = drain(std::mem::take(&mut queued), recording_send(&mut sent));
    assert!(unsent.is_empty());

    // A success for another attempt is ignored; the minted one starts the
    // session into the created collection (session 2: the create minted 1).
    let before = state.clone();
    assert!(!apply_reply(
        &mut state,
        UploadReply::CollectionCreated {
            attempt: CreateAttempt::new(999),
            collection_id: 77,
        },
        &mut queued,
    ));
    assert_eq!(state, before);
    assert!(apply_reply(
        &mut state,
        UploadReply::CollectionCreated {
            attempt: CreateAttempt::new(1),
            collection_id: 77,
        },
        &mut queued,
    ));
    assert!(matches!(state, UploadUiState::Uploading { collection: 77, .. }));
    let (unsent, _) = drain(std::mem::take(&mut queued), recording_send(&mut sent));
    assert!(unsent.is_empty());
    assert_eq!(
        sent,
        [
            "create attempt=1 name=Trip".to_string(),
            format!("start session=2 collection=77 jobs=[{:?}]", 2 * 64 + 1),
        ]
    );
}

#[test]
fn stop_confirmation_drains_cancel_and_settles() {
    let (mut state, session, job) = started_session();
    let mut queued = Vec::new();
    drive(&mut state, UploadUiEvent::CancelRequested, &mut queued);
    assert!(matches!(state, UploadUiState::ConfirmingStop { .. }));
    assert!(queued.is_empty(), "asking to stop sends nothing yet");
    drive(&mut state, UploadUiEvent::StopConfirmed, &mut queued);
    let mut sent = Sent::new();
    let (unsent, count) = drain(std::mem::take(&mut queued), recording_send(&mut sent));
    assert_eq!((unsent.len(), count), (0, 1));
    assert_eq!(sent, [format!("cancel session={}", session.get())]);

    assert!(apply_reply(
        &mut state,
        UploadReply::Cancelled { session, job },
        &mut queued,
    ));
    // The second file is still pending, so the session has not settled; its
    // own cancellation now completes it.
    let second = match &state {
        UploadUiState::Cancelling { files, .. } => files[1].job,
        other => panic!("expected Cancelling, got {other:?}"),
    };
    assert!(apply_reply(
        &mut state,
        UploadReply::Cancelled { session, job: second },
        &mut queued,
    ));
    assert!(matches!(state, UploadUiState::Done { .. }), "got {state:?}");
}

#[test]
fn retry_from_done_drains_retry_and_completes() {
    let mut state = UploadUiState::default();
    let mut queued = Vec::new();
    drive(
        &mut state,
        UploadUiEvent::FilesDropped {
            paths: vec![PathBuf::from("a.jpg")],
            active_collection: Some(3),
        },
        &mut queued,
    );
    let [UploadUiEffect::StartSession { session, files, .. }] = &queued[..] else {
        panic!("expected one queued start, got {queued:?}");
    };
    let (session, job) = (*session, files[0].job);
    let mut sent = Sent::new();
    drain(std::mem::take(&mut queued), recording_send(&mut sent));

    assert!(apply_reply(
        &mut state,
        UploadReply::Failed {
            session,
            job,
            reason: Failure::Transient,
        },
        &mut queued,
    ));
    assert!(matches!(state, UploadUiState::Done { .. }));
    drive(&mut state, UploadUiEvent::RetryRequested, &mut queued);
    assert!(matches!(state, UploadUiState::Uploading { .. }));
    let (unsent, count) = drain(std::mem::take(&mut queued), recording_send(&mut sent));
    assert_eq!((unsent.len(), count), (0, 1));

    assert!(apply_reply(
        &mut state,
        UploadReply::Finished {
            session,
            job,
            outcome: Outcome::Uploaded(9),
        },
        &mut queued,
    ));
    assert!(matches!(state, UploadUiState::Done { .. }));
    assert_eq!(
        sent,
        [
            format!("start session=1 collection=3 jobs=[{}]", job.get()),
            "retry session=1 job=None".to_string(),
        ]
    );
}

#[test]
fn refused_send_keeps_the_queue_for_the_next_tick() {
    let session = UploadSession::new(4);
    let effects = vec![
        UploadUiEffect::CancelSession { session },
        UploadUiEffect::DismissSession { session },
    ];

    // Refused on the first send: nothing is lost or reordered.
    let (unsent, sent_count) = drain(effects.clone(), |command| {
        Err((Command::Upload(command), SendRefusal::QueueFullOrClosed))
    });
    assert_eq!(sent_count, 0);
    assert_eq!(unsent, effects);

    // Refused on the second send: the first is gone, the rest stays queued.
    let mut calls = 0;
    let (unsent, sent_count) = drain(effects.clone(), |command| {
        calls += 1;
        if calls == 1 {
            Ok(())
        } else {
            Err((Command::Upload(command), SendRefusal::QueueFullOrClosed))
        }
    });
    assert_eq!(sent_count, 1);
    assert_eq!(unsent, effects[1..].to_vec());

    // The next tick delivers what remains.
    let mut sent = Sent::new();
    let (unsent, sent_count) = drain(unsent, recording_send(&mut sent));
    assert_eq!((unsent.len(), sent_count), (0, 1));
    assert_eq!(sent, ["dismiss session=4".to_string()]);
}

#[test]
fn picker_effect_never_reaches_the_engine() {
    let mut sent = Sent::new();
    let (unsent, count) = drain(
        vec![
            UploadUiEffect::OpenFilePicker,
            UploadUiEffect::DismissSession {
                session: UploadSession::new(1),
            },
        ],
        recording_send(&mut sent),
    );
    assert_eq!((unsent.len(), count), (0, 2));
    assert_eq!(sent, ["dismiss session=1".to_string()]);
}
