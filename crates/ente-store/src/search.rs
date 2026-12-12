//! Search predicates, suggestion rows and result pages (`docs/design/search.md`).
//!
//! S1 fills the SQLite implementations of [`Store::search_suggestions`] and
//! [`Store::search_files`]; this interface PR ships the types and empty answers so
//! `ente-sync` and `ente-feature-search` compile while S1 and S2 run in parallel.

use crate::{File, Result, Store};

/// Most suggestion rows one query builds. Official has no explicit cap (the list is
/// naturally small: matching albums, labels and one row per camera, `worker.ts:109-136`),
/// but the dialog's state is bounded here so a pathological query cannot allocate without
/// limit.
pub const MAX_SEARCH_SUGGESTIONS: usize = 32;

/// Local calendar components on a file's creation time (official `SearchDateComponents`,
/// `web/packages/new/photos/services/search/types.ts:99-108` at rev `82415edd`). At least
/// one component is present; [`SearchDate::new`] is the only constructor, so an empty
/// predicate cannot be represented. Weekday and hour are deliberately absent: the MVP
/// parses month, year and day only (the design records the parity gap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchDate {
    pub year: Option<u16>,
    /// 1-12.
    pub month: Option<u8>,
    /// 1-31.
    pub day: Option<u8>,
}

impl SearchDate {
    /// A predicate with at least one valid component; out-of-range values are rejected
    /// before they can reach SQL.
    pub fn new(year: Option<u16>, month: Option<u8>, day: Option<u8>) -> Option<Self> {
        if year == Some(0)
            || month.is_some_and(|m| !(1..=12).contains(&m))
            || day.is_some_and(|d| !(1..=31).contains(&d))
        {
            return None;
        }
        if year.is_none() && month.is_none() && day.is_none() {
            return None;
        }
        Some(Self { year, month, day })
    }
}

/// The three kinds official labels in search (`worker.ts:142-146`); unknown kinds are not
/// suggested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileType {
    Image,
    Video,
    LivePhoto,
}

/// What a suggestion matches, without its display label. Official's `SearchSuggestion`
/// carries the same non-ML variants (`types.ts:49-63`); camera make/model, location, city,
/// no-location and sidebar actions are deliberately absent (ledger gaps).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchMatch {
    /// File name or caption, official's start-or-boundary match (`worker.ts:66-79,158-191`).
    Text(String),
    /// An album matched by name; its result set is the album's own view (the design records
    /// why this stands in for the official album page).
    Album { id: i64, name: String },
    /// Local creation-time components (`worker.ts:449-453,491-504`).
    Date(SearchDate),
    /// File kind (`worker.ts:438-440`).
    Kind(FileType),
}

/// One suggestion row: predicate, English label, total matches and up to three previews
/// (official `SearchOption`, `types.ts:65-69`; labels are built in the engine until the UI
/// has localization).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchSuggestion {
    pub matches: SearchMatch,
    pub label: String,
    pub count: u64,
    pub previews: Vec<File>,
}

/// Suggestion rows for one typed query, bounded at [`MAX_SEARCH_SUGGESTIONS`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SearchSuggestions {
    pub suggestions: Vec<SearchSuggestion>,
    /// More rows matched than the cap.
    pub truncated: bool,
}

/// One result page; `next_offset` follows the engine's paging contract
/// (`docs/design/engine-queries.md`). `total` is the suggestion's full match count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchResults {
    pub files: Vec<File>,
    pub total: u64,
    pub next_offset: Option<usize>,
}

impl Store {
    /// Suggestion rows for `text`; S1 implements the official matcher over the replica.
    ///
    /// Stub: an empty list, so no product path claims matches before S1 lands.
    pub fn search_suggestions(&self, _text: &str) -> Result<SearchSuggestions> {
        Ok(SearchSuggestions::default())
    }

    /// One page of `matches`; S1 implements the SQL (and the local-date conversion) here.
    ///
    /// Stub: an empty page, so no product path claims matches before S1 lands.
    pub fn search_files(&self, _matches: &SearchMatch, _limit: usize, _offset: usize) -> Result<SearchResults> {
        Ok(SearchResults {
            files: Vec::new(),
            total: 0,
            next_offset: None,
        })
    }
}
