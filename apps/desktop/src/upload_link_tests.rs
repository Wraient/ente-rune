//! Link journeys through the real panel (`UploadPanel::dispatch` over the
//! machine `step`) and real reply types. Sends are recorded, never socketed:
//! no engine, network or credentials. The picker effect is partitioned
//! exactly as `upload_shell::dispatch` partitions it (the shell runs it, the
//! link never sees it).

use std::path::PathBuf;

use ente_feature_upload::{ChoicePhase, UploadPanel, UploadUiEffect, UploadUiEvent, UploadUiState};
use ente_sync::{Command, CreateAttempt, SendRefusal, SkipReason, UploadCommand, UploadReply, UploadSession};
use ente_upload::{Failure, JobId, Outcome, Stage};

use crate::upload_link::{apply_reply, drain, drain_queued};

type Sent = Vec<String>;

/// One panel event the way the shell dispatches it: dispatch, run the picker
/// effect aside, queue the rest for the link.
fn drive(panel: &mut UploadPanel, event: UploadUiEvent, queued: &mut Vec<UploadUiEffect>) {
    panel.dispatch(event);
    for effect in panel.take_effects() {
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

/// Drop two files onto album 7 and drain the start; returns the panel, the
/// session and the first file's job for scripting replies.
fn started_panel() -> (UploadPanel, UploadSession, JobId) {
    let mut panel = UploadPanel::new();
    let mut queued = Vec::new();
    drive(
        &mut panel,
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
    assert!(matches!(panel.state(), UploadUiState::Uploading { .. }));
    (panel, session, job)
}

#[test]
fn lifecycle_pick_choose_progress_done_dismiss() {
    let mut panel = UploadPanel::new();
    let mut queued = Vec::new();
    drive(&mut panel, UploadUiEvent::UploadRequested, &mut queued);
    assert!(queued.is_empty(), "the picker effect belongs to the shell");
    drive(
        &mut panel,
        UploadUiEvent::PickerChosen {
            paths: vec![PathBuf::from("a.jpg"), PathBuf::from("b.jpg")],
        },
        &mut queued,
    );
    drive(
        &mut panel,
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
        &mut panel,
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
        &mut panel,
        UploadReply::Finished {
            session,
            job: first,
            outcome: Outcome::Uploaded(42),
        },
        &mut queued,
    ));
    assert!(apply_reply(
        &mut panel,
        UploadReply::Skipped {
            session,
            job: second,
            reason: SkipReason::ZeroSize,
        },
        &mut queued,
    ));
    assert!(
        matches!(panel.state(), UploadUiState::Done { .. }),
        "got {:?}",
        panel.state()
    );

    drive(&mut panel, UploadUiEvent::CloseRequested, &mut queued);
    assert_eq!(panel.state(), &UploadUiState::Idle { next_session: 2 });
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
    let (mut panel, session, job) = started_panel();
    let before = panel.state().clone();
    let mut queued = Vec::new();
    let foreign = UploadSession::new(session.get() + 1);
    assert!(!apply_reply(
        &mut panel,
        UploadReply::Finished {
            session: foreign,
            job,
            outcome: Outcome::Uploaded(1),
        },
        &mut queued,
    ));
    assert!(!apply_reply(
        &mut panel,
        UploadReply::Progress {
            session: foreign,
            job,
            stage: Stage::Put,
            done: 1,
            total: 2,
        },
        &mut queued,
    ));
    assert_eq!(panel.state(), &before);
    assert!(queued.is_empty());
}

#[test]
fn create_reply_answers_only_the_minted_attempt() {
    let mut panel = UploadPanel::new();
    let mut queued = Vec::new();
    drive(&mut panel, UploadUiEvent::UploadRequested, &mut queued);
    drive(
        &mut panel,
        UploadUiEvent::PickerChosen {
            paths: vec![PathBuf::from("a.jpg")],
        },
        &mut queued,
    );
    drive(
        &mut panel,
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
    let before = panel.state().clone();
    assert!(!apply_reply(
        &mut panel,
        UploadReply::CollectionCreated {
            attempt: CreateAttempt::new(999),
            collection_id: 77,
        },
        &mut queued,
    ));
    assert_eq!(panel.state(), &before);
    assert!(apply_reply(
        &mut panel,
        UploadReply::CollectionCreated {
            attempt: CreateAttempt::new(1),
            collection_id: 77,
        },
        &mut queued,
    ));
    assert!(matches!(panel.state(), UploadUiState::Uploading { collection: 77, .. }));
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
fn failed_create_reply_returns_to_the_failed_choice() {
    let mut panel = UploadPanel::new();
    let mut queued = Vec::new();
    drive(&mut panel, UploadUiEvent::UploadRequested, &mut queued);
    drive(
        &mut panel,
        UploadUiEvent::PickerChosen {
            paths: vec![PathBuf::from("a.jpg")],
        },
        &mut queued,
    );
    drive(
        &mut panel,
        UploadUiEvent::NewAlbumNamed {
            name: "Trip".to_string(),
        },
        &mut queued,
    );
    assert_eq!(queued.len(), 1, "one create attempt is in flight");

    // A failure for another attempt is ignored; the minted one lands in the
    // Failed choice phase with the name kept for the retry entry.
    let before = panel.state().clone();
    assert!(!apply_reply(
        &mut panel,
        UploadReply::CollectionCreateFailed {
            attempt: CreateAttempt::new(999),
        },
        &mut queued,
    ));
    assert_eq!(panel.state(), &before);
    assert!(apply_reply(
        &mut panel,
        UploadReply::CollectionCreateFailed {
            attempt: CreateAttempt::new(1),
        },
        &mut queued,
    ));
    match panel.state() {
        UploadUiState::ChoosingCollection {
            phase: ChoicePhase::Failed { name },
            ..
        } => assert_eq!(name, "Trip"),
        other => panic!("expected the Failed choice phase, got {other:?}"),
    }
    assert_eq!(queued.len(), 1, "the failed reply queues nothing new");

    // Naming the album again mints the next attempt (2) for the retry.
    drive(
        &mut panel,
        UploadUiEvent::NewAlbumNamed {
            name: "Trip".to_string(),
        },
        &mut queued,
    );
    assert_eq!(
        queued[1],
        UploadUiEffect::CreateCollection {
            attempt: 2,
            name: "Trip".to_string(),
        }
    );
}

#[test]
fn stop_confirmation_drains_cancel_and_settles() {
    let (mut panel, session, job) = started_panel();
    let mut queued = Vec::new();
    drive(&mut panel, UploadUiEvent::CancelRequested, &mut queued);
    assert!(matches!(panel.state(), UploadUiState::ConfirmingStop { .. }));
    assert!(queued.is_empty(), "asking to stop sends nothing yet");
    drive(&mut panel, UploadUiEvent::StopConfirmed, &mut queued);
    let mut sent = Sent::new();
    let (unsent, count) = drain(std::mem::take(&mut queued), recording_send(&mut sent));
    assert_eq!((unsent.len(), count), (0, 1));
    assert_eq!(sent, [format!("cancel session={}", session.get())]);

    assert!(apply_reply(
        &mut panel,
        UploadReply::Cancelled { session, job },
        &mut queued,
    ));
    // The second file is still pending, so the session has not settled; its
    // own cancellation now completes it.
    let second = match panel.state() {
        UploadUiState::Cancelling { files, .. } => files[1].job,
        other => panic!("expected Cancelling, got {other:?}"),
    };
    assert!(apply_reply(
        &mut panel,
        UploadReply::Cancelled { session, job: second },
        &mut queued,
    ));
    assert!(
        matches!(panel.state(), UploadUiState::Done { .. }),
        "got {:?}",
        panel.state()
    );
}

#[test]
fn retry_from_done_drains_retry_and_completes() {
    let mut panel = UploadPanel::new();
    let mut queued = Vec::new();
    drive(
        &mut panel,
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
        &mut panel,
        UploadReply::Failed {
            session,
            job,
            reason: Failure::Transient,
        },
        &mut queued,
    ));
    assert!(matches!(panel.state(), UploadUiState::Done { .. }));
    drive(&mut panel, UploadUiEvent::RetryRequested, &mut queued);
    assert!(matches!(panel.state(), UploadUiState::Uploading { .. }));
    let (unsent, count) = drain(std::mem::take(&mut queued), recording_send(&mut sent));
    assert_eq!((unsent.len(), count), (0, 1));

    assert!(apply_reply(
        &mut panel,
        UploadReply::Finished {
            session,
            job,
            outcome: Outcome::Uploaded(9),
        },
        &mut queued,
    ));
    assert!(matches!(panel.state(), UploadUiState::Done { .. }));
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

#[test]
fn tick_with_no_engine_keeps_effects_queued_and_reports_no_change() {
    // Fixture state has no engine handle: the tick must neither send nor
    // drop, and must not claim a visible change (no idle churn).
    let mut state = crate::State::new(
        ente_feature_gallery::Gallery::fixture(0),
        crate::Report::Off,
        ente_feature_gallery::calendar_clock::MidnightState::Fixed,
        std::sync::Arc::new(|| jiff::Timestamp::UNIX_EPOCH),
        crate::boot::EngineConfig::Fixture,
    );
    let queued = vec![UploadUiEffect::DismissSession {
        session: UploadSession::new(1),
    }];
    state.upload_effects = queued.clone();
    assert!(!drain_queued(&mut state));
    assert_eq!(state.upload_effects, queued);
    // An empty queue is likewise no change.
    state.upload_effects.clear();
    assert!(!drain_queued(&mut state));
}
