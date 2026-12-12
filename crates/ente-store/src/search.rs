//! Search predicates, suggestion rows and result pages (`docs/design/search.md`). S1 fills
//! the SQLite implementations; this interface PR ships the types and empty answers so
//! `ente-sync` and `ente-feature-search` compile while S1 and S2 run in parallel.

use crate::{File, Result, Store};

/// Most suggestion rows one query builds; the dialog's state is bounded so a pathological
/// query cannot allocate without limit (official has no cap, `worker.ts:109-136`).
pub const MAX_SEARCH_SUGGESTIONS: usize = 32;

/// Most bytes a caller-supplied search string may carry. The engine refuses a larger query
/// before it clones or executes it, and the dialog caps its input at the same bound.
pub const MAX_SEARCH_TEXT_BYTES: usize = 256;

/// Local calendar components on a file's creation time (official `SearchDateComponents`,
/// `web/packages/new/photos/services/search/types.ts:99-108` at rev `82415edd`); at least one
/// is present. Weekday and hour are absent: the MVP parses month, year and day only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchDate {
    pub year: Option<u16>,
    /// 1-12.
    pub month: Option<u8>,
    /// 1-31.
    pub day: Option<u8>,
}

impl SearchDate {
    /// At least one valid component; out-of-range values are rejected before SQL.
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

/// The three kinds official labels in search (`worker.ts:142-146`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileType {
    Image,
    Video,
    LivePhoto,
}

/// What a suggestion matches, without its display label (official `SearchSuggestion`,
/// `types.ts:49-63`); camera, location and sidebar-action variants are ledger gaps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchMatch {
    /// File name or caption, official's start-or-boundary match (`worker.ts:66-79,158-191`).
    Text(String),
    /// An album matched by name; the result set is that album's files in the uniform
    /// search order (`creation_time DESC, id DESC`, like every search result; no album
    /// page here yet).
    Album { id: i64, name: String },
    /// Local creation-time components (`worker.ts:449-453,491-504`).
    Date(SearchDate),
    /// File kind (`worker.ts:438-440`).
    Kind(FileType),
}

impl SearchMatch {
    /// Bytes this predicate carries from the caller. `Album` counts 0: the id is the
    /// identity and the name is replica display data, so a long album name can never
    /// make its own search refuse at admission and retry forever.
    pub fn text_bytes(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Album { .. } | Self::Date(_) | Self::Kind(_) => 0,
        }
    }
}

/// One suggestion row: predicate, English label, total matches and up to three previews
/// (official `SearchOption`, `types.ts:65-69`; labels move to the UI when it localizes).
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

/// One result page; `next_offset` follows the engine's paging contract. `total` is the
/// suggestion's full match count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchResults {
    pub files: Vec<File>,
    pub total: u64,
    pub next_offset: Option<usize>,
}

impl Store {
    /// Suggestion rows for `text`; S1 implements the matcher. Stub: empty, so no product
    /// path claims matches before S1 lands.
    pub fn search_suggestions(&self, _text: &str) -> Result<SearchSuggestions> {
        Ok(SearchSuggestions::default())
    }

    /// One page of `matches`; S1 implements the SQL and local-date conversion. Stub: empty.
    pub fn search_files(&self, _matches: &SearchMatch, _limit: usize, _offset: usize) -> Result<SearchResults> {
        Ok(SearchResults {
            files: Vec::new(),
            total: 0,
            next_offset: None,
        })
    }
}
