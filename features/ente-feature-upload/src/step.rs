//! Pure transition for [`UploadUiState`]: every pair named, no-ops explicit.

use crate::machine::{
    ChoicePhase, UploadUiEffect, UploadUiEvent, UploadUiState, mint, reset_retryable, settle, start_upload,
};

/// Every pair named; unhandled pairs return no effects and change nothing.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut UploadUiState, event: UploadUiEvent) -> Vec<UploadUiEffect> {
    use UploadUiEvent as E;
    use UploadUiState as S;
    let old = std::mem::take(state);
    match old {
        s @ S::Idle { next_session } => match event {
            E::UploadRequested => {
                *state = s;
                vec![UploadUiEffect::OpenFilePicker]
            }
            E::PickerChosen { paths } => {
                *state = if paths.is_empty() {
                    S::Idle { next_session }
                } else {
                    S::ChoosingCollection {
                        next_session,
                        sources: paths,
                        phase: ChoicePhase::Choosing,
                    }
                };
                vec![]
            }
            E::FilesDropped {
                paths,
                active_collection,
            } => {
                if paths.is_empty() {
                    *state = s;
                    vec![]
                } else if let Some(collection) = active_collection {
                    start_upload(state, next_session, collection, paths, |_| S::Idle { next_session })
                } else {
                    *state = S::ChoosingCollection {
                        next_session,
                        sources: paths,
                        phase: ChoicePhase::Choosing,
                    };
                    vec![]
                }
            }
            E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed { .. }
            | E::CollectionSelectorCancelled
            | E::EngineReply(..)
            | E::CancelRequested
            | E::StopConfirmed
            | E::StopDismissed
            | E::RetryRequested
            | E::CloseRequested => {
                *state = s;
                vec![]
            }
        },
        S::ChoosingCollection {
            next_session,
            sources,
            phase,
        } => match event {
            E::CollectionChosen { collection } => start_upload(state, next_session, collection, sources, |sources| {
                S::ChoosingCollection {
                    next_session,
                    sources,
                    phase,
                }
            }),
            E::NewAlbumNamed { name } if !name.trim().is_empty() => {
                if matches!(phase, ChoicePhase::Creating { .. }) {
                    *state = S::ChoosingCollection {
                        next_session,
                        sources,
                        phase,
                    };
                    vec![]
                } else if let Some((id, after)) = mint(next_session) {
                    let attempt = id.get();
                    let effect = UploadUiEffect::CreateCollection {
                        attempt,
                        name: name.clone(),
                    };
                    *state = S::ChoosingCollection {
                        next_session: after,
                        sources,
                        phase: ChoicePhase::Creating { name, attempt },
                    };
                    vec![effect]
                } else {
                    *state = S::ChoosingCollection {
                        next_session,
                        sources,
                        phase,
                    };
                    vec![]
                }
            }
            E::NewAlbumNamed { .. } => {
                *state = S::ChoosingCollection {
                    next_session,
                    sources,
                    phase,
                };
                vec![]
            }
            E::CollectionCreated { attempt, collection } => match phase {
                ChoicePhase::Creating {
                    name: live_name,
                    attempt: live,
                } if attempt == live => start_upload(state, next_session, collection, sources, |sources| {
                    S::ChoosingCollection {
                        next_session,
                        sources,
                        phase: ChoicePhase::Creating {
                            name: live_name,
                            attempt: live,
                        },
                    }
                }),
                ChoicePhase::Choosing => {
                    *state = S::ChoosingCollection {
                        next_session,
                        sources,
                        phase: ChoicePhase::Choosing,
                    };
                    vec![]
                }
                ChoicePhase::Creating { name, attempt: live } => {
                    *state = S::ChoosingCollection {
                        next_session,
                        sources,
                        phase: ChoicePhase::Creating { name, attempt: live },
                    };
                    vec![]
                }
                ChoicePhase::Failed { name } => {
                    *state = S::ChoosingCollection {
                        next_session,
                        sources,
                        phase: ChoicePhase::Failed { name },
                    };
                    vec![]
                }
            },
            E::CollectionCreateFailed { attempt } => match phase {
                ChoicePhase::Creating { name, attempt: live } if attempt == live => {
                    *state = S::ChoosingCollection {
                        next_session,
                        sources,
                        phase: ChoicePhase::Failed { name },
                    };
                    vec![]
                }
                ChoicePhase::Choosing => {
                    *state = S::ChoosingCollection {
                        next_session,
                        sources,
                        phase: ChoicePhase::Choosing,
                    };
                    vec![]
                }
                ChoicePhase::Creating { name, attempt: live } => {
                    *state = S::ChoosingCollection {
                        next_session,
                        sources,
                        phase: ChoicePhase::Creating { name, attempt: live },
                    };
                    vec![]
                }
                ChoicePhase::Failed { name } => {
                    *state = S::ChoosingCollection {
                        next_session,
                        sources,
                        phase: ChoicePhase::Failed { name },
                    };
                    vec![]
                }
            },
            E::CollectionSelectorCancelled => {
                *state = S::Idle { next_session };
                vec![]
            }
            E::UploadRequested
            | E::PickerChosen { .. }
            | E::FilesDropped { .. }
            | E::EngineReply(..)
            | E::CancelRequested
            | E::StopConfirmed
            | E::StopDismissed
            | E::RetryRequested
            | E::CloseRequested => {
                *state = S::ChoosingCollection {
                    next_session,
                    sources,
                    phase,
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
            | E::FilesDropped { .. }
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed { .. }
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
            | E::FilesDropped { .. }
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed { .. }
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
            | E::FilesDropped { .. }
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed { .. }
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
                vec![UploadUiEffect::DismissSession { session }]
            }
            E::UploadRequested
            | E::PickerChosen { .. }
            | E::FilesDropped { .. }
            | E::CollectionChosen { .. }
            | E::NewAlbumNamed { .. }
            | E::CollectionCreated { .. }
            | E::CollectionCreateFailed { .. }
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
