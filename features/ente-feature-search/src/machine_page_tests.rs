//! Result-page transitions: paging, the retention cap, retry and sync refresh.

use ente_store::File;
use ente_sync::{SearchMatch, SearchResults};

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
