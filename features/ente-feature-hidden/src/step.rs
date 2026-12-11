//! Pure transitions for both machines: every state × event pair named,
//! unhandled pairs return no effects and change nothing.

use zeroize::Zeroizing;

use crate::machine::{
    AUTH_WINDOW_MICROS, HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenOpsEffect, HiddenOpsEvent,
    HiddenOpsState, HiddenPasswordEffect, HiddenPasswordEvent, HiddenPasswordHint, HiddenPasswordPhase,
    HiddenPasswordShown, HiddenPasswordState, PendingOp, ReplyClass, classify, effect_for, mint, owned_files,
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

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step_hidden_password(state: &mut HiddenPasswordState, event: HiddenPasswordEvent) -> Vec<HiddenPasswordEffect> {
    use HiddenPasswordPhase as P;
    match event {
        HiddenPasswordEvent::Edited => {
            if state.phase == P::Editing {
                state.hint = HiddenPasswordHint::None;
            }
            vec![]
        }
        HiddenPasswordEvent::ToggleShown => {
            if state.phase == P::Editing {
                state.shown = match state.shown {
                    HiddenPasswordShown::Hidden => HiddenPasswordShown::Shown,
                    HiddenPasswordShown::Shown => HiddenPasswordShown::Hidden,
                };
                state.edit.set_revealed(state.shown == HiddenPasswordShown::Shown);
            }
            vec![]
        }
        HiddenPasswordEvent::Submitted { attempt } => {
            if state.phase != P::Editing {
                return vec![];
            }
            if state.edit.text.is_empty() {
                state.hint = HiddenPasswordHint::Required;
                return vec![];
            }
            state.phase = P::Verifying;
            state.hint = HiddenPasswordHint::None;
            // Official keeps the form value on a failed verify (`verify-master-password.ts`
            // sets a field error; the input keeps its text). The copy is zeroized when the
            // engine request drops; the secure editor keeps the original for correction.
            vec![HiddenPasswordEffect::VerifyPassword {
                attempt,
                password: Zeroizing::new(state.edit.text.clone()),
            }]
        }
        HiddenPasswordEvent::Answered { ok } => {
            if state.phase != P::Verifying {
                return vec![];
            }
            state.phase = P::Editing;
            if ok {
                state.edit.clear();
                state.shown = HiddenPasswordShown::Hidden;
                state.edit.set_revealed(false);
                state.hint = HiddenPasswordHint::None;
            } else {
                state.hint = HiddenPasswordHint::Incorrect;
            }
            vec![]
        }
        HiddenPasswordEvent::Dismissed | HiddenPasswordEvent::Reset => {
            state.edit.clear();
            state.shown = HiddenPasswordShown::Hidden;
            state.edit.set_revealed(false);
            state.hint = HiddenPasswordHint::None;
            state.phase = P::Editing;
            vec![]
        }
    }
}
