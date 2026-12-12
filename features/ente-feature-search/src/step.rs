//! Pure transitions for the search flow: every state × event pair is named; unhandled
//! pairs change nothing. An answer for an attempt the state no longer holds is unhandled
//! by construction (the live attempt is compared before any mutation).

use ente_sync::{QueryFailure, SearchResults};

use crate::machine::{
    DialogPhase, Results, ResultsPhase, ResultsRetry, SUGGEST_DELAY_MICROS, SearchEffect, SearchEvent, SearchState,
    mint,
};

/// Applies one result-page answer to the live `Results`, if it answers the live page.
fn apply_results(results: &mut Results, attempt: u64, result: Result<SearchResults, QueryFailure>) {
    match results.phase {
        ResultsPhase::Loading { attempt: live } => {
            if live != attempt {
                return;
            }
            match result {
                Ok(page) => {
                    results.page = page;
                    results.phase = ResultsPhase::Ready { attempt };
                }
                Err(_) => {
                    results.phase = ResultsPhase::Failed {
                        attempt,
                        retry: ResultsRetry::First,
                    };
                }
            }
        }
        ResultsPhase::LoadingMore { attempt: live } => {
            if live != attempt {
                return;
            }
            match result {
                Ok(page) => {
                    results.page.files.extend(page.files);
                    results.page.total = page.total;
                    results.page.next_offset = page.next_offset;
                    results.phase = ResultsPhase::Ready { attempt };
                }
                Err(_) => {
                    results.phase = ResultsPhase::Failed {
                        attempt,
                        retry: ResultsRetry::More,
                    };
                }
            }
        }
        ResultsPhase::Ready { .. } | ResultsPhase::Failed { .. } => {}
    }
}

/// Every pair named; unhandled pairs change nothing.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step_search(state: &mut SearchState, event: SearchEvent) -> Vec<SearchEffect> {
    use SearchEvent as E;
    use SearchState as S;

    let old = std::mem::take(state);
    match old {
        S::Idle { next_attempt } => match event {
            E::OpenRequested => {
                *state = S::Composing {
                    input: String::new(),
                    phase: DialogPhase::Empty,
                    results: None,
                    next_attempt,
                };
                vec![SearchEffect::FocusInput]
            }
            E::InputChanged { .. }
            | E::SelectionMoved { .. }
            | E::SuggestionsDue { .. }
            | E::AcceptRequested
            | E::DismissRequested
            | E::SuggestionsAnswered { .. }
            | E::ResultsAnswered { .. }
            | E::RetryRequested
            | E::LoadMoreRequested
            | E::ExitRequested => {
                *state = S::Idle { next_attempt };
                vec![]
            }
            E::SessionEnded => {
                *state = S::default();
                vec![]
            }
        },
        S::Composing {
            input,
            mut phase,
            results,
            next_attempt,
        } => match event {
            // Already open: focus the input again, like a repeated Ctrl/Cmd+K.
            E::OpenRequested => {
                *state = S::Composing {
                    input,
                    phase,
                    results,
                    next_attempt,
                };
                vec![SearchEffect::FocusInput]
            }
            E::InputChanged { text } => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    *state = S::Composing {
                        input: text,
                        phase: DialogPhase::Empty,
                        results,
                        next_attempt,
                    };
                    vec![]
                } else if let Some((attempt, after)) = mint(next_attempt) {
                    let query = trimmed.to_owned();
                    *state = S::Composing {
                        input: text,
                        phase: DialogPhase::Waiting { attempt },
                        results,
                        next_attempt: after,
                    };
                    vec![SearchEffect::ScheduleSuggestions {
                        attempt,
                        text: query,
                        delay_micros: SUGGEST_DELAY_MICROS,
                    }]
                } else {
                    *state = S::Composing {
                        input,
                        phase,
                        results,
                        next_attempt,
                    };
                    vec![]
                }
            }
            E::SuggestionsDue { attempt } => {
                if matches!(&phase, DialogPhase::Waiting { attempt: live } if *live == attempt) {
                    let text = input.trim().to_owned();
                    if text.is_empty() {
                        phase = DialogPhase::Empty;
                        *state = S::Composing {
                            input,
                            phase,
                            results,
                            next_attempt,
                        };
                        vec![]
                    } else {
                        phase = DialogPhase::Loading { attempt };
                        *state = S::Composing {
                            input,
                            phase,
                            results,
                            next_attempt,
                        };
                        vec![SearchEffect::FetchSuggestions { attempt, text }]
                    }
                } else {
                    *state = S::Composing {
                        input,
                        phase,
                        results,
                        next_attempt,
                    };
                    vec![]
                }
            }
            E::SelectionMoved { delta } => {
                phase = match phase {
                    DialogPhase::Ready {
                        attempt,
                        suggestions,
                        selected,
                    } => {
                        let selected = if delta == 0 || suggestions.is_empty() {
                            selected
                        } else {
                            match selected {
                                // react-select focuses the first option from no focus for
                                // either arrow, then clamps at both ends.
                                None => Some(0),
                                Some(i) if delta > 0 => Some((i + 1).min(suggestions.len() - 1)),
                                Some(i) => Some(i.saturating_sub(1)),
                            }
                        };
                        DialogPhase::Ready {
                            attempt,
                            suggestions,
                            selected,
                        }
                    }
                    DialogPhase::Empty => DialogPhase::Empty,
                    DialogPhase::Waiting { attempt } => DialogPhase::Waiting { attempt },
                    DialogPhase::Loading { attempt } => DialogPhase::Loading { attempt },
                    DialogPhase::Failed { attempt } => DialogPhase::Failed { attempt },
                };
                *state = S::Composing {
                    input,
                    phase,
                    results,
                    next_attempt,
                };
                vec![]
            }
            E::AcceptRequested => {
                let accepted = match &phase {
                    DialogPhase::Ready {
                        suggestions, selected, ..
                    } => selected
                        .and_then(|i| suggestions.get(i))
                        .map(|s| (s.matches.clone(), s.label.clone(), s.count)),
                    DialogPhase::Empty
                    | DialogPhase::Waiting { .. }
                    | DialogPhase::Loading { .. }
                    | DialogPhase::Failed { .. } => None,
                };
                if let (Some((query, label, total)), Some((attempt, after))) = (accepted, mint(next_attempt)) {
                    let effect = SearchEffect::FetchResults {
                        attempt,
                        query: query.clone(),
                        offset: 0,
                    };
                    *state = S::Showing {
                        results: Results {
                            query,
                            label,
                            page: SearchResults {
                                files: Vec::new(),
                                total,
                                next_offset: None,
                            },
                            phase: ResultsPhase::Loading { attempt },
                        },
                        next_attempt: after,
                    };
                    vec![effect]
                } else {
                    *state = S::Composing {
                        input,
                        phase,
                        results,
                        next_attempt,
                    };
                    vec![]
                }
            }
            E::DismissRequested => {
                *state = match results {
                    Some(results) => S::Showing { results, next_attempt },
                    None => S::Idle { next_attempt },
                };
                vec![]
            }
            E::SuggestionsAnswered { attempt, result } => {
                if matches!(&phase, DialogPhase::Loading { attempt: live } if *live == attempt) {
                    match result {
                        Ok(page) => {
                            phase = DialogPhase::Ready {
                                attempt,
                                suggestions: page.suggestions,
                                selected: None,
                            };
                        }
                        Err(_) => {
                            phase = DialogPhase::Failed { attempt };
                        }
                    }
                }
                *state = S::Composing {
                    input,
                    phase,
                    results,
                    next_attempt,
                };
                vec![]
            }
            // A page can still land while the dialog is open over a showing body.
            E::ResultsAnswered { attempt, result } => {
                let mut results = results;
                if let Some(results) = results.as_mut() {
                    apply_results(results, attempt, result);
                }
                *state = S::Composing {
                    input,
                    phase,
                    results,
                    next_attempt,
                };
                vec![]
            }
            // The dialog is the visible surface while open, so Retry belongs to its
            // suggestions; a failed result body retries after the dialog closes.
            E::RetryRequested => match phase {
                DialogPhase::Failed { attempt: failed } => {
                    let trimmed = input.trim().to_owned();
                    if trimmed.is_empty() {
                        *state = S::Composing {
                            input,
                            phase: DialogPhase::Empty,
                            results,
                            next_attempt,
                        };
                        vec![]
                    } else if let Some((attempt, after)) = mint(next_attempt) {
                        *state = S::Composing {
                            input,
                            phase: DialogPhase::Loading { attempt },
                            results,
                            next_attempt: after,
                        };
                        vec![SearchEffect::FetchSuggestions { attempt, text: trimmed }]
                    } else {
                        *state = S::Composing {
                            input,
                            phase: DialogPhase::Failed { attempt: failed },
                            results,
                            next_attempt,
                        };
                        vec![]
                    }
                }
                DialogPhase::Empty
                | DialogPhase::Waiting { .. }
                | DialogPhase::Loading { .. }
                | DialogPhase::Ready { .. } => {
                    *state = S::Composing {
                        input,
                        phase,
                        results,
                        next_attempt,
                    };
                    vec![]
                }
            },
            E::LoadMoreRequested => {
                *state = S::Composing {
                    input,
                    phase,
                    results,
                    next_attempt,
                };
                vec![]
            }
            E::ExitRequested => {
                *state = S::Idle { next_attempt };
                vec![]
            }
            E::SessionEnded => {
                *state = S::default();
                vec![]
            }
        },
        S::Showing {
            mut results,
            next_attempt,
        } => match event {
            // Reopen over the result body with its label in the input; official's kept
            // input re-runs suggestions on focus (`SearchBar.tsx:315-323`).
            E::OpenRequested => {
                let input = results.label.clone();
                let trimmed = input.trim().to_owned();
                if trimmed.is_empty() {
                    *state = S::Composing {
                        input,
                        phase: DialogPhase::Empty,
                        results: Some(results),
                        next_attempt,
                    };
                    vec![SearchEffect::FocusInput]
                } else if let Some((attempt, after)) = mint(next_attempt) {
                    *state = S::Composing {
                        input,
                        phase: DialogPhase::Waiting { attempt },
                        results: Some(results),
                        next_attempt: after,
                    };
                    vec![
                        SearchEffect::FocusInput,
                        SearchEffect::ScheduleSuggestions {
                            attempt,
                            text: trimmed,
                            delay_micros: SUGGEST_DELAY_MICROS,
                        },
                    ]
                } else {
                    *state = S::Showing { results, next_attempt };
                    vec![]
                }
            }
            E::InputChanged { .. }
            | E::SelectionMoved { .. }
            | E::SuggestionsDue { .. }
            | E::AcceptRequested
            | E::DismissRequested
            | E::SuggestionsAnswered { .. } => {
                *state = S::Showing { results, next_attempt };
                vec![]
            }
            E::ResultsAnswered { attempt, result } => {
                apply_results(&mut results, attempt, result);
                *state = S::Showing { results, next_attempt };
                vec![]
            }
            E::RetryRequested => {
                let retry = match results.phase {
                    ResultsPhase::Failed { retry, .. } => Some(retry),
                    ResultsPhase::Loading { .. } | ResultsPhase::Ready { .. } | ResultsPhase::LoadingMore { .. } => {
                        None
                    }
                };
                let Some(retry) = retry else {
                    *state = S::Showing { results, next_attempt };
                    return vec![];
                };
                if matches!(retry, ResultsRetry::More) && results.page.next_offset.is_none() {
                    *state = S::Showing { results, next_attempt };
                    return vec![];
                }
                let Some((attempt, after)) = mint(next_attempt) else {
                    *state = S::Showing { results, next_attempt };
                    return vec![];
                };
                let offset = match retry {
                    ResultsRetry::First => 0,
                    ResultsRetry::More => results.page.next_offset.unwrap_or_default(),
                };
                results.phase = match retry {
                    ResultsRetry::First => ResultsPhase::Loading { attempt },
                    ResultsRetry::More => ResultsPhase::LoadingMore { attempt },
                };
                let query = results.query.clone();
                *state = S::Showing {
                    results,
                    next_attempt: after,
                };
                vec![SearchEffect::FetchResults { attempt, query, offset }]
            }
            E::LoadMoreRequested => {
                if let ResultsPhase::Ready { .. } = results.phase
                    && let Some(offset) = results.page.next_offset
                    && let Some((attempt, after)) = mint(next_attempt)
                {
                    let query = results.query.clone();
                    results.phase = ResultsPhase::LoadingMore { attempt };
                    *state = S::Showing {
                        results,
                        next_attempt: after,
                    };
                    vec![SearchEffect::FetchResults { attempt, query, offset }]
                } else {
                    *state = S::Showing { results, next_attempt };
                    vec![]
                }
            }
            E::ExitRequested => {
                *state = S::Idle { next_attempt };
                vec![]
            }
            E::SessionEnded => {
                *state = S::default();
                vec![]
            }
        },
    }
}
