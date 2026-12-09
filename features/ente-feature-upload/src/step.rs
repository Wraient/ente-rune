//! The pure transition for [`UploadUiState`]: every state × event pair named,
//! unhandled pairs written out and returning no effects.

use crate::machine::{UploadUiEffect, UploadUiEvent, UploadUiState, intake, reset_retryable, settle, start_upload};

/// Every state × event pair is named below; pairs with no transition return no
/// effects and change nothing (no idle churn, no stale-answer revival).
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut UploadUiState, event: UploadUiEvent) -> Vec<UploadUiEffect> {
    use UploadUiEvent as E;
    use UploadUiState as S;
    let old = std::mem::take(state);
    match old {
        S::Idle { next_session } => match event {
            E::UploadRequested => {
                *state = S::AwaitingPicker { next_session };
                vec![UploadUiEffect::OpenFilePicker]
            }
            E::FilesDropped {
                paths,
                active_collection,
            } => {
                let sources = intake(paths);
                if sources.is_empty() {
                    *state = S::Idle { next_session };
                    vec![]
                } else if let Some(collection) = active_collection {
                    start_upload(state, next_session, collection, sources, |_| S::Idle { next_session })
                } else {
                    *state = S::ChoosingCollection { next_session, sources };
                    vec![]
                }
            }
            E::PickerChosen { .. }
            | E::PickerCancelled
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed
            | E::CollectionSelectorCancelled
            | E::EngineReply(..)
            | E::CancelRequested
            | E::StopConfirmed
            | E::StopDismissed
            | E::RetryRequested
            | E::CloseRequested => {
                *state = S::Idle { next_session };
                vec![]
            }
        },
        S::AwaitingPicker { next_session } => match event {
            E::PickerChosen { paths } => {
                let sources = intake(paths);
                *state = if sources.is_empty() {
                    S::Idle { next_session }
                } else {
                    S::ChoosingCollection { next_session, sources }
                };
                vec![]
            }
            E::PickerCancelled => {
                *state = S::Idle { next_session };
                vec![]
            }
            E::UploadRequested
            | E::FilesDropped { .. }
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed
            | E::CollectionSelectorCancelled
            | E::EngineReply(..)
            | E::CancelRequested
            | E::StopConfirmed
            | E::StopDismissed
            | E::RetryRequested
            | E::CloseRequested => {
                *state = S::AwaitingPicker { next_session };
                vec![]
            }
        },
        S::ChoosingCollection { next_session, sources } => match event {
            E::CollectionChosen { collection } => start_upload(state, next_session, collection, sources, |sources| {
                S::ChoosingCollection { next_session, sources }
            }),
            E::NewAlbumNamed { name } if !name.trim().is_empty() => {
                let effect = UploadUiEffect::CreateCollection { name: name.clone() };
                *state = S::CreatingCollection {
                    next_session,
                    sources,
                    name,
                };
                vec![effect]
            }
            E::NewAlbumNamed { .. } => {
                *state = S::ChoosingCollection { next_session, sources };
                vec![]
            }
            E::CollectionSelectorCancelled => {
                *state = S::Idle { next_session };
                vec![]
            }
            E::UploadRequested
            | E::PickerChosen { .. }
            | E::PickerCancelled
            | E::FilesDropped { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed
            | E::EngineReply(..)
            | E::CancelRequested
            | E::StopConfirmed
            | E::StopDismissed
            | E::RetryRequested
            | E::CloseRequested => {
                *state = S::ChoosingCollection { next_session, sources };
                vec![]
            }
        },
        S::CreatingCollection {
            next_session,
            sources,
            name,
        } => match event {
            E::CollectionCreated { collection } => start_upload(state, next_session, collection, sources, |sources| {
                S::CreatingCollection {
                    next_session,
                    sources,
                    name,
                }
            }),
            E::CollectionCreateFailed => {
                *state = S::CollectionFailed {
                    next_session,
                    sources,
                    name,
                };
                vec![]
            }
            E::CollectionSelectorCancelled => {
                *state = S::Idle { next_session };
                vec![]
            }
            E::UploadRequested
            | E::PickerChosen { .. }
            | E::PickerCancelled
            | E::FilesDropped { .. }
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::EngineReply(..)
            | E::CancelRequested
            | E::StopConfirmed
            | E::StopDismissed
            | E::RetryRequested
            | E::CloseRequested => {
                *state = S::CreatingCollection {
                    next_session,
                    sources,
                    name,
                };
                vec![]
            }
        },
        S::CollectionFailed {
            next_session,
            sources,
            name,
        } => match event {
            E::CollectionChosen { collection } => start_upload(state, next_session, collection, sources, |sources| {
                S::CollectionFailed {
                    next_session,
                    sources,
                    name,
                }
            }),
            E::NewAlbumNamed { name: new_name } if !new_name.trim().is_empty() => {
                let effect = UploadUiEffect::CreateCollection { name: new_name.clone() };
                *state = S::CreatingCollection {
                    next_session,
                    sources,
                    name: new_name,
                };
                vec![effect]
            }
            E::NewAlbumNamed { .. } => {
                *state = S::CollectionFailed {
                    next_session,
                    sources,
                    name,
                };
                vec![]
            }
            E::CollectionSelectorCancelled => {
                *state = S::Idle { next_session };
                vec![]
            }
            E::UploadRequested
            | E::PickerChosen { .. }
            | E::PickerCancelled
            | E::FilesDropped { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed
            | E::EngineReply(..)
            | E::CancelRequested
            | E::StopConfirmed
            | E::StopDismissed
            | E::RetryRequested
            | E::CloseRequested => {
                *state = S::CollectionFailed {
                    next_session,
                    sources,
                    name,
                };
                vec![]
            }
        },
        S::Uploading {
            session,
            next_session,
            collection,
            mut files,
        } => match event {
            E::EngineReply(reply) => {
                *state = settle(
                    session,
                    next_session,
                    collection,
                    files,
                    reply,
                    |session, next_session, collection, files| S::Uploading {
                        session,
                        next_session,
                        collection,
                        files,
                    },
                );
                vec![]
            }
            E::CancelRequested | E::CloseRequested => {
                *state = S::ConfirmingStop {
                    session,
                    next_session,
                    collection,
                    files,
                };
                vec![]
            }
            E::RetryRequested => {
                let reset = reset_retryable(&mut files);
                *state = S::Uploading {
                    session,
                    next_session,
                    collection,
                    files,
                };
                if reset {
                    vec![UploadUiEffect::RetrySession { session, job: None }]
                } else {
                    vec![]
                }
            }
            E::UploadRequested
            | E::PickerChosen { .. }
            | E::PickerCancelled
            | E::FilesDropped { .. }
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed
            | E::CollectionSelectorCancelled
            | E::StopConfirmed
            | E::StopDismissed => {
                *state = S::Uploading {
                    session,
                    next_session,
                    collection,
                    files,
                };
                vec![]
            }
        },
        S::ConfirmingStop {
            session,
            next_session,
            collection,
            files,
        } => match event {
            E::StopDismissed => {
                *state = S::Uploading {
                    session,
                    next_session,
                    collection,
                    files,
                };
                vec![]
            }
            E::StopConfirmed => {
                *state = S::Cancelling {
                    session,
                    next_session,
                    collection,
                    files,
                };
                vec![UploadUiEffect::CancelSession { session }]
            }
            E::EngineReply(reply) => {
                *state = settle(
                    session,
                    next_session,
                    collection,
                    files,
                    reply,
                    |session, next_session, collection, files| S::ConfirmingStop {
                        session,
                        next_session,
                        collection,
                        files,
                    },
                );
                vec![]
            }
            E::UploadRequested
            | E::PickerChosen { .. }
            | E::PickerCancelled
            | E::FilesDropped { .. }
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed
            | E::CollectionSelectorCancelled
            | E::CancelRequested
            | E::RetryRequested
            | E::CloseRequested => {
                *state = S::ConfirmingStop {
                    session,
                    next_session,
                    collection,
                    files,
                };
                vec![]
            }
        },
        S::Cancelling {
            session,
            next_session,
            collection,
            files,
        } => match event {
            E::EngineReply(reply) => {
                *state = settle(
                    session,
                    next_session,
                    collection,
                    files,
                    reply,
                    |session, next_session, collection, files| S::Cancelling {
                        session,
                        next_session,
                        collection,
                        files,
                    },
                );
                vec![]
            }
            E::UploadRequested
            | E::PickerChosen { .. }
            | E::PickerCancelled
            | E::FilesDropped { .. }
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed
            | E::CollectionSelectorCancelled
            | E::CancelRequested
            | E::StopConfirmed
            | E::StopDismissed
            | E::RetryRequested
            | E::CloseRequested => {
                *state = S::Cancelling {
                    session,
                    next_session,
                    collection,
                    files,
                };
                vec![]
            }
        },
        S::Done {
            session,
            next_session,
            collection,
            mut files,
        } => match event {
            E::RetryRequested => {
                if reset_retryable(&mut files) {
                    *state = S::Uploading {
                        session,
                        next_session,
                        collection,
                        files,
                    };
                    vec![UploadUiEffect::RetrySession { session, job: None }]
                } else {
                    *state = S::Done {
                        session,
                        next_session,
                        collection,
                        files,
                    };
                    vec![]
                }
            }
            E::CloseRequested => {
                *state = S::Idle { next_session };
                vec![]
            }
            E::UploadRequested
            | E::PickerChosen { .. }
            | E::PickerCancelled
            | E::FilesDropped { .. }
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed
            | E::CollectionSelectorCancelled
            | E::EngineReply(..)
            | E::CancelRequested
            | E::StopConfirmed
            | E::StopDismissed => {
                *state = S::Done {
                    session,
                    next_session,
                    collection,
                    files,
                };
                vec![]
            }
        },
    }
}
