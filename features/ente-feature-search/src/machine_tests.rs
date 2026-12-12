//! Transition pins for the search flow; ignored stubs name the slices that land the engine
//! matcher (S1), the screen (S2) and the shell wiring plus agent journey (S3).

use ente_store::File;
use ente_sync::{
    FileType, MAX_SEARCH_TEXT_BYTES, QueryFailure, SearchMatch, SearchResults, SearchSuggestion, SearchSuggestions,
};

use crate::machine::{DialogPhase, MAX_SEARCH_RESULTS, Results, ResultsPhase, SearchEffect, SearchEvent, SearchState};
use crate::step::step_search;

fn file(id: i64) -> File {
    File {
        id,
        owner_id: 0,
        title: format!("{id}.jpg"),
        creation_time: id,
        kind: "image".into(),
        width: None,
        height: None,
        visibility: "visible".into(),
    }
}

fn page(ids: &[i64], total: u64, next_offset: Option<usize>) -> SearchResults {
    SearchResults {
        files: ids.iter().copied().map(file).collect(),
        total,
        next_offset,
    }
}

fn suggestion(matches: SearchMatch, label: &str, count: u64) -> SearchSuggestion {
    SearchSuggestion {
        matches,
        label: label.into(),
        count,
        previews: Vec::new(),
    }
}

fn suggestions(items: Vec<SearchSuggestion>) -> SearchSuggestions {
    SearchSuggestions {
        suggestions: items,
        truncated: false,
    }
}

fn text(label: &str) -> SearchMatch {
    SearchMatch::Text(label.into())
}

fn make_results(query: SearchMatch, label: &str, page: SearchResults, phase: ResultsPhase) -> Results {
    Results {
        query,
        label: label.into(),
        page,
        phase,
    }
}

fn ids(state: &SearchState) -> Vec<i64> {
    let SearchState::Showing { results, .. } = state else {
        panic!("not showing: {state:?}");
    };
    results.page.files.iter().map(|f| f.id).collect()
}

#[test]
fn open_from_idle_focuses_an_empty_dialog() {
    let mut s = SearchState::default();
    let fx = step_search(&mut s, SearchEvent::OpenRequested);
    assert_eq!(fx, vec![SearchEffect::FocusInput]);
    assert_eq!(
        s,
        SearchState::Composing {
            input: String::new(),
            phase: DialogPhase::Empty,
            results: None,
            next_attempt: 1,
        }
    );
}

#[test]
fn typing_reschedules_and_drops_the_stale_answer() {
    let mut s = SearchState::Composing {
        input: String::new(),
        phase: DialogPhase::Empty,
        results: None,
        next_attempt: 1,
    };
    let fx = step_search(&mut s, SearchEvent::InputChanged { text: "be".into() });
    assert_eq!(
        fx,
        vec![SearchEffect::ScheduleSuggestions {
            attempt: 1,
            text: "be".into(),
            delay_micros: 250_000,
        }]
    );
    assert!(matches!(
        s,
        SearchState::Composing {
            phase: DialogPhase::Searching { attempt: 1 },
            ..
        }
    ));
    let fx = step_search(&mut s, SearchEvent::InputChanged { text: "bea".into() });
    assert_eq!(
        fx,
        vec![SearchEffect::ScheduleSuggestions {
            attempt: 2,
            text: "bea".into(),
            delay_micros: 250_000,
        }]
    );
    let before = s.clone();
    let fx = step_search(
        &mut s,
        SearchEvent::SuggestionsAnswered {
            attempt: 1,
            result: Ok(suggestions(vec![suggestion(text("be"), "be", 9)])),
        },
    );
    assert!(fx.is_empty());
    assert_eq!(s, before, "the answer for the abandoned text changes nothing");
    let fx = step_search(
        &mut s,
        SearchEvent::SuggestionsAnswered {
            attempt: 2,
            result: Ok(suggestions(vec![suggestion(text("bea"), "bea", 3)])),
        },
    );
    assert!(fx.is_empty());
    let SearchState::Composing { phase, .. } = &s else {
        panic!("expected composing: {s:?}");
    };
    assert!(matches!(
        phase,
        DialogPhase::Ready {
            attempt: 2,
            selected: None,
            ..
        }
    ));
}

#[test]
fn empty_input_clears_to_empty_without_a_query() {
    let mut s = SearchState::Composing {
        input: "beach".into(),
        phase: DialogPhase::Ready {
            attempt: 1,
            suggestions: vec![suggestion(text("beach"), "beach", 1)],
            selected: Some(0),
            truncated: false,
        },
        results: None,
        next_attempt: 2,
    };
    let fx = step_search(&mut s, SearchEvent::InputChanged { text: "   ".into() });
    assert!(fx.is_empty());
    assert_eq!(
        s,
        SearchState::Composing {
            input: "   ".into(),
            phase: DialogPhase::Empty,
            results: None,
            next_attempt: 2,
        }
    );
}

#[test]
fn arrows_wrap_at_both_ends() {
    let mut s = SearchState::Composing {
        input: "x".into(),
        phase: DialogPhase::Ready {
            attempt: 1,
            suggestions: vec![suggestion(text("x"), "x", 2), suggestion(text("xy"), "xy", 1)],
            selected: None,
            truncated: false,
        },
        results: None,
        next_attempt: 2,
    };
    let selected = |s: &SearchState| {
        let SearchState::Composing {
            phase: DialogPhase::Ready { selected, .. },
            ..
        } = s
        else {
            panic!("expected ready: {s:?}");
        };
        *selected
    };
    assert_eq!(step_search(&mut s, SearchEvent::SelectionMoved { delta: -1 }), vec![]);
    assert_eq!(selected(&s), Some(1), "Up from no focus selects the last row");
    assert_eq!(step_search(&mut s, SearchEvent::SelectionMoved { delta: -1 }), vec![]);
    assert_eq!(selected(&s), Some(0));
    assert_eq!(step_search(&mut s, SearchEvent::SelectionMoved { delta: -1 }), vec![]);
    assert_eq!(selected(&s), Some(1), "Up wraps from the first to the last");
    assert_eq!(step_search(&mut s, SearchEvent::SelectionMoved { delta: 1 }), vec![]);
    assert_eq!(selected(&s), Some(0), "Down wraps from the last to the first");
}

#[test]
fn enter_accepts_only_a_highlighted_row() {
    let mut s = SearchState::Composing {
        input: "x".into(),
        phase: DialogPhase::Ready {
            attempt: 1,
            suggestions: vec![suggestion(text("x"), "x", 3)],
            selected: None,
            truncated: false,
        },
        results: None,
        next_attempt: 2,
    };
    assert!(step_search(&mut s, SearchEvent::AcceptRequested).is_empty());
    assert!(matches!(s, SearchState::Composing { .. }));
    step_search(&mut s, SearchEvent::SelectionMoved { delta: 1 });
    let fx = step_search(&mut s, SearchEvent::AcceptRequested);
    assert_eq!(
        fx,
        vec![SearchEffect::FetchResults {
            attempt: 2,
            query: text("x"),
            offset: 0,
        }]
    );
    assert_eq!(
        s,
        SearchState::Showing {
            results: make_results(
                text("x"),
                "x",
                SearchResults {
                    files: Vec::new(),
                    total: 3,
                    next_offset: None,
                },
                ResultsPhase::Loading { attempt: 2 },
            ),
            next_attempt: 3,
        }
    );
}

#[test]
fn dismiss_closes_the_dialog_and_keeps_the_body() {
    let body = make_results(text("x"), "x", page(&[7], 1, None), ResultsPhase::Ready { attempt: 1 });
    let mut s = SearchState::Composing {
        input: "x".into(),
        phase: DialogPhase::Empty,
        results: Some(body.clone()),
        next_attempt: 2,
    };
    assert!(step_search(&mut s, SearchEvent::DismissRequested).is_empty());
    assert_eq!(
        s,
        SearchState::Showing {
            results: body,
            next_attempt: 2,
        }
    );
    let mut idle = SearchState::Composing {
        input: String::new(),
        phase: DialogPhase::Empty,
        results: None,
        next_attempt: 3,
    };
    assert!(step_search(&mut idle, SearchEvent::DismissRequested).is_empty());
    assert_eq!(idle, SearchState::Idle { next_attempt: 3 });
}

#[test]
fn first_page_answer_fills_the_grid_and_stale_pages_are_dropped() {
    let mut s = SearchState::Showing {
        results: make_results(text("x"), "x", page(&[], 0, None), ResultsPhase::Loading { attempt: 1 }),
        next_attempt: 2,
    };
    let before = s.clone();
    assert!(
        step_search(
            &mut s,
            SearchEvent::ResultsAnswered {
                attempt: 9,
                result: Ok(page(&[99], 1, None)),
            },
        )
        .is_empty()
    );
    assert_eq!(s, before);
    assert!(
        step_search(
            &mut s,
            SearchEvent::ResultsAnswered {
                attempt: 1,
                result: Ok(page(&[1, 2], 3, Some(2))),
            },
        )
        .is_empty()
    );
    assert_eq!(ids(&s), vec![1, 2]);
    let fx = step_search(&mut s, SearchEvent::LoadMoreRequested);
    assert_eq!(
        fx,
        vec![SearchEffect::FetchResults {
            attempt: 2,
            query: text("x"),
            offset: 2,
        }]
    );
    assert!(
        step_search(
            &mut s,
            SearchEvent::ResultsAnswered {
                attempt: 1,
                result: Ok(page(&[8], 3, None)),
            },
        )
        .is_empty()
    );
    assert_eq!(ids(&s), vec![1, 2], "the first page's late answer changes nothing");
    assert!(
        step_search(
            &mut s,
            SearchEvent::ResultsAnswered {
                attempt: 2,
                result: Ok(page(&[3], 3, None)),
            },
        )
        .is_empty()
    );
    assert_eq!(ids(&s), vec![1, 2, 3]);
    let SearchState::Showing { results, .. } = &s else {
        panic!("expected showing: {s:?}");
    };
    assert_eq!(results.page.total, 3);
    assert_eq!(results.page.next_offset, None);
    assert!(matches!(results.phase, ResultsPhase::Ready { attempt: 2 }));
}

#[test]
fn retry_reloads_page_one() {
    let mut failed = SearchState::Showing {
        results: make_results(
            text("x"),
            "x",
            page(&[1], 2, Some(1)),
            ResultsPhase::Failed { attempt: 1 },
        ),
        next_attempt: 2,
    };
    assert_eq!(
        step_search(&mut failed, SearchEvent::RetryRequested),
        vec![SearchEffect::FetchResults {
            attempt: 2,
            query: text("x"),
            offset: 0,
        }]
    );
    let SearchState::Showing { results, .. } = &failed else {
        panic!("expected showing: {failed:?}");
    };
    assert!(matches!(results.phase, ResultsPhase::Loading { attempt: 2 }));
    assert!(results.page.files.is_empty(), "retry starts a fresh page one");
    assert_eq!(results.page.next_offset, None);

    let mut ready = SearchState::Showing {
        results: make_results(text("x"), "x", page(&[1], 1, None), ResultsPhase::Ready { attempt: 1 }),
        next_attempt: 2,
    };
    assert!(step_search(&mut ready, SearchEvent::RetryRequested).is_empty());
}

#[test]
fn leaving_search_drops_dialog_and_body() {
    let body = make_results(text("x"), "x", page(&[1], 1, None), ResultsPhase::Ready { attempt: 1 });
    let mut composing = SearchState::Composing {
        input: "x".into(),
        phase: DialogPhase::Empty,
        results: Some(body.clone()),
        next_attempt: 2,
    };
    assert!(step_search(&mut composing, SearchEvent::ExitRequested).is_empty());
    assert_eq!(composing, SearchState::Idle { next_attempt: 2 });
    let mut showing = SearchState::Showing {
        results: body,
        next_attempt: 3,
    };
    assert!(step_search(&mut showing, SearchEvent::ExitRequested).is_empty());
    assert_eq!(showing, SearchState::Idle { next_attempt: 3 });
}

#[test]
fn session_end_restarts_attempts() {
    let mut s = SearchState::Showing {
        results: make_results(text("x"), "x", page(&[], 0, None), ResultsPhase::Ready { attempt: 1 }),
        next_attempt: 7,
    };
    assert!(step_search(&mut s, SearchEvent::SessionEnded).is_empty());
    assert_eq!(s, SearchState::Idle { next_attempt: 1 });
}

#[test]
fn reopen_over_results_seeds_the_input_and_requeries() {
    let mut s = SearchState::Showing {
        results: make_results(
            SearchMatch::Date(ente_sync::SearchDate::new(Some(2024), None, None).unwrap()),
            "2024",
            page(&[1], 1, None),
            ResultsPhase::Ready { attempt: 1 },
        ),
        next_attempt: 2,
    };
    let fx = step_search(&mut s, SearchEvent::OpenRequested);
    assert_eq!(
        fx,
        vec![
            SearchEffect::FocusInput,
            SearchEffect::ScheduleSuggestions {
                attempt: 2,
                text: "2024".into(),
                delay_micros: 250_000,
            },
        ]
    );
    let SearchState::Composing {
        input, phase, results, ..
    } = &s
    else {
        panic!("expected composing: {s:?}");
    };
    assert_eq!(input, "2024");
    assert!(matches!(phase, DialogPhase::Searching { attempt: 2 }));
    assert!(results.is_some(), "the body stays behind the dialog");

    let mut exhausted = SearchState::Showing {
        results: make_results(text("x"), "x", page(&[], 0, None), ResultsPhase::Ready { attempt: 1 }),
        next_attempt: u64::MAX,
    };
    assert!(step_search(&mut exhausted, SearchEvent::OpenRequested).is_empty());
    assert!(matches!(exhausted, SearchState::Showing { .. }));
}

#[test]
fn suggestion_failure_shows_failed_and_retry_uses_the_live_input() {
    let mut s = SearchState::Composing {
        input: "x".into(),
        phase: DialogPhase::Searching { attempt: 1 },
        results: None,
        next_attempt: 2,
    };
    assert!(
        step_search(
            &mut s,
            SearchEvent::SuggestionsAnswered {
                attempt: 1,
                result: Err(QueryFailure::Store),
            },
        )
        .is_empty()
    );
    assert!(matches!(
        s,
        SearchState::Composing {
            phase: DialogPhase::Failed { attempt: 1 },
            ..
        }
    ));
    assert_eq!(
        step_search(&mut s, SearchEvent::RetryRequested),
        vec![SearchEffect::ScheduleSuggestions {
            attempt: 2,
            text: "x".into(),
            delay_micros: 250_000,
        }]
    );
}

#[test]
fn unhandled_pairs_stay_quiet() {
    let events = || {
        vec![
            SearchEvent::InputChanged { text: "x".into() },
            SearchEvent::SelectionMoved { delta: 1 },
            SearchEvent::AcceptRequested,
            SearchEvent::DismissRequested,
            SearchEvent::SuggestionsAnswered {
                attempt: 1,
                result: Ok(SearchSuggestions::default()),
            },
            SearchEvent::ResultsAnswered {
                attempt: 1,
                result: Ok(SearchResults {
                    files: Vec::new(),
                    total: 0,
                    next_offset: None,
                }),
            },
            SearchEvent::RetryRequested,
            SearchEvent::LoadMoreRequested,
            SearchEvent::RefreshRequested,
            SearchEvent::ExitRequested,
        ]
    };
    let mut idle = SearchState::default();
    for event in events() {
        assert!(step_search(&mut idle, event).is_empty());
        assert_eq!(idle, SearchState::Idle { next_attempt: 1 });
    }
    let mut showing = SearchState::Showing {
        results: make_results(text("x"), "x", page(&[1], 1, None), ResultsPhase::Ready { attempt: 1 }),
        next_attempt: 2,
    };
    for event in [
        SearchEvent::InputChanged { text: "y".into() },
        SearchEvent::SelectionMoved { delta: -1 },
        SearchEvent::AcceptRequested,
        SearchEvent::DismissRequested,
        SearchEvent::SuggestionsAnswered {
            attempt: 1,
            result: Ok(suggestions(Vec::new())),
        },
    ] {
        assert!(step_search(&mut showing, event).is_empty());
    }
    assert!(matches!(showing, SearchState::Showing { .. }));
}

#[test]
fn duration_kind_suggestion_maps_to_the_engine_match() {
    let mut s = SearchState::Composing {
        input: "video".into(),
        phase: DialogPhase::Ready {
            attempt: 1,
            suggestions: vec![suggestion(SearchMatch::Kind(FileType::Video), "Video", 4)],
            selected: Some(0),
            truncated: false,
        },
        results: None,
        next_attempt: 2,
    };
    assert_eq!(
        step_search(&mut s, SearchEvent::AcceptRequested),
        vec![SearchEffect::FetchResults {
            attempt: 2,
            query: SearchMatch::Kind(FileType::Video),
            offset: 0,
        }]
    );
}

#[test]
fn pasted_input_is_capped_before_a_query() {
    let mut s = SearchState::Composing {
        input: String::new(),
        phase: DialogPhase::Empty,
        results: None,
        next_attempt: 1,
    };
    let long = "a".repeat(MAX_SEARCH_TEXT_BYTES + 10);
    let fx = step_search(&mut s, SearchEvent::InputChanged { text: long });
    let [SearchEffect::ScheduleSuggestions { attempt: 1, text, .. }] = fx.as_slice() else {
        panic!("expected one schedule: {fx:?}");
    };
    assert_eq!(text.len(), MAX_SEARCH_TEXT_BYTES);
    let SearchState::Composing { input, .. } = &s else {
        panic!("expected composing: {s:?}");
    };
    assert_eq!(input.len(), MAX_SEARCH_TEXT_BYTES);
}

#[test]
fn loaded_results_stop_at_the_cap() {
    let full: Vec<File> = (0..MAX_SEARCH_RESULTS as i64).map(file).collect();
    let mut s = SearchState::Showing {
        results: make_results(
            text("x"),
            "x",
            SearchResults {
                files: full,
                total: (MAX_SEARCH_RESULTS * 2) as u64,
                next_offset: Some(MAX_SEARCH_RESULTS),
            },
            ResultsPhase::Ready { attempt: 1 },
        ),
        next_attempt: 2,
    };
    assert!(step_search(&mut s, SearchEvent::LoadMoreRequested).is_empty());
}

#[test]
fn a_page_past_the_cap_is_truncated() {
    let nearly: Vec<File> = (0..(MAX_SEARCH_RESULTS - 1) as i64).map(file).collect();
    let mut s = SearchState::Showing {
        results: make_results(
            text("x"),
            "x",
            SearchResults {
                files: nearly,
                total: (MAX_SEARCH_RESULTS * 2) as u64,
                next_offset: Some(MAX_SEARCH_RESULTS - 1),
            },
            ResultsPhase::LoadingMore { attempt: 1 },
        ),
        next_attempt: 2,
    };
    assert!(
        step_search(
            &mut s,
            SearchEvent::ResultsAnswered {
                attempt: 1,
                result: Ok(page(
                    &[
                        MAX_SEARCH_RESULTS as i64,
                        MAX_SEARCH_RESULTS as i64 + 1,
                        MAX_SEARCH_RESULTS as i64 + 2,
                    ],
                    (MAX_SEARCH_RESULTS * 2) as u64,
                    Some(MAX_SEARCH_RESULTS + 2),
                )),
            },
        )
        .is_empty()
    );
    let SearchState::Showing { results, .. } = &s else {
        panic!("expected showing: {s:?}");
    };
    assert_eq!(results.page.files.len(), MAX_SEARCH_RESULTS);
    assert_eq!(results.page.next_offset, None);
}

#[test]
fn an_exact_fit_page_clears_the_continuation() {
    let start = MAX_SEARCH_RESULTS - 200;
    let files: Vec<File> = (0..start as i64).map(file).collect();
    let mut s = SearchState::Showing {
        results: make_results(
            text("x"),
            "x",
            SearchResults {
                files,
                total: (MAX_SEARCH_RESULTS * 2) as u64,
                next_offset: Some(start),
            },
            ResultsPhase::LoadingMore { attempt: 1 },
        ),
        next_attempt: 2,
    };
    let ids: Vec<i64> = (start as i64..MAX_SEARCH_RESULTS as i64).collect();
    assert!(
        step_search(
            &mut s,
            SearchEvent::ResultsAnswered {
                attempt: 1,
                result: Ok(page(&ids, (MAX_SEARCH_RESULTS * 2) as u64, Some(MAX_SEARCH_RESULTS))),
            },
        )
        .is_empty()
    );
    let SearchState::Showing { results, .. } = &s else {
        panic!("expected showing: {s:?}");
    };
    assert_eq!(results.page.files.len(), MAX_SEARCH_RESULTS);
    assert_eq!(results.page.next_offset, None, "an exact fit ends paging");
}

#[test]
fn a_page_that_repeats_a_file_does_not_duplicate_it() {
    let mut s = SearchState::Showing {
        results: make_results(
            text("x"),
            "x",
            SearchResults {
                files: vec![file(1), file(2)],
                total: 3,
                next_offset: Some(2),
            },
            ResultsPhase::LoadingMore { attempt: 1 },
        ),
        next_attempt: 2,
    };
    assert!(
        step_search(
            &mut s,
            SearchEvent::ResultsAnswered {
                attempt: 1,
                result: Ok(page(&[2, 3], 3, None)),
            },
        )
        .is_empty()
    );
    assert_eq!(ids(&s), vec![1, 2, 3], "a shifted offset cannot repeat a file");
}

#[test]
fn a_sync_refresh_reloads_page_one() {
    let mut s = SearchState::Showing {
        results: make_results(
            text("x"),
            "x",
            SearchResults {
                files: vec![file(1), file(2)],
                total: 3,
                next_offset: Some(2),
            },
            ResultsPhase::Ready { attempt: 1 },
        ),
        next_attempt: 2,
    };
    assert_eq!(
        step_search(&mut s, SearchEvent::RefreshRequested),
        vec![SearchEffect::FetchResults {
            attempt: 2,
            query: text("x"),
            offset: 0,
        }]
    );
    let SearchState::Showing { results, .. } = &s else {
        panic!("expected showing: {s:?}");
    };
    assert!(matches!(results.phase, ResultsPhase::Loading { attempt: 2 }));
    assert!(results.page.files.is_empty());
    assert_eq!(results.page.next_offset, None);
}

#[test]
fn a_duplicate_at_the_cap_does_not_discard_a_new_file() {
    let start = MAX_SEARCH_RESULTS - 1;
    let files: Vec<File> = (0..start as i64).map(file).collect();
    let mut s = SearchState::Showing {
        results: make_results(
            text("x"),
            "x",
            SearchResults {
                files,
                total: (MAX_SEARCH_RESULTS * 2) as u64,
                next_offset: Some(start),
            },
            ResultsPhase::LoadingMore { attempt: 1 },
        ),
        next_attempt: 2,
    };
    assert!(
        step_search(
            &mut s,
            SearchEvent::ResultsAnswered {
                attempt: 1,
                result: Ok(page(
                    &[0, MAX_SEARCH_RESULTS as i64],
                    (MAX_SEARCH_RESULTS * 2) as u64,
                    Some(MAX_SEARCH_RESULTS),
                )),
            },
        )
        .is_empty()
    );
    let SearchState::Showing { results, .. } = &s else {
        panic!("expected showing: {s:?}");
    };
    assert_eq!(results.page.files.len(), MAX_SEARCH_RESULTS);
    assert_eq!(
        results.page.files.last().map(|f| f.id),
        Some(MAX_SEARCH_RESULTS as i64),
        "the duplicate is skipped without consuming the last slot"
    );
}

#[test]
fn refresh_under_the_dialog_reloads_the_retained_body() {
    let mut s = SearchState::Composing {
        input: "x".into(),
        phase: DialogPhase::Empty,
        results: Some(make_results(
            text("x"),
            "x",
            SearchResults {
                files: vec![file(1), file(2)],
                total: 3,
                next_offset: Some(2),
            },
            ResultsPhase::Ready { attempt: 1 },
        )),
        next_attempt: 2,
    };
    assert_eq!(
        step_search(&mut s, SearchEvent::RefreshRequested),
        vec![SearchEffect::FetchResults {
            attempt: 2,
            query: text("x"),
            offset: 0,
        }]
    );
    let SearchState::Composing {
        input, phase, results, ..
    } = &s
    else {
        panic!("expected composing: {s:?}");
    };
    assert_eq!(input, "x");
    assert!(matches!(phase, DialogPhase::Empty), "the dialog phase is untouched");
    let results = results.as_ref().expect("body retained");
    assert!(matches!(results.phase, ResultsPhase::Loading { attempt: 2 }));
    assert!(results.page.files.is_empty());

    let mut empty = SearchState::Composing {
        input: "x".into(),
        phase: DialogPhase::Empty,
        results: None,
        next_attempt: 3,
    };
    assert!(step_search(&mut empty, SearchEvent::RefreshRequested).is_empty());
}

#[test]
#[ignore = "S1: store search suggestions and result pages behind replica fixtures"]
fn engine_search_suggestions_and_results() {}

#[test]
#[ignore = "S2: search screen renders suggestions, results, empty and failed states"]
fn search_screen_renders_every_state() {}

#[test]
#[ignore = "S3: the shell drops answers from the previous session generation before they reach the reset machine"]
fn shell_drops_answers_from_the_previous_session() {}

#[test]
#[ignore = "S3: shell shortcut and dialog wiring, then the agent search journey"]
fn shell_wires_search_and_agent_journey() {}
