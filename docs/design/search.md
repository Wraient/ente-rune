# Search

Interface design for local search (S0). This PR lands only the contract later slices build on:
the engine query types in `crates/ente-sync` over `crates/ente-store`, and the user-facing
`SearchState`/`SearchEvent`/`SearchEffect` machine in the new `features/ente-feature-search`
crate. No behaviour is wired: the store answers every search query empty
(`Store::search_suggestions`/`search_files` stubs), and no product code sends one yet. S1 fills
the matcher and SQL, S2 builds the dialog and result grid, S3 wires the shell and proves the
journey.

Scope, matching official and no more: search photos by file name and caption, by album name, by
date (month, year, day and the four holiday labels) and by file type (image, video, live photo);
choose a suggestion and browse its result grid. Out of scope and recorded as parity gaps below:
ML/CLIP semantic search, face and people search, camera make/model, location/city/no-location
tags, sidebar/settings action suggestions, category tabs, weekday/hour and free-text date
phrases, and the result sort menu.

## Reference (ente-io/ente at 82415edd)

| Concern | Official | Native seam |
|---|---|---|
| Entry and shortcut | The rail's Search button (`SearchBar.tsx:120-150`, tooltip `Search (${shortcut})` `:124-127`) or Ctrl/Cmd+K (`⌘K` on macOS, `:86-89`) opens a modal unless Settings is open (`:98-110`); the modal is 621 pt wide with 20 pt padding, radius 20 and a `rgba(0,0,0,0.55)` backdrop (`:152-191`); the input takes focus on open (`:225-228`), placeholder `search_hint` "Search for albums, dates, descriptions, ..." (`:355`; `web/packages/base/locales/en-US/translation.json:522`) | Rail Search opens `SearchState`'s dialog; Ctrl/Cmd+K is the same event. The shell owns the shortcut route (S3); the dialog is the machine's `Composing` state |
| Suggestion query | Typing is debounced 250 ms (`pDebounce(..., 250)`, `:541-546`); a query shorter than one trimmed character shows no menu (`menuIsOpen={open && !!inputValue.trim()}`, `:353`); matching is case-insensitive at a start or word boundary (`(^|[\s.,!?\"'_-])`, `worker.ts:66-79`) | `SearchEvent::InputChanged` arms (or replaces) the machine's one 250 ms `ScheduleSuggestions` timer; the shell sends `Query::SearchSuggestions` when it fires and answers with the same attempt; a newer input replaces the timer and the answer attempt |
| Suggestion kinds (no ML) | File type (`worker.ts:150-156`), date (`:249-273`), album name (`:138-148`), file name (`:158-173`, also an exact numeric file id `:164-167`), caption from public magic metadata (`:175-191`); camera make/model (`:193-239`), location/city (`:374-401`) and no-location (`:403-406`) need extra local/user-entity data and are deferred; people (`:241-247`) and CLIP (`services/search/index.ts:91-104`) are ML | `SearchMatch::{Kind, Date, Album, Text}`. The engine returns rows in the official order for the implemented kinds: file type, date, album, text (`worker.ts:123-136`) |
| Labels | File types are labelled "Image"/"Video"/"Live photo" (`services/search/index.ts:142-146`); holidays "Christmas", "Christmas Eve", "New Year", "New Year's Eve" (`:135-140`); dates are formatted with `Intl.DateTimeFormat` in the user's locale (`worker.ts:331-343`); text and album suggestions use the query or album name (`worker.ts:144-148,171,190`) | The engine builds English labels (`SearchSuggestion.label`) until the UI has localization; the design's gap row records that |
| Date parsing | `chrono-node` for natural language, with a custom `dd.mm.yyyy` parser outside en-US (`worker.ts:275-346`), a bare four-digit year (`:348-358`), and the four holiday labels tested against the typed string (`:263-273`). Matching compares the file's local creation components (`:491-504`) | Engine-side parser only for month names, years, month+day and the four holiday words (`SearchDate` holds year/month/day). Weekday, hour and free-text phrases are gaps |
| File type | `fileType` suggestion matches `file.metadata.fileType` (`worker.ts:438-440`) | `SearchMatch::Kind(FileType)`; `files.kind` already stores `image`/`video`/`livephoto` |
| Album name | Matching collections by name (`worker.ts:138-148`); selecting a collection suggestion opens the album summary (`sections/search/use-search-navigation.ts:60-65`) | `SearchMatch::Album { id, name }`; the result set is that album's files in the uniform search order (`creation_time DESC, id DESC` — the album page does not exist here yet, recorded difference below) |
| Choosing a photo suggestion | Type/date/file/caption suggestions close the dialog and enter search mode with a result grid (`use-search-navigation.ts:68-72`, `navigation-state.ts:151-168`); the result header shows "Search results", the suggestion label, a count and a newest/oldest menu (`components/gallery/index.tsx:50-100`) | `AcceptRequested` moves to `Showing` and sends `Query::SearchResults` page one; the header is S2's view over `Results.label`/`page.total` |
| Result set | The search index holds every file from non-hidden collections (`services/search/index.ts:41-61`) with hidden memberships filtered out (`reducer.ts:598-606`); archived files and archived albums stay searchable because only hidden collections/files are removed from `collectionFiles` (`services/search/index.ts:47-52`); results are returned in the index's newest-first order (`reducer.ts:162-165`, `worker.ts:413-426`) | The store matcher excludes trashed, skipped and hidden-membership files, includes archived files, and orders by `creation_time DESC, id DESC` (the replica's timeline order; official breaks ties by modification time, the same gap as the timeline) |
| Keyboard | Ctrl/Cmd+K opens and focuses; Up/Down move the react-select highlight and Enter selects (the footer hint is `search_navigate_hint` "↑ ↓ to navigate · Enter to select", `:468-479`, translation `:515`); Escape closes the dialog (`:325-330`); Home/End stay text-editing keys (`:686-692`) | `SelectionMoved { delta }`, `AcceptRequested`, `SuggestionHovered { index }`, `SuggestionActivated { index }`, `DismissRequested`, `OpenRequested`; the view maps arrows/Enter/Escape and row hover/click (S2), the shell maps Ctrl/Cmd+K (S3). Hover and click indexes name live rows only: an out-of-range or replaced-rows index changes nothing. React-select 5.10.2's `focusOption` wraps at both ends (Down from the last goes to the first, Up from the first to the last; from no focus Down selects the first and Up the last). The official menu opens through the `menuIsOpen` prop, not `openMenu`, so `focusedOption` starts null and Enter before an arrow is a no-op; the design keeps that |
| Empty and loading | Empty input shows no menu; no matches shows the duck, `search_no_matches` "No matches found!" and `search_try_another` "Try another name, date or description." (`:357-367,505-529`; translations `:514-516`) | `DialogPhase::Empty`/`Ready` with no suggestions renders that state in S2; a failed query is `DialogPhase::Failed` |
| Copy | `search` "Search", `search_results` "Search results", `search_hint`, `search_no_matches`, `search_try_another`, `search_navigate_hint` (`translation.json:511-522`); labels `album`, `description`, `file_type`, `no_location`, `image`, `video`, `live_photo`, the four holiday names (`:526-531,1066-1072`) | S2 uses these strings verbatim |

## UX

The rail Search button and Ctrl/Cmd+K open a modal over the current body. The modal is the
official 621 pt card with the 52 pt input; the input is focused and holds the last chosen
suggestion's label when the dialog is reopened over a result grid (official keeps the bar
mounted and nudges its query on focus, `SearchBar.tsx:155,315-323`). Typing settles for 250 ms,
then the suggestion list fills below the input. Each row carries its icon or cover, the label,
the match count and up to three previews, as in the official option row (`SearchBar.tsx:769-868`).
The MVP list is flat in the engine's official order (file type, date, album, text); the category
tabs and their counts are a recorded gap.

Enter accepts the highlighted row; hovering a row highlights it, and clicking a row accepts
that row directly (official react-select rows are hover- and click-driven,
`SearchBar.tsx:230-266,345,763-766`). A photo/date/file-type suggestion closes the dialog and
shows the result grid; an album suggestion likewise shows that album's files in the result
grid, in the same newest-first order as every search result, because this app has no album
page yet. The grid's header reads "Search results" and the suggestion label with
the match count. Esc closes the dialog and leaves a showing result grid in place; Home or any
other rail/sidebar destination leaves search, dropping the dialog and grid (official leaves
search the same way, `navigation-state.ts:159-168`). Home/End in the input stay text-editing
keys.

| Key | Where | Effect |
|---|---|---|
| Ctrl/Cmd+K | shell, Settings closed (`SearchBar.tsx:98-110`) | Open the dialog and focus the input, or focus it again when already open |
| Up/Down | dialog input | Move the suggestion highlight; from no highlight Down selects the first row and Up the last, then both wrap at the ends (react-select `focusOption`). Other deltas are a no-op |
| Enter | dialog | Accept the highlighted suggestion; no highlight is a no-op |
| Esc | dialog | Close the dialog; a showing result grid stays |
| Home/End | dialog input | Text editing (no suggestion navigation) |
| normal tile keys | result grid | The gallery's tile focus/Enter/Space behavior; the search machine does not consume grid keys |

## Local vs remote

Everything this MVP searches is already in the local replica; no search query performs network
I/O. The engine executes reads on its blocking pool (`docs/design/engine-queries.md:1-5`).

| Data | Where it comes from | Store column / seam |
|---|---|---|
| File name | Decrypted file metadata during sync (`vendor/ente/photos/src/files.rs:22`, `crates/ente-sync/src/replica.rs:103-114`) | `files.title` (`crates/ente-store/src/migration_001.sql`) |
| Caption | Decrypted public magic metadata during sync (`vendor/ente/photos/src/files.rs:27`), not stored yet | S1 adds `files.caption` (migration 007), fills it in `replica.rs` during sync, and backfills pre-existing rows once after the migration (see Matching contract); the design does not scan and decrypt envelopes per search |
| File kind | File metadata during sync (`files.rs:43-48`) | `files.kind` |
| Creation date | File metadata during sync | `files.creation_time` (epoch µs); local components via `jiff`, the gallery's date path (`features/ente-feature-gallery/src/dates.rs:4-22`) |
| Album name | Decrypted collection metadata during sync (`replica.rs:78-88`) | `collections.name`; archived collections are included, hidden ones are not |
| Membership, trash, skipped | Diff sync and mutations | `memberships`, `trash`, `skipped_files`, `skipped_collections` |
| Hidden exclusion | A file with a membership in any hidden collection (`reducer.ts:598-606`) | Store matcher's `NOT EXISTS` hidden-membership clause (S1) |
| Previews and counts | The same rows, first three by result order | `SearchSuggestion.count`/`previews` |

Needs the server (deliberately not in this MVP): official location search pulls user entities
with the master key (`services/search/index.ts:38-39`, `worker.ts:45-53`) and city data from
`assets.ente.com` (`worker.ts:366-372`); CLIP/face/people need the ML worker and models.
Camera make/model would need a synced column like caption or a per-file decrypt of every
candidate (the current `FileDetails` decrypts one envelope at a time, `docs/design/engine-queries.md:236-256`).

No result thumbnail is fetched by search itself: grid tiles use the existing engine thumbnail
lanes and caches, so a cache miss is the same network fetch as any other grid.

## Engine contract

`Query` grows two variants (it loses `Copy` because the text is owned; `QueryRequest` gains
`Clone`, and the answer still echoes the whole query):

```rust
Query::SearchSuggestions { text: String }
// -> QueryAnswer::SearchSuggestions(SearchSuggestions)

Query::SearchResults { matches: SearchMatch, limit: usize, offset: usize }
// -> QueryAnswer::SearchResults(SearchResults)
```

The value types live in `ente-store` (`crates/ente-store/src/search.rs`) and are re-exported by
`ente-sync`:

- `SearchMatch::Text(String)` — file name or caption, official start-or-boundary match; an
  exact numeric file id also matches the file-name suggestion (official `worker.ts:164-167`).
- `SearchMatch::Album { id, name }` — album name matched; the page is that album's files in
  the uniform search order (`creation_time DESC, id DESC`), standing in for the missing
  album page.
- `SearchMatch::Date(SearchDate)` — local year/month/day, at least one present.
- `SearchMatch::Kind(FileType)` — image, video or live photo.
- `SearchSuggestion { matches, label, count, previews }`; `SearchSuggestions { suggestions,
  truncated }` is capped at `MAX_SEARCH_SUGGESTIONS = 32` (official has no cap, but the dialog
  state must be bounded).
- `SearchResults { files, total, next_offset }`; `total` is the suggestion's full count and
  `next_offset` follows the engine's page contract.

`QueryAnswer::SearchSuggestions`/`SearchResults` are terminal answers: `Event::QueryAnswer` is
already in the non-evictable set (`crates/ente-sync/src/events.rs:155-176`), so a full event
queue can never drop the answer a dialog is waiting on. A store failure answers
`QueryFailure::Store`; a caller-supplied search string over `MAX_SEARCH_TEXT_BYTES = 256`
(UTF-8 bytes, capped on a boundary by the dialog before it sends) is refused at admission with
the terminal `QueryFailure::TooLarge`, before the runner clones or spawns the query, so sixteen
in-flight requests cannot retain megabytes of pasted text. The refusal echoes a query copy whose
search text is cut to the same 256-byte bound, so the non-evictable answer cannot retain the
rejected paste either. Nothing search-specific enters `QueryFailure` with text.

Matching contract for S1 (official citations above): exclude trashed, skipped and
hidden-membership files; include archived files and archived albums; match text case-insensitively
at a start or word boundary in `title` or `caption`; numeric text also matches a file id; album
names match the same way; dates compare local components; file kinds map the stored kind names.
Ordering is `creation_time DESC, id DESC` for every result page, album pages included (one
order; an album's own sort settings are not applied in the search grid); previews are the
first three files in that order. Suggestions are bounded to 32 rows (`truncated` when more
matched), and result pages are bounded by `MAX_QUERY_PAGE`, `MAX_PAGE_BYTES` and the text
caps like every other file query.

Caption backfill (S1, one-time): migration 007 leaves every pre-existing row's `caption`
NULL, and per-collection diff cursors never resend unchanged files, so filling the column
only during sync would leave caption search empty for everything a user already has. S1
therefore decrypts each retained envelope (`Store::file_envelope`,
`crates/ente-store/src/queries.rs`) through the same `interpret` path sync uses
(`vendor/ente/photos/src/files.rs:185`) and writes `files.caption` once after migration
007, before caption search is offered. No type change.

The S0 store stubs answer `Ok` with no suggestions and an empty result page, so no product path
claims matches before S1. No caller sends a search query in S0.

## UI machines

Executable spec: `machine.rs` types plus the exhaustive `step_search` in `step.rs` (every state
x event pair named, no wildcard arms; unhandled pairs change nothing). Attempt exhaustion keeps
the current state and emits no effect, as in trash and hidden.

`SearchState`:

- `Idle { next_attempt }` — no dialog, no result body.
- `Composing { input, phase, results, next_attempt }` — the dialog is open; `results` is the
  body behind it when one is showing (official keeps the same dialog and body mounted).
- `Showing { results, next_attempt }` — the dialog is closed and the result grid shows.

`DialogPhase`: `Empty` (trimmed input empty), `Searching { attempt }` (the 250 ms debounce is
armed or the suggestions query is in flight; the answer echoes the attempt), `Ready { attempt,
suggestions, selected, truncated }` (`selected` starts `None`, like react-select; `truncated`
keeps the engine's cap flag so the view can say more rows exist) and `Failed { attempt }`.

`ResultsPhase`: `Loading { attempt }` (page one), `Ready { attempt }` (accumulated pages
current), `LoadingMore { attempt }` (later page, earlier files stay) and `Failed { attempt }`.
`Results { query, label, page, phase }` carries the chosen match, its header/input label, the
accumulated `SearchResults` and the page phase. The grid retains at most `MAX_SEARCH_RESULTS =
10_000` files: page answers are truncated to the remaining room and the last `next_offset` is
dropped at the cap, so a broad query stops paging; the header still shows the full `total` and
the user can refine the query. A page is at most 200 files with 512-byte titles, so the retained
list is bounded in entries and bytes. Pages are not one global snapshot (the engine takes a new
store read per query, like album and trash pages); an append skips a file id it already holds, so
a sync committed between pages cannot show a duplicate, and S3 sends `RefreshRequested` on a
`SyncDone` while the grid shows; the machine clears the retained page and reloads page one. Retry
clears the retained page before sending offset zero, so `Loading` always means an empty list.

Every asynchronous answer carries its attempt. Typing again mints a Searching attempt and
replaces the timer; the old query's answer is not the live attempt and changes nothing. The same
fencing applies to result pages: accepting another suggestion replaces the body and its attempt,
and a late page from the old body is ignored. The shell owns the session fence above this: it
routes answers only to the live engine owner and worker generation (the trash/hidden link
contract) and clears that link on `SessionEnded`, so a reply from a signed-out account can never
reach the reset machine even if the new session's attempt counter starts at 1 again.
A page answer can land while the dialog is open over the body; it updates the hidden body, so
closing the dialog shows the right page.

Retry semantics: while the dialog is open, `RetryRequested` retries the failed suggestion query
(the visible surface); after it closes, the same event reloads result page one (a failed
load-more restarts at the first page, like the trash view's failed reload), never reusing an
attempt. Leaving search (`ExitRequested`) drops dialog and body; sign-out (`SessionEnded`) resets
the machine and its attempt counter.

Effects are the two queries and the timer: `ScheduleSuggestions { attempt, text,
delay_micros }` (the shell arms or replaces its one timer, sends when it fires, and answers with
the attempt), `FetchResults { attempt, query, offset }` and `FocusInput`. The shell runs them; no
I/O happens in `step`. `RESULTS_PAGE = 200` and `SUGGEST_DELAY_MICROS = 250_000` are the shared
constants.

## Slices (S1 and S2 parallel from main after S0; S3 merges last, after S1 and S2; <= 1,000 counted lines each)

| Slice | Files owned | Scope |
|---|---|---|
| S1 | `crates/ente-store/src/search.rs`, `crates/ente-store/src/lib.rs`, `crates/ente-store/src/migration_007.sql` (new), `crates/ente-store/src/queries.rs`, `crates/ente-store/src/store_query_tests.rs`, `crates/ente-sync/src/search.rs` (new), `crates/ente-sync/src/search_tests.rs` (new), `crates/ente-sync/src/query.rs`, `crates/ente-sync/src/replica.rs`, `crates/ente-sync/src/query_fixtures.rs`, `crates/ente-sync/src/query_tests.rs`, `crates/ente-sync/src/lib.rs` | Real matcher and pages behind replica fixtures: caption column + migration, sync fill, and the one-time caption backfill decrypting retained envelopes into `files.caption` after migration 007; text start-or-boundary match over title/caption (+ numeric id); album result pages in the uniform search order; date parser (month/year/day + four holidays) and local-component conversion with `jiff`; file kinds; hidden/trash/skipped exclusion; counts, first three previews; bounded pages and `next_offset`. Pin every rule with a mutation table |
| S2 | `features/ente-feature-search/src/screen.rs` (new), `features/ente-feature-search/src/view.rs` (new), `features/ente-feature-search/src/view_tests.rs` (new), `features/ente-feature-search/src/fixture.rs` (new), `features/ente-feature-search/src/lib.rs`, `features/ente-feature-search/Cargo.toml` | The dialog (input, suggestion rows with covers/previews and counts, loading/empty/failed/hint, focus and key mapping), the result grid and its "Search results" header, and named headless scenes `search-empty`, `search-suggestions`, `search-results`, `search-results-empty`, `search-failed` (light and dark). The shell (S3) runs the timer/query effects and registers scenes and baselines |
| S3 | `apps/desktop/src/search_link.rs` (new), `apps/desktop/src/search_link_tests.rs` (new), `apps/desktop/src/lib.rs`, `apps/desktop/src/chrome.rs`, `apps/desktop/src/wiring.rs`, `apps/desktop/src/mock_search_tests.rs` (new), `apps/desktop/Cargo.toml`, `tests/agent/search-mock.jsonl` (new), `tests/visual/baselines/` | Last, after S1/S2 merge: rail Search and Ctrl/Cmd+K open the dialog; effect draining (one timer slot replacing the previous, query sends, answer routing by owner/ticket/query, and the session-generation fence that drops answers from a previous session before the reset machine sees them); the result body replaces the section body; leaving a destination drops search; scenes and baselines; agent journey: open with the shortcut, type a caption, choose the text suggestion, open the result grid, pick an album suggestion, leave to Home |

## Reachability: every user action to its data

| User action | Machine event -> effect | Engine query | Data and source |
|---|---|---|---|
| Open search (rail or Ctrl/Cmd+K) | `OpenRequested` -> `FocusInput` (over a body also `ScheduleSuggestions` for its label) | none | UI state only |
| Type text | `InputChanged` -> `ScheduleSuggestions` (the shell sends the delayed query) | `SearchSuggestions { text }` | `files.title`, `files.caption` (S1 column), `files.kind`, `files.creation_time`; `collections.name`; `memberships`/`trash`/`skipped_*` for exclusion; parser in `ente-sync/src/search.rs`; all local |
| Move the highlight / press Enter with none / press Esc | `SelectionMoved` / `AcceptRequested` / `DismissRequested` | none | UI state only |
| Hover / click a suggestion row | `SuggestionHovered { index }` highlights it; `SuggestionActivated { index }` -> `FetchResults` page one for that row | click: `SearchResults { matches, limit: 200, offset: 0 }` | UI state over the live rows; a stale or out-of-range index is ignored |
| Accept a text, date or file-type suggestion | `AcceptRequested` -> `FetchResults` page one | `SearchResults { matches, limit: 200, offset: 0 }` | the same columns; ordering and previews from `files.creation_time`/`id`; all local |
| Accept an album suggestion | same, `matches: Album { id, name }` | `SearchResults` pages in the uniform search order | `collections.name`; that album's memberships; all local. Difference: the files show in the search grid because no album page exists (gap) |
| Scroll to the end of the grid | `LoadMoreRequested` -> `FetchResults { offset: next_offset }` | `SearchResults` next page | same snapshot; all local |
| Retry a failed suggestion/page | `RetryRequested` -> the live surface's fetch with a fresh attempt | the same query | same data; all local |
| Pick a tile | not the search machine | none | the grid's normal viewer path; thumbnails use the existing engine lanes |
| Leave search (Home or another destination) | `ExitRequested` -> Idle | none | drops dialog and body |
| Sign out | `SessionEnded` -> Idle | none | resets attempts |

## Parity gaps and intentional differences

- **ML/CLIP semantic search** — official runs the ML worker and returns a scored `clip`
  suggestion (`services/search/index.ts:91-104`, `worker.ts:480-482,508-515`). Out of scope;
  tracked gap.
- **Face and people search** — official matches named people (`worker.ts:241-247`) and offers a
  People tab on the web (`SearchBar.tsx:380-382`). Out of scope; tracked gap.
- **Camera make/model** — official suggests them from decrypted public metadata
  (`worker.ts:193-239`). Deferred: the replica does not store them, and a per-search decrypt of
  every file is not cheap.
- **Location, city and no-location** — official pulls user entities and cities and runs a radius
  check (`services/search/index.ts:38-39`, `worker.ts:45-53,366-411`). Deferred; not cheap.
- **Sidebar/settings action suggestions** — official matches registered actions
  (`worker.ts:542-545`, `types.ts:8-47`). Deferred.
- **Category tabs and counts** — official groups suggestions under All/Albums/Places/Photos/
  Settings with counts (`SearchBar.tsx:396-467`, `services/search/search-categories.ts:6-72`).
  The MVP shows one flat list in the official order; tracked gap.
- **Date phrases beyond month/year/day and the four holidays** — official parses natural
  language including weekdays and hours (`worker.ts:275-346,491-504`). The MVP records the
  missing weekday/hour components and phrases as gaps.
- **Result sort menu** — official offers newest/oldest (and most-relevant for CLIP)
  (`components/gallery/index.tsx:84-100`). The MVP grid is newest first; tracked gap.
- **Album selection** — official opens the album summary (`use-search-navigation.ts:60-65`).
  This app has no album page yet (ledger "Albums, settings: Pending"), so an album suggestion
  shows the album's own files in the search grid, newest first like every search result (the
  album's own sort settings are not applied there). Intentional difference, no worse than the
  album tile presses that already do nothing; the album page remains the tracked gap.
- **Labels and copy** — official labels come from the user's locale; the engine labels and the
  view copy are English until this app has localization.
- **Text suggestion merge** — official returns separate file-name and caption suggestions whose
  labels are both the query (`worker.ts:158-191`). The MVP returns one `Text` suggestion whose
  count is the union, so the user chooses one row instead of two near-identical rows; no file is
  lost. **Gap:** official also lets the user pick a name-only or caption-only result set; the
  merged row cannot express that filter, so the choice is tracked as a follow-up (S1 could split
  the suggestion again without changing the result type).
- **Ordering ties** — official breaks equal creation times by modification time
  (`collection-sort.ts:28-44`); the replica does not store modification time, so ties break by
  id, the same difference as the timeline and album pages.
- **Resource bounds (intentional)** — a search string over 256 bytes is capped by the dialog and
  refused by engine admission with `QueryFailure::TooLarge`; the grid retains its first 10,000
  matches and stops paging there. Official accepts arbitrary text and keeps every match in
  memory. A realistic query is far shorter, and a broad query can be refined; the full `total`
  still shows, so the bound never hides that more matches exist.

## Untested here

No product behaviour: the store stubs answer empty, nothing sends `SearchSuggestions` or
`SearchResults`, and there is no view, scene or shell wiring yet (S1–S3). Transition tests pin
the pure machine (26 passing, 4 ignored slice stubs). Engine round-trips, the real matcher, the
rendered dialog and grid, the shell shortcut and the agent journey wait for their slices.
