//! Search dialog and result body types ([`crate::step`]). Official at rev `82415edd`: rail
//! Search or Ctrl/Cmd+K opens a 621 pt modal (`SearchBar.tsx:86-110,120-191`); suggestions are
//! debounced 250 ms (`:541-546`, official groups them under tabs — a gap here); a photo
//! suggestion closes the dialog and shows the result grid (`sections/search/SearchSection.tsx:44-111`,
//! `navigation-state.ts:151-168`); Escape closes the dialog (`SearchBar.tsx:325-330`).
//!
//! Every asynchronous answer carries the attempt it answers; a different attempt (the user
//! typed again, replaced the page, or left) changes nothing.

use ente_sync::{QueryFailure, SearchMatch, SearchResults, SearchSuggestion, SearchSuggestions};

/// Files one result page asks for. The engine caps at `MAX_QUERY_PAGE` and page bytes; the
/// shell pages with the answer's `next_offset`.
pub const RESULTS_PAGE: usize = 200;

/// Most result entries the grid retains. A broad query stops paging here (the header still
/// knows `total`); keeping every matching file unbounded would defeat the per-page bound.
pub const MAX_SEARCH_RESULTS: usize = 10_000;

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
    /// The input settled; the 250 ms debounce is armed, or the suggestions query is in
    /// flight under `attempt`. The answer echoes `attempt`.
    Searching { attempt: u64 },
    /// Suggestions for the live input. `selected` is the highlighted row; react-select
    /// starts with no focused option, so it is `None` until an arrow key selects one.
    /// `truncated` is the engine's cap flag, so the view can say more rows exist.
    Ready {
        attempt: u64,
        suggestions: Vec<SearchSuggestion>,
        selected: Option<usize>,
        truncated: bool,
    },
    /// The suggestions query failed; Retry sends the live input under a fresh attempt.
    Failed { attempt: u64 },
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
    /// The last fetch failed; Retry reloads page one under a fresh attempt.
    Failed { attempt: u64 },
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
    /// The input text changed (typing, paste or clear). The text is capped at
    /// `MAX_SEARCH_TEXT_BYTES` on a UTF-8 boundary; the trimmed form decides whether a query
    /// runs.
    InputChanged { text: String },
    /// One arrow move in the suggestion list: -1 is Up, +1 is Down. Other values are a
    /// no-op.
    SelectionMoved { delta: i8 },
    /// Enter: accept the highlighted suggestion (`SearchBar.tsx:230-266`).
    AcceptRequested,
    /// Mouse hover over one suggestion row: highlight that row. Official rows are
    /// hover-driven through react-select's `focusedOption`, the same state the arrow
    /// keys move (`SearchBar.tsx:763-766` delegates to react-select's `Option`), so
    /// hover, arrows and Enter share one highlight. An index outside the live rows
    /// changes nothing.
    SuggestionHovered { index: usize },
    /// Mouse click on one suggestion row: accept that row directly, whatever the
    /// keyboard highlight holds (react-select `onChange` on click,
    /// `SearchBar.tsx:230-266,345`). An index outside the live rows, or a phase other
    /// than `Ready` (the rows were replaced), changes nothing.
    SuggestionActivated { index: usize },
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
    /// A replica sync committed while a result grid shows: reload page one so a shifted
    /// offset never skips or repeats a file.
    RefreshRequested,
    /// Another destination was chosen (or Home): close the dialog and drop the body.
    ExitRequested,
    /// Sign-out: forget everything and restart attempts at 1.
    SessionEnded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchEffect {
    /// The shell arms (or replaces) its one suggestions timer, sends the query when it
    /// fires, and answers with the same `attempt`.
    ScheduleSuggestions {
        attempt: u64,
        text: String,
        delay_micros: u64,
    },
    /// Ask the engine for one result page; the answer echoes `attempt`.
    FetchResults {
        attempt: u64,
        query: SearchMatch,
        offset: usize,
    },
    /// Put keyboard focus in the dialog's input (`SearchBar.tsx:225-228`).
    FocusInput,
}
