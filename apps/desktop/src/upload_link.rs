//! Engine link for the upload panel (slice U4): drains queued
//! `UploadUiEffect`s to `Command::Upload` and maps `Event::Upload` replies
//! back into the panel.
//!
//! Registration (this slice): `lib.rs` declares this module,
//! `upload_shell::link_tick` calls [`tick`] each poll after
//! `collect_effects` moves the panel outbox into `State::upload_effects`, and
//! the wiring reply intercept calls [`on_reply`] for `Event::Upload`. The
//! shell queues every non-picker effect in that buffer (its `dispatch` runs
//! `OpenFilePicker` itself); this module is the only sender.
//!
//! The machine in `ente-feature-upload` owns all session logic and re-checks
//! session and create-attempt identity in `step`; the pre-filter in
//! [`apply_reply`] only keeps foreign replies from cloning or disturbing the
//! panel state. Sends are nonblocking and happen on the poll thread; a refused
//! send keeps its effect queued for the next tick, so a command is never
//! dropped and the machine never waits on a reply that was not sent.

use ente_feature_upload::{UploadPanel, UploadUiEffect, UploadUiEvent, UploadUiState};
use ente_sync::{Command, CreateAttempt, SendRefusal, UploadCommand, UploadReply, UploadSession, UploadStart};
use rune::Tx;

use crate::State;

/// Poll tick: send every queued upload effect to the engine. Returns `false`
/// always: sending changes nothing visible (the machine already transitioned
/// when the effect was produced, and that transition was reported then), and
/// a refusal requeues for the next engine wake instead of spinning polls.
pub(crate) fn tick(s: &mut State, _now: f64, _tx: &mut Tx) -> bool {
    drain_queued(s)
}

/// The tick body without the frame plumbing, so tests can drive it on a
/// plain fixture `State`. With no engine (booting, or fixture scenes) the
/// queue is left untouched and the next tick retries once a handle exists.
pub(crate) fn drain_queued(s: &mut State) -> bool {
    if s.upload_effects.is_empty() {
        return false;
    }
    let Some(engine) = s.engine().cloned() else {
        return false;
    };
    let queued = std::mem::take(&mut s.upload_effects);
    let (unsent, _sent) = drain(queued, |command| {
        engine
            .send(Command::Upload(command))
            .map_err(|refused| (refused.command, refused.reason))
    });
    s.upload_effects = unsent;
    false
}

/// One `Event::Upload` reply: map it to the panel event and queue whatever
/// effects the step produces (a created collection starts the session here).
pub(crate) fn on_reply(s: &mut State, reply: UploadReply, _tx: &mut Tx) -> bool {
    apply_reply(&mut s.upload, reply, &mut s.upload_effects)
}

/// Send queued effects in order until one is refused; the refused effect and
/// everything behind it come back unsent, in order, for the next tick. The
/// picker effect is shell-owned (`upload_shell::dispatch` runs it, so it
/// never queues); if one somehow arrives it is dropped with a warning
/// instead of being sent.
pub(crate) fn drain(
    effects: Vec<UploadUiEffect>,
    mut send: impl FnMut(UploadCommand) -> Result<(), (Command, SendRefusal)>,
) -> (Vec<UploadUiEffect>, usize) {
    let mut sent = 0;
    let mut iter = effects.into_iter();
    for effect in &mut iter {
        let Some(command) = to_command(effect) else {
            log::warn!("upload link: picker effect reached the engine drain; dropping it");
            sent += 1;
            continue;
        };
        match send(command) {
            Ok(()) => sent += 1,
            Err((refused, reason)) => {
                log::warn!("upload link: engine refused a command ({reason:?}); queued for retry");
                let mut unsent: Vec<UploadUiEffect> = match from_command(refused) {
                    Some(restored) => vec![restored],
                    None => {
                        log::warn!("upload link: refused command was not an upload command; dropping it");
                        vec![]
                    }
                };
                unsent.extend(iter);
                return (unsent, sent);
            }
        }
    }
    (vec![], sent)
}

/// Apply one engine reply to the panel, queueing its effects. A reply for a
/// foreign session changes nothing. Collection replies carry no session; they
/// unwrap to the machine's create-attempt events, which answer only for the
/// attempt the machine minted.
pub(crate) fn apply_reply(panel: &mut UploadPanel, reply: UploadReply, queued: &mut Vec<UploadUiEffect>) -> bool {
    if let (Some(want), Some(have)) = (reply_session(&reply), state_session(panel.state()))
        && want != have
    {
        return false;
    }
    let event = match reply {
        UploadReply::CollectionCreated { attempt, collection_id } => UploadUiEvent::CollectionCreated {
            attempt: attempt.get(),
            collection: collection_id,
        },
        UploadReply::CollectionCreateFailed { attempt } => {
            UploadUiEvent::CollectionCreateFailed { attempt: attempt.get() }
        }
        other => UploadUiEvent::EngineReply(other),
    };
    let before = panel.state().clone();
    panel.dispatch(event);
    let effects = panel.take_effects();
    let changed = panel.state() != &before || !effects.is_empty();
    queued.extend(effects);
    changed
}

fn to_command(effect: UploadUiEffect) -> Option<UploadCommand> {
    match effect {
        UploadUiEffect::OpenFilePicker => None,
        UploadUiEffect::CreateCollection { attempt, name } => Some(UploadCommand::CreateCollection {
            attempt: CreateAttempt::new(attempt),
            name,
        }),
        UploadUiEffect::StartSession {
            session,
            collection,
            files,
        } => Some(UploadCommand::Start(UploadStart {
            session,
            collection_id: collection,
            files,
        })),
        UploadUiEffect::CancelSession { session } => Some(UploadCommand::Cancel { session }),
        UploadUiEffect::RetrySession { session, job } => Some(UploadCommand::Retry { session, job }),
        UploadUiEffect::DismissSession { session } => Some(UploadCommand::Dismiss { session }),
    }
}

fn from_command(command: Command) -> Option<UploadUiEffect> {
    let Command::Upload(command) = command else {
        return None;
    };
    Some(match command {
        UploadCommand::Start(start) => UploadUiEffect::StartSession {
            session: start.session,
            collection: start.collection_id,
            files: start.files,
        },
        UploadCommand::CreateCollection { attempt, name } => UploadUiEffect::CreateCollection {
            attempt: attempt.get(),
            name,
        },
        UploadCommand::Cancel { session } => UploadUiEffect::CancelSession { session },
        UploadCommand::Retry { session, job } => UploadUiEffect::RetrySession { session, job },
        UploadCommand::Dismiss { session } => UploadUiEffect::DismissSession { session },
    })
}

fn reply_session(reply: &UploadReply) -> Option<UploadSession> {
    match reply {
        UploadReply::Progress { session, .. }
        | UploadReply::Finished { session, .. }
        | UploadReply::Failed { session, .. }
        | UploadReply::Skipped { session, .. }
        | UploadReply::Cancelled { session, .. }
        | UploadReply::Unresolved { session, .. }
        | UploadReply::Exhausted { session, .. }
        | UploadReply::Refused { session, .. } => Some(*session),
        UploadReply::CollectionCreated { .. } | UploadReply::CollectionCreateFailed { .. } => None,
    }
}

fn state_session(state: &UploadUiState) -> Option<UploadSession> {
    match state {
        UploadUiState::Idle { .. } | UploadUiState::ChoosingCollection { .. } => None,
        UploadUiState::Uploading { session, .. }
        | UploadUiState::ConfirmingStop { session, .. }
        | UploadUiState::Cancelling { session, .. }
        | UploadUiState::Done { session, .. } => Some(*session),
    }
}
