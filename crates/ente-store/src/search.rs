//! Search predicates, suggestion rows and result pages (`docs/design/search.md`). S1 fills
//! the SQLite matcher; `ente-sync` supplies the date parser's rows (`dates` below) because
//! the parser lives with the engine query (`crates/ente-sync/src/search.rs`).
//!
//! Matching follows official `web/packages/new/photos/services/search/worker.ts` at rev
//! `82415edd`: case-insensitive text at a start or word boundary (`worker.ts:66-79`),
//! an exact numeric file id (`worker.ts:164-167`), file kinds (`worker.ts:438-440`),
//! collections by name (`worker.ts:138-148`) and local date components
//! (`worker.ts:491-504`). Exclusion follows the design's Matching contract: trashed,
//! skipped and hidden files never match, archived files and albums do.

use crate::queries::{FILE_COLUMNS, file_row, sql_int};
use crate::{File, Result, Store};
use jiff::{Timestamp, tz::TimeZone};
use rusqlite::params_from_iter;
use rusqlite::types::Value;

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

/// Files search may return: not trashed or skipped, not a member of any hidden
/// collection (`reducer.ts:598-606` via `services/search/index.ts:47-52`), not itself
/// hidden, and a member of at least one non-skipped collection. Archived files and
/// archived-album members stay searchable (only hidden is removed from the index).
pub(crate) const SEARCHABLE_FILE: &str = "f.visibility<>'hidden'
    AND NOT EXISTS (SELECT 1 FROM trash t WHERE t.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM memberships h JOIN collections hc ON hc.id=h.collection_id
     WHERE h.file_id=f.id AND (hc.visibility='hidden' OR hc.kind='defaultHidden'))
    AND EXISTS (SELECT 1 FROM memberships m JOIN collections c ON c.id=m.collection_id
     WHERE m.file_id=f.id
     AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id))";

/// Official's boundary class `[\s.,!?"'_-]` (`worker.ts:66-79`): a match may start at
/// the beginning of the text or right after one of these characters.
const BOUNDARY_CHARS: &[char] = &[
    ' ', '\t', '\n', '\u{b}', '\u{c}', '\r',
    // The rest of JS `\s`: NBSP, ogham and en/em spaces, line/paragraph separators,
    // narrow NBSP, medium mathematical space, ideographic space and the BOM.
    '\u{a0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}',
    '\u{feff}', '.', ',', '!', '?', '"', '\'', '_', '-',
];

/// Whether `needle` (already lowercased) occurs in `haystack` (already lowercased) at
/// a start or boundary position: the Rust twin of official's boundary regex, used for
/// the short fixed labels (kinds, holidays) whose text is not stored in SQL.
fn boundary_contains(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(found) = haystack[from..].find(needle) {
        let at = from + found;
        if at == 0 {
            return true;
        }
        let Some(before) = haystack[..at].chars().next_back() else {
            return false;
        };
        if BOUNDARY_CHARS.contains(&before) {
            return true;
        }
        from = at + haystack[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Escapes a literal query for `LIKE ... ESCAPE '\'` so `%`, `_` and `\` in user text
/// match themselves (official interpolates the query into a RegExp, `worker.ts:71`;
/// a literal reading is the sane one for a typed filename fragment).
fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// SQL fragment (plus its pattern parameters, appended in order) for "`column` contains
/// the escaped query at a start or boundary". `ente_fold` folds both sides with Rust's
/// Unicode `to_lowercase` (registered in `Store::from_connection`), matching official's
/// case-insensitive regex (`worker.ts:66-79`); SQLite `lower()` would fold ASCII only.
fn boundary_sql(column: &str, escaped: &str, patterns: &mut Vec<Value>) -> String {
    let mut clauses = vec![format!("ente_fold({column}) LIKE ? ESCAPE '\\'")];
    patterns.push(Value::Text(format!("{escaped}%")));
    for c in BOUNDARY_CHARS {
        clauses.push(format!("ente_fold({column}) LIKE ? ESCAPE '\\'"));
        let boundary = if *c == '_' { "\\_".to_string() } else { c.to_string() };
        patterns.push(Value::Text(format!("%{boundary}{escaped}%")));
    }
    format!("({})", clauses.join(" OR "))
}

/// Cuts `text` to at most `max` bytes on a char boundary (the query caps in `ente-sync`
/// apply the same rule to titles; a stored suggestion label obeys it too).
fn cap_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// File kinds in official suggestion order with their English labels
/// (`services/search/index.ts:142-146`) and the stored `files.kind` names
/// (`vendor/ente/photos/src/files.rs:50-59` maps live photos to `livephoto`).
const KIND_ROWS: &[(FileType, &str, &str)] = &[
    (FileType::Image, "Image", "image"),
    (FileType::Video, "Video", "video"),
    (FileType::LivePhoto, "Live photo", "livephoto"),
];

/// Registers `ente_fold`, the Unicode case-folding twin of SQLite `lower()` (which
/// folds ASCII only, so a non-ASCII capital like `École` or `Пляж` could never match
/// its lowercase query). The query side already folds with Rust `to_lowercase`; this
/// deterministic function folds the stored side identically, per row, in Rust.
pub(crate) fn register_ente_fold(connection: &rusqlite::Connection) -> Result<()> {
    connection.create_scalar_function(
        "ente_fold",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| -> Result<Option<String>> {
            let text: Option<String> = ctx.get(0)?;
            Ok(text.map(|text| text.to_lowercase()))
        },
    )
}

fn empty_page() -> SearchResults {
    SearchResults {
        files: Vec::new(),
        total: 0,
        next_offset: None,
    }
}

impl Store {
    /// Total and one bounded page for a search predicate, in the uniform search order
    /// (`creation_time DESC, id DESC`). The count and the page run under the caller's
    /// store lock, so they describe one snapshot.
    fn predicate_page(
        &self,
        from: &str,
        predicate: &str,
        params: Vec<Value>,
        limit: usize,
        offset: usize,
    ) -> Result<SearchResults> {
        let total: i64 = self.0.query_row(
            &format!("SELECT count(*) FROM {from} WHERE {SEARCHABLE_FILE} AND ({predicate})"),
            params_from_iter(params.iter().cloned()),
            |r| r.get(0),
        )?;
        let total = u64::try_from(total).unwrap_or(0);
        let mut page_params = params;
        page_params.push(Value::Integer(sql_int(limit)));
        page_params.push(Value::Integer(sql_int(offset)));
        let files = self
            .0
            .prepare(&format!(
                "SELECT {FILE_COLUMNS} FROM {from}
                 WHERE {SEARCHABLE_FILE} AND ({predicate})
                 ORDER BY f.creation_time DESC,f.id DESC LIMIT ? OFFSET ?"
            ))?
            .query_map(params_from_iter(page_params), file_row)?
            .collect::<Result<Vec<_>>>()?;
        let returned = files.len();
        let advanced = offset.saturating_add(returned);
        let next_offset = (returned > 0 && (advanced as u64) < total).then_some(advanced);
        Ok(SearchResults {
            files,
            total,
            next_offset,
        })
    }

    /// `(from, predicate, params)` for a text query: boundary match over title and
    /// caption, plus an exact numeric file id (`worker.ts:164-167`). An empty trimmed
    /// query matches nothing (official shows no suggestions for empty input). A single
    /// substring `LIKE` per column gates the ~14 boundary branches per column, so a
    /// miss on a 100k-row library costs two substring scans instead of thirty.
    fn text_query(trimmed: &str) -> Option<(String, String, Vec<Value>)> {
        if trimmed.is_empty() {
            return None;
        }
        let escaped = escape_like(&trimmed.to_lowercase());
        let numeric_id = trimmed.parse::<i64>().ok();
        let mut params = Vec::new();
        if let Some(id) = numeric_id {
            params.push(Value::Integer(id));
        }
        let gate = |column: &str, params: &mut Vec<Value>| {
            params.push(Value::Text(format!("%{escaped}%")));
            format!("ente_fold({column}) LIKE ? ESCAPE '\\'")
        };
        let title_gate = gate("f.title", &mut params);
        let caption_gate = gate("f.caption", &mut params);
        let title = boundary_sql("f.title", &escaped, &mut params);
        let caption = boundary_sql("f.caption", &escaped, &mut params);
        let bounded = format!("(({title_gate} OR {caption_gate}) AND ({title} OR {caption}))");
        let predicate = if numeric_id.is_some() {
            format!("(f.id=? OR {bounded})")
        } else {
            bounded
        };
        Some(("files f".to_string(), predicate, params))
    }

    fn kind_query(kind: FileType) -> (String, String, Vec<Value>) {
        let stored = match kind {
            FileType::Image => "image",
            FileType::Video => "video",
            FileType::LivePhoto => "livephoto",
        };
        (
            "files f".to_string(),
            "f.kind=?".to_string(),
            vec![Value::Text(stored.to_string())],
        )
    }

    /// The album's own files (official `collectionFiles` filtered by collection,
    /// `worker.ts:437-438`) in the uniform search order. A hidden or skipped album has
    /// no results, matching the fail-closed rule of the album views.
    fn album_query(id: i64) -> (String, String, Vec<Value>) {
        (
            "memberships m JOIN files f ON f.id=m.file_id JOIN collections c ON c.id=m.collection_id".to_string(),
            "m.collection_id=? AND c.visibility<>'hidden' AND c.kind<>'defaultHidden'
             AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id)"
                .to_string(),
            vec![Value::Integer(id)],
        )
    }

    /// Epoch-microsecond ranges whose instants carry the requested local components:
    /// official compares each file's local creation components (`worker.ts:491-504`),
    /// and a zoned civil range is exactly the set of instants with those components.
    /// A year-less date iterates the years the library actually spans.
    fn date_ranges(&self, date: SearchDate) -> Result<Vec<(i64, i64)>> {
        let (min, max): (Option<i64>, Option<i64>) =
            self.0
                .query_row("SELECT min(creation_time),max(creation_time) FROM files", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
        let (Some(min), Some(max)) = (min, max) else {
            return Ok(Vec::new());
        };
        let tz = TimeZone::system();
        let year_of = |micros: i64| -> Option<i32> {
            Timestamp::from_microsecond(micros)
                .ok()
                .map(|ts| i32::from(tz.to_datetime(ts).year()))
        };
        let lo_year = date.year.map(i32::from).unwrap_or_else(|| year_of(min).unwrap_or(1970));
        let hi_year = date.year.map(i32::from).unwrap_or_else(|| year_of(max).unwrap_or(2100));
        let months: Vec<u8> = date.month.map_or_else(|| (1..=12).collect(), |m| vec![m]);
        // jiff civil dates take i16/i8 parts; anything out of that range (or not a
        // real calendar day, like February 31) simply has no matching instants.
        let civil = |year: i32, month: u8, day: u8| -> Option<jiff::civil::Date> {
            jiff::civil::Date::new(
                i16::try_from(year).ok()?,
                i8::try_from(month).ok()?,
                i8::try_from(day).ok()?,
            )
            .ok()
        };
        let mut ranges = Vec::new();
        for year in lo_year..=hi_year {
            for month in months.iter().copied() {
                let Some(start) = civil(year, month, 1) else {
                    continue;
                };
                let (lo, hi) = match date.day {
                    Some(day) => {
                        let Some(day) = civil(year, month, day) else {
                            continue;
                        };
                        let Some(next) = day.tomorrow().ok() else { continue };
                        (day, next)
                    }
                    None => {
                        let (next_year, next_month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
                        let Some(next) = civil(next_year, next_month, 1) else {
                            continue;
                        };
                        (start, next)
                    }
                };
                let Ok(lo) = lo
                    .at(0, 0, 0, 0)
                    .to_zoned_datetime(tz.clone())
                    .map(|z| z.timestamp().as_microsecond())
                else {
                    continue;
                };
                let Ok(hi) = hi
                    .at(0, 0, 0, 0)
                    .to_zoned_datetime(tz.clone())
                    .map(|z| z.timestamp().as_microsecond())
                else {
                    continue;
                };
                if hi > min && lo <= max {
                    ranges.push((lo, hi));
                }
            }
        }
        Ok(ranges)
    }

    fn date_query(&self, date: SearchDate) -> Result<(String, String, Vec<Value>)> {
        let ranges = self.date_ranges(date)?;
        if ranges.is_empty() {
            return Ok(("files f".to_string(), "1=0".to_string(), Vec::new()));
        }
        let mut predicate = String::new();
        let mut params = Vec::with_capacity(ranges.len() * 2);
        for (lo, hi) in ranges {
            if !predicate.is_empty() {
                predicate.push_str(" OR ");
            }
            predicate.push_str("(f.creation_time>=? AND f.creation_time<?)");
            params.push(Value::Integer(lo));
            params.push(Value::Integer(hi));
        }
        Ok(("files f".to_string(), predicate, params))
    }

    fn match_query(&self, matches: &SearchMatch) -> Result<Option<(String, String, Vec<Value>)>> {
        Ok(match matches {
            SearchMatch::Text(text) => Self::text_query(text.trim()),
            SearchMatch::Album { id, .. } => Some(Self::album_query(*id)),
            SearchMatch::Date(date) => Some(self.date_query(*date)?),
            SearchMatch::Kind(kind) => Some(Self::kind_query(*kind)),
        })
    }

    /// One page of `matches`; `total` is the full match count for this predicate.
    pub fn search_files(&self, matches: &SearchMatch, limit: usize, offset: usize) -> Result<SearchResults> {
        let Some((from, predicate, params)) = self.match_query(matches)? else {
            return Ok(empty_page());
        };
        self.predicate_page(&from, &predicate, params, limit, offset)
    }

    /// Suggestion rows for `text` plus the engine parser's date rows, in the official
    /// order for the implemented kinds: file type, date, album, text
    /// (`worker.ts:123-136` without the deferred people/location/camera groups).
    /// Rows with no matches are dropped, as official drops empty options
    /// (`filterSearchableFilesMulti`, `worker.ts:96-110`); the list is then capped at
    /// [`MAX_SEARCH_SUGGESTIONS`] with `truncated` set when more rows matched.
    pub fn search_suggestions(&self, text: &str, dates: &[(SearchDate, String)]) -> Result<SearchSuggestions> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(SearchSuggestions::default());
        }
        let lower = trimmed.to_lowercase();
        let mut suggestions: Vec<SearchSuggestion> = Vec::new();
        let mut matched = 0usize;
        let mut push = |matches: SearchMatch, label: String, page: SearchResults| {
            if page.total == 0 {
                return;
            }
            matched += 1;
            if suggestions.len() < MAX_SEARCH_SUGGESTIONS {
                suggestions.push(SearchSuggestion {
                    matches,
                    label,
                    count: page.total,
                    previews: page.files,
                });
            }
        };
        for (kind, label, _) in KIND_ROWS {
            if !boundary_contains(&label.to_lowercase(), &lower) {
                continue;
            }
            let (_, predicate, params) = Self::kind_query(*kind);
            let page = self.predicate_page("files f", &predicate, params, 3, 0)?;
            push(SearchMatch::Kind(*kind), (*label).to_string(), page);
        }
        for (date, label) in dates {
            let (_, predicate, params) = self.date_query(*date)?;
            let page = self.predicate_page("files f", &predicate, params, 3, 0)?;
            push(SearchMatch::Date(*date), cap_bytes(label, 512), page);
        }
        // Albums are fetched one past the cap so `matched` can prove truncation from
        // the fetched window without counting every matching album in the library.
        let escaped = escape_like(&lower);
        let mut patterns = Vec::new();
        let name_match = boundary_sql("c.name", &escaped, &mut patterns);
        let mut album_params = patterns;
        album_params.push(Value::Integer(sql_int(MAX_SEARCH_SUGGESTIONS + 1)));
        let albums: Vec<(i64, String)> = self
            .0
            .prepare(&format!(
                "SELECT c.id,substr(c.name,1,512) FROM collections c
                 WHERE c.visibility<>'hidden' AND c.kind<>'defaultHidden'
                   AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id)
                   AND {name_match}
                 ORDER BY c.id LIMIT ?"
            ))?
            .query_map(params_from_iter(album_params), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>>>()?;
        for (id, name) in albums {
            let (from, predicate, params) = Self::album_query(id);
            let page = self.predicate_page(&from, &predicate, params, 3, 0)?;
            push(SearchMatch::Album { id, name: name.clone() }, name, page);
        }
        if let Some((_, predicate, params)) = Self::text_query(trimmed) {
            let page = self.predicate_page("files f", &predicate, params, 3, 0)?;
            let label = cap_bytes(trimmed, MAX_SEARCH_TEXT_BYTES);
            push(SearchMatch::Text(label.clone()), label, page);
        }
        Ok(SearchSuggestions {
            truncated: matched > MAX_SEARCH_SUGGESTIONS,
            suggestions,
        })
    }
}
