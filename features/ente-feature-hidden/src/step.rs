//! Pure transitions for both machines: every state × event pair named,
//! unhandled pairs return no effects and change nothing.

use zeroize::Zeroizing;

use crate::machine::{
    AUTH_WINDOW_MICROS, HiddenAlbum, HiddenContent, HiddenGateEffect, HiddenGateEvent, HiddenGateState,
    HiddenOpsEffect, HiddenOpsEvent, HiddenOpsState, HiddenOverviewData, HiddenPage, HiddenPasswordEffect,
    HiddenPasswordEvent, HiddenPasswordHint, HiddenPasswordShown, HiddenPasswordState, HiddenViewEffect,
    HiddenViewEvent, HiddenViewState, PageState, PendingOp, ReplyClass, classify, effect_for, mint, owned_files,
    take_page,
};

/// Enters `Pending` with its effect, or restores when no attempt can be minted.
fn start_pending(
    state: &mut HiddenOpsState,
    next_attempt: u64,
    op: PendingOp,
    restore: impl FnOnce() -> HiddenOpsState,
) -> Vec<HiddenOpsEffect> {
    match mint(next_attempt) {
        Some((attempt, after)) => {
            let effect = effect_for(attempt, &op);
            *state = HiddenOpsState::Pending {
                attempt,
                op,
                next_attempt: after,
            };
            vec![effect]
        }
        None => {
            *state = restore();
            vec![]
        }
    }
}

/// Opens the prompt on a fresh attempt, or restores when none can be minted.
fn start_prompting(
    state: &mut HiddenGateState,
    next_attempt: u64,
    restore: impl FnOnce() -> HiddenGateState,
) -> Vec<HiddenGateEffect> {
    match mint(next_attempt) {
        Some((attempt, after)) => {
            *state = HiddenGateState::Prompting {
                attempt,
                next_attempt: after,
            };
            vec![HiddenGateEffect::RequestReauth { attempt }]
        }
        None => {
            *state = restore();
            vec![]
        }
    }
}

/// Every pair named; unhandled pairs change nothing.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step_hidden_gate(state: &mut HiddenGateState, event: HiddenGateEvent) -> Vec<HiddenGateEffect> {
    use HiddenGateEvent as E;
    use HiddenGateState as S;
    let old = std::mem::take(state);
    match old {
        s @ S::Locked { next_attempt } => match event {
            // `already_inside` is honored only in `Unlocked`: while Locked the
            // flag is never trusted, so entry always prompts (fail closed).
            E::EnterRequested { .. } => start_prompting(state, next_attempt, || s),
            E::ReauthAnswered { .. } | E::ReauthDismissed { .. } | E::ExitRequested | E::SessionEnded => {
                *state = s;
                vec![]
            }
        },
        S::Prompting { attempt, next_attempt } => match event {
            E::ReauthAnswered {
                attempt: a,
                ok,
                now_micros,
            } => {
                if a != attempt {
                    *state = S::Prompting { attempt, next_attempt };
                    vec![]
                } else if ok {
                    *state = S::Unlocked {
                        authenticated_at: now_micros,
                        next_attempt,
                    };
                    vec![HiddenGateEffect::EnterHidden]
                } else {
                    // The dialog stays open for another password try.
                    *state = S::Prompting { attempt, next_attempt };
                    vec![]
                }
            }
            E::ReauthDismissed { attempt: a } => {
                *state = if a == attempt {
                    S::Locked { next_attempt }
                } else {
                    S::Prompting { attempt, next_attempt }
                };
                vec![]
            }
            // A prompt is already open; `already_inside` is not trusted here.
            E::EnterRequested { .. } => {
                *state = S::Prompting { attempt, next_attempt };
                vec![]
            }
            E::ExitRequested | E::SessionEnded => {
                *state = S::Locked { next_attempt };
                vec![]
            }
        },
        S::Unlocked {
            authenticated_at,
            next_attempt,
        } => match event {
            E::EnterRequested {
                now_micros,
                already_inside,
            } => {
                // Negative elapsed (host clock stepped backwards) is expired, never valid.
                let elapsed = now_micros.saturating_sub(authenticated_at);
                if already_inside || (0..=AUTH_WINDOW_MICROS).contains(&elapsed) {
                    *state = S::Unlocked {
                        authenticated_at,
                        next_attempt,
                    };
                    vec![HiddenGateEffect::EnterHidden]
                } else {
                    start_prompting(state, next_attempt, || S::Unlocked {
                        authenticated_at,
                        next_attempt,
                    })
                }
            }
            E::ReauthAnswered { .. } | E::ReauthDismissed { .. } => {
                *state = S::Unlocked {
                    authenticated_at,
                    next_attempt,
                };
                vec![]
            }
            // Navigation away keeps the authentication (and its window);
            // only sign-out forgets it.
            E::ExitRequested => {
                *state = S::Unlocked {
                    authenticated_at,
                    next_attempt,
                };
                vec![]
            }
            E::SessionEnded => {
                *state = S::Locked { next_attempt };
                vec![]
            }
        },
    }
}

/// Every pair named; unhandled pairs change nothing.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step_hidden_ops(state: &mut HiddenOpsState, event: HiddenOpsEvent) -> Vec<HiddenOpsEffect> {
    use HiddenOpsEvent as E;
    use HiddenOpsState as S;
    let old = std::mem::take(state);
    match old {
        s @ S::Idle { next_attempt } => match event {
            E::HideFilesRequested { files, user_id } => match owned_files(&files, user_id) {
                Err(()) => {
                    *state = s;
                    vec![HiddenOpsEffect::OversizedSelection]
                }
                Ok(files) if files.is_empty() => {
                    *state = s;
                    vec![]
                }
                Ok(files) => start_pending(state, next_attempt, PendingOp::HideFiles { files }, || s),
            },
            E::UnhideFilesRequested { files, user_id } => {
                let owned = owned_files(&files, user_id);
                if owned.is_err() {
                    *state = s;
                    return vec![HiddenOpsEffect::OversizedSelection];
                }
                let files = owned.unwrap_or_default();
                *state = if files.is_empty() {
                    s
                } else {
                    match mint(next_attempt) {
                        Some((selector, after)) => S::ChoosingDestination {
                            files,
                            selector,
                            next_attempt: after,
                        },
                        None => s,
                    }
                };
                vec![]
            }
            E::DestinationChosen { .. }
            | E::DestinationCancelled { .. }
            | E::EngineReply(..)
            | E::RetryRequested
            | E::FailureDismissed => {
                *state = s;
                vec![]
            }
        },
        S::ChoosingDestination {
            files,
            selector,
            next_attempt,
        } => match event {
            E::DestinationChosen {
                selector: chosen,
                collection,
            } => {
                if chosen != selector {
                    // A cancelled selector answering into this one: not ours.
                    *state = S::ChoosingDestination {
                        files,
                        selector,
                        next_attempt,
                    };
                    vec![]
                } else {
                    let op = PendingOp::UnhideFiles {
                        files: files.clone(),
                        destination: collection,
                    };
                    start_pending(state, next_attempt, op, || S::ChoosingDestination {
                        files,
                        selector,
                        next_attempt,
                    })
                }
            }
            E::DestinationCancelled { selector: cancelled } => {
                *state = if cancelled == selector {
                    S::Idle { next_attempt }
                } else {
                    S::ChoosingDestination {
                        files,
                        selector,
                        next_attempt,
                    }
                };
                vec![]
            }
            E::HideFilesRequested { .. }
            | E::UnhideFilesRequested { .. }
            | E::EngineReply(..)
            | E::RetryRequested
            | E::FailureDismissed => {
                *state = S::ChoosingDestination {
                    files,
                    selector,
                    next_attempt,
                };
                vec![]
            }
        },
        S::Pending {
            attempt,
            op,
            next_attempt,
        } => match event {
            E::EngineReply(reply) => match classify(reply, attempt, &op) {
                Some(ReplyClass::Succeeded) => {
                    *state = S::Idle { next_attempt };
                    vec![]
                }
                Some(ReplyClass::Failed) => {
                    *state = S::Failed { op, next_attempt };
                    vec![]
                }
                None => {
                    *state = S::Pending {
                        attempt,
                        op,
                        next_attempt,
                    };
                    vec![]
                }
            },
            E::HideFilesRequested { .. }
            | E::UnhideFilesRequested { .. }
            | E::DestinationChosen { .. }
            | E::DestinationCancelled { .. }
            | E::RetryRequested
            | E::FailureDismissed => {
                *state = S::Pending {
                    attempt,
                    op,
                    next_attempt,
                };
                vec![]
            }
        },
        S::Failed { op, next_attempt } => match event {
            // Resending the original op is safe: the engine contract
            // (mutate.rs) skips groups already at the destination.
            E::RetryRequested => start_pending(state, next_attempt, op.clone(), || S::Failed { op, next_attempt }),
            E::FailureDismissed => {
                *state = S::Idle { next_attempt };
                vec![]
            }
            E::HideFilesRequested { .. }
            | E::UnhideFilesRequested { .. }
            | E::DestinationChosen { .. }
            | E::DestinationCancelled { .. }
            | E::EngineReply(..) => {
                *state = S::Failed { op, next_attempt };
                vec![]
            }
        },
    }
}

/// Every state × event pair is named; unhandled pairs change nothing and emit no effects.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step_hidden_view(state: &mut HiddenViewState, event: HiddenViewEvent) -> Vec<HiddenViewEffect> {
    use HiddenContent as C;
    use HiddenViewEvent as E;
    let old = std::mem::replace(
        &mut state.content,
        C::Overview {
            state: PageState::FailedFirst,
        },
    );
    match (old, event) {
        (C::Overview { state: page }, E::LoadRequested) => match mint(state.next_attempt) {
            Some((attempt, after)) => {
                state.next_attempt = after;
                state.content = C::Overview {
                    state: PageState::Loading { attempt },
                };
                vec![HiddenViewEffect::LoadHiddenPage { attempt, offset: 0 }]
            }
            None => {
                state.content = C::Overview { state: page };
                vec![]
            }
        },
        (
            C::Overview { state: mut page },
            E::Loaded {
                attempt,
                albums,
                items,
                total,
                next_offset,
            },
        ) => {
            let data = HiddenOverviewData {
                page: HiddenPage {
                    items,
                    total,
                    next_offset,
                },
                albums: albums.iter().filter_map(HiddenAlbum::from_summary).collect(),
            };
            page.accept(attempt, data);
            state.content = C::Overview { state: page };
            vec![]
        }
        (C::Overview { state: page }, E::LoadMoreRequested) => {
            if let PageState::Ready { data } = page {
                if let Some(offset) = data.page.next_offset
                    && let Some((attempt, after)) = mint(state.next_attempt)
                {
                    state.next_attempt = after;
                    state.content = C::Overview {
                        state: PageState::LoadingMore { data, attempt },
                    };
                    return vec![HiddenViewEffect::LoadHiddenPage { attempt, offset }];
                }
                state.content = C::Overview {
                    state: PageState::Ready { data },
                };
            } else {
                state.content = C::Overview { state: page };
            }
            vec![]
        }
        (C::Overview { state: mut page }, E::Failed { attempt }) => {
            page.fail(attempt);
            state.content = C::Overview { state: page };
            vec![]
        }
        (C::Overview { state: page }, E::RetryRequested) => match page {
            PageState::FailedFirst => {
                state.content = C::Overview {
                    state: PageState::FailedFirst,
                };
                let fx = step_hidden_view(state, E::LoadRequested);
                fx
            }
            PageState::FailedMore { data } => {
                if let Some(offset) = data.page.next_offset
                    && let Some((attempt, after)) = mint(state.next_attempt)
                {
                    state.next_attempt = after;
                    state.content = C::Overview {
                        state: PageState::LoadingMore { data, attempt },
                    };
                    return vec![HiddenViewEffect::LoadHiddenPage { attempt, offset }];
                }
                state.content = C::Overview {
                    state: PageState::FailedMore { data },
                };
                vec![]
            }
            other => {
                state.content = C::Overview { state: other };
                vec![]
            }
        },
        (C::Overview { state: page }, E::OpenAlbum { id }) => {
            let Some(data) = take_page(page) else {
                state.content = C::Overview {
                    state: PageState::FailedFirst,
                };
                return vec![];
            };
            let found = data.albums.iter().find(|album| album.id == id).cloned();
            match (found, mint(state.next_attempt)) {
                (Some(album), Some((attempt, after))) => {
                    state.next_attempt = after;
                    state.content = C::Album {
                        overview: data,
                        album,
                        state: PageState::Loading { attempt },
                    };
                    vec![HiddenViewEffect::LoadAlbumPage {
                        attempt,
                        collection: id,
                        offset: 0,
                    }]
                }
                _ => {
                    state.content = C::Overview {
                        state: PageState::Ready { data },
                    };
                    vec![]
                }
            }
        }
        (
            C::Overview { state: page },
            E::AlbumLoaded { .. } | E::AlbumFailed { .. } | E::AlbumLoadMoreRequested | E::BackRequested,
        ) => {
            state.content = C::Overview { state: page };
            vec![]
        }
        (
            C::Album {
                overview,
                album,
                state: page,
            },
            E::AlbumLoaded {
                attempt,
                items,
                total,
                next_offset,
            },
        ) => {
            let mut page = page;
            page.accept(
                attempt,
                HiddenPage {
                    items,
                    total,
                    next_offset,
                },
            );
            state.content = C::Album {
                overview,
                album,
                state: page,
            };
            vec![]
        }
        (
            C::Album {
                overview,
                album,
                state: page,
            },
            E::AlbumLoadMoreRequested,
        ) => {
            let collection = album.id;
            if let PageState::Ready { data } = page {
                if let Some(offset) = data.next_offset
                    && let Some((attempt, after)) = mint(state.next_attempt)
                {
                    state.next_attempt = after;
                    state.content = C::Album {
                        overview,
                        album,
                        state: PageState::LoadingMore { data, attempt },
                    };
                    return vec![HiddenViewEffect::LoadAlbumPage {
                        attempt,
                        collection,
                        offset,
                    }];
                }
                state.content = C::Album {
                    overview,
                    album,
                    state: PageState::Ready { data },
                };
            } else {
                state.content = C::Album {
                    overview,
                    album,
                    state: page,
                };
            }
            vec![]
        }
        (
            C::Album {
                overview,
                album,
                state: mut page,
            },
            E::AlbumFailed { attempt },
        ) => {
            page.fail(attempt);
            state.content = C::Album {
                overview,
                album,
                state: page,
            };
            vec![]
        }
        (
            C::Album {
                overview,
                album,
                state: page,
            },
            E::RetryRequested,
        ) => match page {
            PageState::FailedFirst => {
                let collection = album.id;
                match mint(state.next_attempt) {
                    Some((attempt, after)) => {
                        state.next_attempt = after;
                        state.content = C::Album {
                            overview,
                            album,
                            state: PageState::Loading { attempt },
                        };
                        vec![HiddenViewEffect::LoadAlbumPage {
                            attempt,
                            collection,
                            offset: 0,
                        }]
                    }
                    None => {
                        state.content = C::Album {
                            overview,
                            album,
                            state: PageState::FailedFirst,
                        };
                        vec![]
                    }
                }
            }
            PageState::FailedMore { data } => {
                let collection = album.id;
                if let Some(offset) = data.next_offset
                    && let Some((attempt, after)) = mint(state.next_attempt)
                {
                    state.next_attempt = after;
                    state.content = C::Album {
                        overview,
                        album,
                        state: PageState::LoadingMore { data, attempt },
                    };
                    return vec![HiddenViewEffect::LoadAlbumPage {
                        attempt,
                        collection,
                        offset,
                    }];
                }
                state.content = C::Album {
                    overview,
                    album,
                    state: PageState::FailedMore { data },
                };
                vec![]
            }
            other => {
                state.content = C::Album {
                    overview,
                    album,
                    state: other,
                };
                vec![]
            }
        },
        (C::Album { overview, .. }, E::BackRequested) => {
            state.content = C::Overview {
                state: PageState::Ready { data: overview },
            };
            vec![]
        }
        (
            C::Album {
                overview,
                album,
                state: page,
            },
            E::LoadRequested | E::Loaded { .. } | E::LoadMoreRequested | E::Failed { .. } | E::OpenAlbum { .. },
        ) => {
            state.content = C::Album {
                overview,
                album,
                state: page,
            };
            vec![]
        }
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step_hidden_password(state: &mut HiddenPasswordState, event: HiddenPasswordEvent) -> Vec<HiddenPasswordEffect> {
    match event {
        HiddenPasswordEvent::Edited => {
            state.hint = HiddenPasswordHint::None;
            vec![]
        }
        HiddenPasswordEvent::ToggleShown => {
            state.shown = match state.shown {
                HiddenPasswordShown::Hidden => HiddenPasswordShown::Shown,
                HiddenPasswordShown::Shown => HiddenPasswordShown::Hidden,
            };
            state.edit.set_revealed(state.shown == HiddenPasswordShown::Shown);
            vec![]
        }
        HiddenPasswordEvent::Submitted { attempt } => {
            if state.edit.text.is_empty() {
                state.hint = HiddenPasswordHint::Required;
                return vec![];
            }
            let text = std::mem::take(&mut state.edit.text);
            state.edit.replace_text(String::new());
            state.hint = HiddenPasswordHint::None;
            vec![HiddenPasswordEffect::VerifyPassword {
                attempt,
                password: Zeroizing::new(text),
            }]
        }
        HiddenPasswordEvent::Answered { ok } => {
            state.hint = if ok {
                HiddenPasswordHint::None
            } else {
                HiddenPasswordHint::Incorrect
            };
            state.edit.clear();
            vec![]
        }
        HiddenPasswordEvent::Dismissed => {
            state.edit.clear();
            state.shown = HiddenPasswordShown::Hidden;
            state.edit.set_revealed(false);
            state.hint = HiddenPasswordHint::None;
            vec![]
        }
    }
}
