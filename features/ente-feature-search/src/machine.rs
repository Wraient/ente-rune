//! Search dialog and result body types ([`crate::step`]).
//!
//! Official flow at rev `82415edd`: the rail Search button or Ctrl/Cmd+K opens a modal
//! (`web/apps/photos/src/components/SearchBar.tsx:86-110,120-191`); the input's suggestions
//! are debounced 250 ms (`:541-546`) and grouped under category tabs (`:384-481`); choosing
//! a photo suggestion closes the dialog and shows the result grid (`SearchSection.tsx:44-111`,
//! `navigation-state.ts:151-168`); Escape closes the dialog (`SearchBar.tsx:325-330`).
//!
//! The engine contract is `Query::SearchSuggestions` then `Query::SearchResults`
//! (`ente_sync::Query`). Every asynchronous answer carries the attempt it answers; a
//! different attempt (the user typed again, replaced the page, or left) changes nothing.

use ente_sync::{QueryFailure, SearchMatch, SearchResults, SearchSuggestion, SearchSuggestions};

/// Files one result page asks for. The engine caps at `MAX_QUERY_PAGE` and page bytes; the
/// shell pages with the answer's `next_offset`.
pub const RESULTS_PAGE: usize = 200;

/// How long typing settles before a suggestions query runs: official debounces the search
/// worker by 250 ms (`pDebounce(..., 250)`, `SearchBar.tsx:541-546`).
pub const SUGGEST_DELAY_MICROS: u64 = 250_000;

/// Next attempt plus successor; `None` at exhaustion (0 is never minted).
pub(crate) fn mint(next: u64) -> Option<(u64, u64)> {
    Some((next, next.checked_add(1)?))
}

/// The dialog's suggestion phase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogPhase {
    /// Trimmed input is empty: no menu (`menuIsOpen={open && !!inputValue.trim()}`
    /// `SearchBar.tsx:353`).
    Empty,
    /// The input settled; its debounce timer is armed under `attempt` and emits
    /// `SuggestionsDue` when it fires (`SearchBar.tsx:541-546`).
    Waiting { attempt: u64 },
    /// One suggestions query is in flight under `attempt`; a newer attempt supersedes it.
    Loading { attempt: u64 },
    /// Suggestions for the live input. `selected` is the highlighted row; react-select
    /// starts with no focused option, so it is `None` until an arrow key selects one.
    Ready {
        attempt: u64,
        suggestions: Vec<SearchSuggestion>,
        selected: Option<usize>,
    },
    /// The suggestions query failed; Retry sends the live input under a fresh attempt.
    Failed { attempt: u64 },
}

/// Which page a failed result fetch retries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultsRetry {
    First,
    More,
}

/// The result body's page phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultsPhase {
    /// The first page is in flight under `attempt`; `page.files` is empty.
    Loading { attempt: u64 },
    /// The accumulated pages are current; `page.next_offset` says whether more exist.
    Ready { attempt: u64 },
    /// A later page is in flight; `page.files` still holds the pages before it.
    LoadingMore { attempt: u64 },
    /// The last fetch failed; Retry resends the same page under a fresh attempt.
    Failed { attempt: u64, retry: ResultsRetry },
}

/// The search body: the chosen suggestion, its label (the header and the reopened input),
/// the accumulated pages and their phase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Results {
    pub query: SearchMatch,
    pub label: String,
    pub page: SearchResults,
    pub phase: ResultsPhase,
}

/// The whole search flow. The dialog and the result body are one machine because the dialog
/// can reopen over a showing result body (`keepMounted`, `SearchBar.tsx:155`), and a result
/// answer must still land while it is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchState {
    /// Not in search: no dialog and no result body.
    Idle { next_attempt: u64 },
    /// The dialog is open; `results` is the result body behind it when one is showing.
    Composing {
        input: String,
        phase: DialogPhase,
        results: Option<Results>,
        next_attempt: u64,
    },
    /// The dialog is closed and its result grid shows.
    Showing { results: Results, next_attempt: u64 },
}

impl Default for SearchState {
    fn default() -> Self {
        Self::Idle { next_attempt: 1 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchEvent {
    /// Rail Search or Ctrl/Cmd+K while settings are closed (`SearchBar.tsx:98-110`).
    OpenRequested,
    /// The input text changed (typing, paste or clear). The raw text is kept; the trimmed
    /// form decides whether a query runs.
    InputChanged { text: String },
    /// One arrow move in the suggestion list: -1 is Up, +1 is Down. Other values are a
    /// no-op.
    SelectionMoved { delta: i8 },
    /// A suggestion debounce timer fired; only the live `Waiting` attempt proceeds.
    SuggestionsDue { attempt: u64 },
    /// Enter: accept the highlighted suggestion (`SearchBar.tsx:230-266`).
    AcceptRequested,
    /// Escape: close the dialog; a showing result body stays (`SearchBar.tsx:325-330`).
    DismissRequested,
    /// One suggestions answer; `attempt` must be the live one.
    SuggestionsAnswered {
        attempt: u64,
        result: Result<SearchSuggestions, QueryFailure>,
    },
    /// One result-page answer; `attempt` must be the live page attempt.
    ResultsAnswered {
        attempt: u64,
        result: Result<SearchResults, QueryFailure>,
    },
    /// Retry the visible failed surface: the dialog's suggestions while it is open, else
    /// the result page.
    RetryRequested,
    /// The result grid reached its end and the body has a `next_offset`.
    LoadMoreRequested,
    /// Another destination was chosen (or Home): close the dialog and drop the body.
    ExitRequested,
    /// Sign-out: forget everything and restart attempts at 1.
    SessionEnded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchEffect {
    /// The shell arms (or replaces) the one suggestions timer; on fire it sends
    /// `SearchEvent::SuggestionsDue { attempt }`.
    ScheduleSuggestions {
        attempt: u64,
        text: String,
        delay_micros: u64,
    },
    /// Ask the engine for suggestions; the answer echoes `attempt`.
    FetchSuggestions { attempt: u64, text: String },
    /// Ask the engine for one result page; the answer echoes `attempt`.
    FetchResults {
        attempt: u64,
        query: SearchMatch,
        offset: usize,
    },
    /// Put keyboard focus in the dialog's input (`SearchBar.tsx:225-228`).
    FocusInput,
}
