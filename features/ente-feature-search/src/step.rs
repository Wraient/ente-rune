//! Pure transitions for the search flow: every state × event pair is named; unhandled
//! pairs change nothing. An answer for an attempt the state no longer holds is unhandled
//! by construction (the live attempt is compared before any mutation).

use ente_sync::{MAX_SEARCH_TEXT_BYTES, QueryFailure, SearchMatch, SearchResults};

use crate::machine::{
    DialogPhase, MAX_SEARCH_RESULTS, Results, ResultsPhase, SUGGEST_DELAY_MICROS, SearchEffect, SearchEvent,
    SearchState, mint,
};

/// Caps a pasted query at [`MAX_SEARCH_TEXT_BYTES`] on a UTF-8 boundary, matching the engine's
/// admission bound. The prefix is copied into a new allocation so an oversized paste's buffer
/// is released with the event.
fn cap_text(text: String) -> String {
    if text.len() <= MAX_SEARCH_TEXT_BYTES {
        return text;
    }
    let mut end = MAX_SEARCH_TEXT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn idle(next_attempt: u64) -> SearchState {
    SearchState::Idle { next_attempt }
}

fn composing(input: String, phase: DialogPhase, results: Option<Results>, next_attempt: u64) -> SearchState {
    SearchState::Composing {
        input,
        phase,
        results,
        next_attempt,
    }
}

fn showing(results: Results, next_attempt: u64) -> SearchState {
    SearchState::Showing { results, next_attempt }
}

/// The `Showing` transition for one accepted suggestion row (Enter on the highlight, or a
/// click on that row), or `None` when there is no row to accept or attempts are exhausted.
fn accept_transition(
    accepted: Option<(SearchMatch, String, u64)>,
    next_attempt: u64,
) -> Option<(SearchState, Vec<SearchEffect>)> {
    let (query, label, total) = accepted?;
    let (attempt, after) = mint(next_attempt)?;
    let effect = SearchEffect::FetchResults {
        attempt,
        query: query.clone(),
        offset: 0,
    };
    Some((
        showing(
            Results {
                query,
                label,
                page: SearchResults {
                    files: Vec::new(),
                    total,
                    next_offset: None,
                },
                phase: ResultsPhase::Loading { attempt },
            },
            after,
        ),
        vec![effect],
    ))
}

/// Applies one result-page answer to the live `Results`, if it answers the live page.
fn apply_results(results: &mut Results, attempt: u64, result: Result<SearchResults, QueryFailure>) {
    match results.phase {
        ResultsPhase::Loading { attempt: live } => {
            if live != attempt {
                return;
            }
            match result {
                Ok(page) => {
                    let over = page.files.len() >= MAX_SEARCH_RESULTS;
                    results.page = SearchResults {
                        files: page.files.into_iter().take(MAX_SEARCH_RESULTS).collect(),
                        total: page.total,
                        next_offset: if over { None } else { page.next_offset },
                    };
                    results.phase = ResultsPhase::Ready { attempt };
                }
                Err(_) => {
                    results.phase = ResultsPhase::Failed { attempt };
                }
            }
        }
        ResultsPhase::LoadingMore { attempt: live } => {
            if live != attempt {
                return;
            }
            match result {
                Ok(page) => {
                    for file in page.files {
                        if results.page.files.len() >= MAX_SEARCH_RESULTS {
                            break;
                        }
                        // A sync committed between pages can shift OFFSET and repeat a file.
                        if results.page.files.iter().any(|f| f.id == file.id) {
                            continue;
                        }
                        results.page.files.push(file);
                    }
                    let full = results.page.files.len() >= MAX_SEARCH_RESULTS;
                    results.page.total = page.total;
                    results.page.next_offset = if full { None } else { page.next_offset };
                    results.phase = ResultsPhase::Ready { attempt };
                }
                Err(_) => {
                    results.phase = ResultsPhase::Failed { attempt };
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
                *state = composing(String::new(), DialogPhase::Empty, None, next_attempt);
                vec![SearchEffect::FocusInput]
            }
            E::InputChanged { .. }
            | E::SelectionMoved { .. }
            | E::AcceptRequested
            | E::SuggestionHovered { .. }
            | E::SuggestionActivated { .. }
            | E::DismissRequested
            | E::SuggestionsAnswered { .. }
            | E::ResultsAnswered { .. }
            | E::RetryRequested
            | E::LoadMoreRequested
            | E::RefreshRequested
            | E::ExitRequested => {
                *state = idle(next_attempt);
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
                *state = composing(input, phase, results, next_attempt);
                vec![SearchEffect::FocusInput]
            }
            E::InputChanged { text } => {
                let text = cap_text(text);
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    *state = composing(text, DialogPhase::Empty, results, next_attempt);
                    vec![]
                } else if let Some((attempt, after)) = mint(next_attempt) {
                    let query = trimmed.to_owned();
                    *state = composing(text, DialogPhase::Searching { attempt }, results, after);
                    vec![SearchEffect::ScheduleSuggestions {
                        attempt,
                        text: query,
                        delay_micros: SUGGEST_DELAY_MICROS,
                    }]
                } else {
                    *state = composing(input, phase, results, next_attempt);
                    vec![]
                }
            }
            E::SelectionMoved { delta } => {
                phase = match phase {
                    DialogPhase::Ready {
                        attempt,
                        suggestions,
                        selected,
                        truncated,
                    } => {
                        let selected = if !matches!(delta, -1 | 1) || suggestions.is_empty() {
                            selected
                        } else {
                            let len = suggestions.len();
                            match selected {
                                // react-select wraps at both ends and focuses the first on
                                // Down / the last on Up from no focus (`focusOption`).
                                None if delta > 0 => Some(0),
                                None => Some(len - 1),
                                Some(i) if delta > 0 => Some((i + 1) % len),
                                Some(0) => Some(len - 1),
                                Some(i) => Some(i - 1),
                            }
                        };
                        DialogPhase::Ready {
                            attempt,
                            suggestions,
                            selected,
                            truncated,
                        }
                    }
                    DialogPhase::Empty => DialogPhase::Empty,
                    DialogPhase::Searching { attempt } => DialogPhase::Searching { attempt },
                    DialogPhase::Failed { attempt } => DialogPhase::Failed { attempt },
                };
                *state = composing(input, phase, results, next_attempt);
                vec![]
            }
            E::AcceptRequested => {
                let accepted = match &phase {
                    DialogPhase::Ready {
                        suggestions, selected, ..
                    } => selected
                        .and_then(|i| suggestions.get(i))
                        .map(|s| (s.matches.clone(), s.label.clone(), s.count)),
                    DialogPhase::Empty | DialogPhase::Searching { .. } | DialogPhase::Failed { .. } => None,
                };
                match accept_transition(accepted, next_attempt) {
                    Some((next, effects)) => {
                        *state = next;
                        effects
                    }
                    None => {
                        *state = composing(input, phase, results, next_attempt);
                        vec![]
                    }
                }
            }
            E::SuggestionHovered { index } => {
                if let DialogPhase::Ready {
                    suggestions, selected, ..
                } = &mut phase
                    && index < suggestions.len()
                {
                    *selected = Some(index);
                }
                *state = composing(input, phase, results, next_attempt);
                vec![]
            }
            E::SuggestionActivated { index } => {
                let accepted = match &phase {
                    DialogPhase::Ready { suggestions, .. } => suggestions
                        .get(index)
                        .map(|s| (s.matches.clone(), s.label.clone(), s.count)),
                    DialogPhase::Empty | DialogPhase::Searching { .. } | DialogPhase::Failed { .. } => None,
                };
                match accept_transition(accepted, next_attempt) {
                    Some((next, effects)) => {
                        *state = next;
                        effects
                    }
                    None => {
                        *state = composing(input, phase, results, next_attempt);
                        vec![]
                    }
                }
            }
            E::DismissRequested => {
                *state = match results {
                    Some(results) => showing(results, next_attempt),
                    None => idle(next_attempt),
                };
                vec![]
            }
            E::SuggestionsAnswered { attempt, result } => {
                if matches!(&phase, DialogPhase::Searching { attempt: live } if *live == attempt) {
                    match result {
                        Ok(page) => {
                            phase = DialogPhase::Ready {
                                attempt,
                                suggestions: page.suggestions,
                                selected: None,
                                truncated: page.truncated,
                            };
                        }
                        Err(_) => {
                            phase = DialogPhase::Failed { attempt };
                        }
                    }
                }
                *state = composing(input, phase, results, next_attempt);
                vec![]
            }
            // A page can still land while the dialog is open over a showing body.
            E::ResultsAnswered { attempt, result } => {
                let mut results = results;
                if let Some(results) = results.as_mut() {
                    apply_results(results, attempt, result);
                }
                *state = composing(input, phase, results, next_attempt);
                vec![]
            }
            // The dialog is the visible surface while open, so Retry belongs to its
            // suggestions; a failed result body retries after the dialog closes.
            E::RetryRequested => match phase {
                DialogPhase::Failed { attempt: failed } => {
                    let trimmed = input.trim().to_owned();
                    if trimmed.is_empty() {
                        *state = composing(input, DialogPhase::Empty, results, next_attempt);
                        vec![]
                    } else if let Some((attempt, after)) = mint(next_attempt) {
                        *state = composing(input, DialogPhase::Searching { attempt }, results, after);
                        vec![SearchEffect::ScheduleSuggestions {
                            attempt,
                            text: trimmed,
                            delay_micros: SUGGEST_DELAY_MICROS,
                        }]
                    } else {
                        *state = composing(input, DialogPhase::Failed { attempt: failed }, results, next_attempt);
                        vec![]
                    }
                }
                DialogPhase::Empty | DialogPhase::Searching { .. } | DialogPhase::Ready { .. } => {
                    *state = composing(input, phase, results, next_attempt);
                    vec![]
                }
            },
            E::LoadMoreRequested => {
                *state = composing(input, phase, results, next_attempt);
                vec![]
            }
            E::RefreshRequested => {
                let Some(mut results) = results else {
                    *state = composing(input, phase, None, next_attempt);
                    return vec![];
                };
                let Some((attempt, after)) = mint(next_attempt) else {
                    *state = composing(input, phase, Some(results), next_attempt);
                    return vec![];
                };
                results.page.files.clear();
                results.page.next_offset = None;
                results.phase = ResultsPhase::Loading { attempt };
                let query = results.query.clone();
                *state = composing(input, phase, Some(results), after);
                vec![SearchEffect::FetchResults {
                    attempt,
                    query,
                    offset: 0,
                }]
            }
            E::ExitRequested => {
                *state = idle(next_attempt);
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
            // input re-runs suggestions on focus (`SearchBar.tsx:315-323`). The restored text
            // is capped at the engine's bound like any typed paste (#206), or a long album
            // name would schedule a query admission refuses as TooLarge.
            E::OpenRequested => {
                let input = cap_text(results.label.clone());
                let trimmed = input.trim().to_owned();
                if trimmed.is_empty() {
                    *state = composing(input, DialogPhase::Empty, Some(results), next_attempt);
                    vec![SearchEffect::FocusInput]
                } else if let Some((attempt, after)) = mint(next_attempt) {
                    *state = composing(input, DialogPhase::Searching { attempt }, Some(results), after);
                    vec![
                        SearchEffect::FocusInput,
                        SearchEffect::ScheduleSuggestions {
                            attempt,
                            text: trimmed,
                            delay_micros: SUGGEST_DELAY_MICROS,
                        },
                    ]
                } else {
                    *state = showing(results, next_attempt);
                    vec![]
                }
            }
            E::InputChanged { .. }
            | E::SelectionMoved { .. }
            | E::AcceptRequested
            | E::SuggestionHovered { .. }
            | E::SuggestionActivated { .. }
            | E::DismissRequested
            | E::SuggestionsAnswered { .. } => {
                *state = showing(results, next_attempt);
                vec![]
            }
            E::ResultsAnswered { attempt, result } => {
                apply_results(&mut results, attempt, result);
                *state = showing(results, next_attempt);
                vec![]
            }
            E::RetryRequested => {
                if !matches!(results.phase, ResultsPhase::Failed { .. }) {
                    *state = showing(results, next_attempt);
                    return vec![];
                }
                let Some((attempt, after)) = mint(next_attempt) else {
                    *state = showing(results, next_attempt);
                    return vec![];
                };
                results.page.files.clear();
                results.page.next_offset = None;
                results.phase = ResultsPhase::Loading { attempt };
                let query = results.query.clone();
                *state = showing(results, after);
                vec![SearchEffect::FetchResults {
                    attempt,
                    query,
                    offset: 0,
                }]
            }
            E::LoadMoreRequested => {
                if let ResultsPhase::Ready { .. } = results.phase
                    && results.page.files.len() < MAX_SEARCH_RESULTS
                    && let Some(offset) = results.page.next_offset
                    && let Some((attempt, after)) = mint(next_attempt)
                {
                    let query = results.query.clone();
                    results.phase = ResultsPhase::LoadingMore { attempt };
                    *state = showing(results, after);
                    vec![SearchEffect::FetchResults { attempt, query, offset }]
                } else {
                    *state = showing(results, next_attempt);
                    vec![]
                }
            }
            E::RefreshRequested => {
                let Some((attempt, after)) = mint(next_attempt) else {
                    *state = showing(results, next_attempt);
                    return vec![];
                };
                results.page.files.clear();
                results.page.next_offset = None;
                results.phase = ResultsPhase::Loading { attempt };
                let query = results.query.clone();
                *state = showing(results, after);
                vec![SearchEffect::FetchResults {
                    attempt,
                    query,
                    offset: 0,
                }]
            }
            E::ExitRequested => {
                *state = idle(next_attempt);
                vec![]
            }
            E::SessionEnded => {
                *state = S::default();
                vec![]
            }
        },
    }
}
