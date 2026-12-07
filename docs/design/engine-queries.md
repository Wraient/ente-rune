# Engine read queries

The engine's read path for albums, archive, hidden, trash and the information panel. It runs
entirely on `ente-sync`'s blocking pool and reads the replica `ente-store` already syncs; it
performs no network request and no write.

## Command split (E1)

`Command` grows three variants so independent agents can work in `ente-sync` without editing the
same file again:

| Command | Module | State |
|---|---|---|
| `Command::Query(QueryRequest)` | `crates/ente-sync/src/query.rs` | Implemented here |
| `Command::Mutate(MutateRequest)` | `crates/ente-sync/src/mutate.rs` | No-public-field placeholder; writes agent fills it |
| `Command::Account(AccountRequest)` | `crates/ente-sync/src/account.rs` | No-public-field placeholder; settings agent fills it |

`lib.rs` owns the public enum and re-exports; the runner matches the three variants once, and
each module owns its behaviour. Adding a query kind edits `query.rs` only. Adding a write or an
account command edits its own module.

Every consumer first calls `EngineHandle::query_owner()`, which allocates a `QueryOwner` unique
within the engine, and keeps it for all its requests. Each request carries
`QueryRequest { owner, ticket: QueryTicket { generation, attempt }, query }`. The answer is
`Event::QueryAnswer { owner, ticket, query, result: Result<QueryAnswer, QueryFailure> }`.
`generation` must be the engine worker's generation; `attempt` is minted by the caller and is
unique within its owner. The answer echoes the owner, ticket and whole `Query` (section, page,
collection), so two callers that happen to send equal tickets and equal queries still identify
their own answers.

There is **no per-slot admission state and no supersede**: every request with the worker's
generation and a non-zero attempt gets exactly one answer — `Ok`, `LoginRequired`, `Busy` or a
typed failure. Two pages of one album, or two independent consumers, both complete. There is no
state machine to model because no admission state survives a request.

`QueryFailure` is typed and carries no strings, so no serde or decrypted text can reach a log or
error message: `LoginRequired`, `Busy` (16 queries already running; retry later), `NotInReplica`,
`KeyMissing`, `Decrypt`, `Store`, `Cancelled` (a retired request stopped at a checkpoint; its
wrapper's answer is discarded). A stale generation or attempt zero changes nothing.

## Calling it

```rust
use ente_sync::{AlbumSection, Command, Event, Query, QueryAnswer, QueryRequest, QueryTicket};

let owner = engine.query_owner();
let ticket = QueryTicket { generation: engine.worker_generation(), attempt: 1 };
let expected_query = Query::Albums { section: AlbumSection::Normal, limit: 100, offset: 0 };
engine.send(Command::Query(QueryRequest {
    owner,
    ticket,
    query: expected_query,
}))?;

// While draining:
if let Event::QueryAnswer { owner: answer_owner, ticket: answer, query, result } = event
    && answer_owner == owner
    && answer == ticket
    && query == expected_query
{
    match result {
        Ok(QueryAnswer::Albums(list)) => { /* list.albums, list.pseudo, list.next_offset */ }
        Ok(QueryAnswer::Files(files)) => { /* Vec<ente_store::File> */ }
        Ok(QueryAnswer::Trash(list)) => { /* list.items, list.total, list.next_offset */ }
        Ok(QueryAnswer::FileDetails(details)) => { /* Box<FileDetails> */ }
        Err(failure) => { /* QueryFailure */ }
    }
}
```

Requests:

```rust
Query::Albums { section: AlbumSection::Normal, limit: 100, offset: 0 };
Query::Albums { section: AlbumSection::Archived, limit: 100, offset: next };
Query::Albums { section: AlbumSection::Hidden, limit: 100, offset: next };
Query::AlbumFiles { collection: album_id, limit: 200, offset: 0 };
Query::Archive { limit: 200, offset: 0 };
Query::Hidden { limit: 200, offset: 0 };
Query::Trash { limit: 200, offset: 0 };
Query::FileDetails { file: file_id };
```

The caller owns the attempt counter for each request and ignores any answer whose ticket it no
longer holds; it also matches the echoed `query`, so two callers with equal tickets for different
pages cannot accept each other's answer.

## Execution and bounds

`Runner::start_query` (`runner_queries.rs`) spawns a task; the store read plus envelope
decryption runs in `tokio::task::spawn_blocking`, on the engine's blocking workers. No SQLite
call, key unwrap or metadata parse runs on the UI thread or the engine's async thread. The
command channel, a 16-permit semaphore and the 16-undrained-answer send gate bound work. A query
acquires its permit before `spawn_blocking` and moves it into the blocking closure, so capacity
is released only when the raw read ends even if the async wrapper is aborted. Sign-out and
teardown bump a cancellation epoch, abort/drain the wrappers, and the trash/details reads check
the epoch between rows/phases; a retired wrapper never publishes. The publish-time availability
recheck for FileDetails runs on the blocking pool, not the async thread. A store error is one
terminal answer, never a retry loop or a timer.

| Query | Bound |
|---|---|
| `Albums` | `limit.min(MAX_QUERY_PAGE = 1000)` rows, `MAX_ALBUM_BYTES = 256 KiB` of names; real `offset` and `next_offset` |
| store input (`Albums`, `Trash`) | `ente_store::MAX_READ_BYTES = 4 MiB` copied out of SQLite per read (first row always kept, so peak is this plus one row); an envelope over `MAX_RECORD_BYTES = 1 MiB` is projected absent and the row is consumed as unreadable; names and titles are cut to 512 characters in SQL |
| `AlbumFiles`, `Archive`, `Hidden` | `limit.min(MAX_QUERY_PAGE)` rows; `MAX_PAGE_BYTES = 512 KiB` and `MAX_TEXT_BYTES = 512` per title |
| `Trash` | at most `MAX_TRASH_SCAN = 4096` raw rows per request (4 x limit for small pages), `MAX_PAGE_BYTES`; one count+page store snapshot, `total` and `next_offset` |
| `FileDetails` | one row, text/caption caps |

A short file page means either the end or a byte cap; the caller advances `offset` by the number
of returned items. `Albums` and `Trash` return an explicit `next_offset` (`None` = exhausted).
Long display strings are cut on a UTF-8 boundary and copied into a new, exactly-sized allocation
(never `String::truncate`, which retains the oversized backing allocation); a caption is capped at
4 KiB. Pagination values bind to SQLite without wrapping: an offset past `i64::MAX` is past the
end and such a limit means every row. Album public metadata is decrypted outside the store lock;
then every album's stats and the sidebar summaries are read under one lock. The stats use the
**listed section's** hidden rule, not the album's current visibility, so an album hidden by sync
between the page read and the stats read can never give a Normal summary a hidden-album photo
as its cover or count (it fails closed with no members).

## Albums and sections

`Query::Albums { section, limit, offset }` has three sections, matching the official split of
normal, archived and hidden collections (`deriveHiddenInfo` / `isHiddenCollection`,
`web/packages/new/photos/services/collection.ts:1293-1312`):

- **Normal** — `visibility='visible'` collections only. Favourites and Uncategorized live here;
  the default-hidden album and user-hidden albums do **not**.
- **Archived** — `visibility='archived'` collections.
- **Hidden** — `visibility='hidden'` collections: the default-hidden album and user-hidden albums.

`AlbumSummary` carries `id`, `kind`, decrypted `name`, `owner_id`, `share` (`Owned`,
`SharedOutgoing`, `SharedViaLink`, `SharedOnlyViaLink`, `Incoming { Viewer | Collaborator |
Admin }`), `file_count`, `cover`, `latest_file`, `updation_time`, `archived`, `pinned`,
`sharee_pinned`, `asc` and `sort_by` (`Date | FileName`). Share roles come from the collection's
`sharees`; outgoing/links follow the official attributes (`reducer.ts:980-1010`,
`collection-summary.ts`), which the album filters consume (`album-filters.ts:35-70`).
`pinned` is the owner's private `order == 1`; `sharee_pinned` is the
incoming sharee's shared `order == 1`. `sort_by`/`asc` are the public magic metadata settings.

`file_count`, `cover` and `latest_file` use the album's own view. A **visible or archived**
album excludes a file that is a member of **any hidden collection**, even when the file itself is
visible (`isHiddenCollection`, collection.ts:1293; `deriveHiddenFileIDs`, reducer.ts:598-606).
A **hidden album's own view** keeps its members. Trashed, skipped and skipped-collection rows
never count.

Archived files stay in their album view and count: the official album view only excludes hidden
members and trashed files (`album-files.ts:48-54`), and the summary count uses the same list.
Archive removes a file from **All**, not from its album.

Cover selection matches `findCoverFiles` (`reducer.ts:1053-1068`):

1. `pubMagicMetadata.data.coverID` when it names a file the album view contains;
2. otherwise the newest file, or the oldest when `pubMagicMetadata.data.asc` is set;
3. an unreadable public metadata block falls back to (2) and logs only the collection id.

`AlbumFiles { collection, limit, offset }` honours the album's `asc` and `sortBy == "fileName"`
settings, matching `sortCollectionFiles` (`web/packages/media/collection-sort.ts:20-49`):
fileName uses the official `Intl.Collator(undefined, { numeric: true, sensitivity: "base" })`
(`collection-sort.ts:9-27`) as a SQLite collation (`ente-store/src/file_name_order.rs`): digit runs
compare by value (`IMG_2` before `IMG_10`), case and accents are ignored, ties break by ascending
id in both directions. Without ICU, every other character compares by code point, which is a
**known parity gap** ([#121](https://github.com/Wraient/ente-rune/issues/121)); checked against
Node 26's ICU `Intl.Collator` with the same options:

- **Non-ASCII digits** are not numeric here. ICU reads Arabic-Indic and other decimal digits by
  value (`IMG_٢` equals `IMG_2` and sorts before `IMG_10`); here they compare by code point,
  after every ASCII letter.
- **ASCII punctuation and symbols** sort by code point here. ICU puts all of them before digits,
  in its own order: ICU `a_1` < `a-1` < `a:1` < `a.1` < `a{1` < `a~1` < `a1` < `ab`; here
  `a-1` < `a.1` < `a1` < `a:1` < `a_1` < `ab` < `a{1` < `a~1`.
- **Other non-ASCII letters** (after accent folding) compare by code point, not by ICU's root
  order.

Plain ASCII letters and digits, case, accents and leading zeros match. Otherwise creation time with an id tie-break. The item shape is the same `ente_store::File` as `LoadTimeline`.

`AlbumList.pseudo` always carries the four sidebar pseudocollections: All, Archive, Hidden and
Trash, each with `count`, `cover` and `latest`. All/Archive/Hidden follow the official
`allSectionFiles`, `deriveArchiveItemsFiles` and `defaultHiddenFiles` predicates; Trash counts
the keyed trash rows and reports no cover (official `coverFile: undefined`, latest file only).

## Archive and Hidden timelines

`Archive { limit, offset }` lists own-`archived` files that are **not** members of any hidden
collection (`hc.visibility='hidden'` or kind `defaultHidden`), with a non-skipped membership.
This is `deriveArchiveItemsFiles` (`reducer.ts:851-859`) with the any-hidden-collection exclusion
from `deriveHiddenFileIDs`.

`Hidden { limit, offset }` lists default-hidden album members plus files whose own visibility is
hidden (legacy clients wrote that without moving the file), never trashed or skipped. A
user-hidden album's own files are reached through `AlbumFiles` on that collection; it also
appears in the Hidden section. `All` requires own visibility `visible`, so a legacy own-hidden
file is counted in Hidden only, never in All or its cover.

## Trash and its key path

`Trash { limit, offset }` returns `TrashList { items, total, next_offset }`. `total` counts keyed
trash rows; the page walks the same set and skips a row whose envelope cannot be parsed or
decrypted, so an unreadable row can never make a page come back empty while readable rows remain.
`next_offset` is the store position after the consumed rows (including skipped ones); `None`
means exhausted. Pages fill to `limit` or `MAX_PAGE_BYTES`; the consumer pages with `next_offset`,
not the returned item count. A page may be shorter than `limit` (or empty) when unreadable rows
dominate the bounded raw scan; `next_offset` still points past every consumed raw row, so a caller
continues until it is `None`.

One item per file: the dedup row prefers a row with both envelopes before `deleteBy`, so a
readable lower-ranked row wins over an unreadable higher-ranked one (the reported `deleteBy` is
the selected row's). Rows missing an envelope are filtered before `LIMIT/OFFSET`. The raw page and
its total come from one store call under one lock, so an insert cannot make the count and page
disagree. A skipped file is never listed or counted. Page order is the store order, `deleteBy`
desc then file id desc, the same for page selection and delivery, so one page and its split pages
agree. The official `sortTrashItems` breaks `deleteBy` ties by creation then modification time
(`web/packages/new/photos/services/trash.ts:121-133`); those times live only in the encrypted
metadata, so the trash view re-sorts its accumulated items (it loads every page, like the
official list) with `delete_by`, `creation_time`, `modification_time` for display parity. `delete_by` is epoch microseconds; the UI formats it with its own clock, and this
API deliberately carries no precomputed `days_left`.

A trashed file usually has no membership left (the file diff removes it), so
`Store::file_envelope` falls back to the trash row. Migration 5 adds `trash.file_json` and
`trash.collection_json`, filled by sync from the trash entry and the collection envelope at trash
time; the official client persists trash collection keys for the same reason
(`web/packages/new/photos/services/trash.ts:50-95`, "Trash can outlive its collection"). The
migration backfills old rows from the stored trash JSON and any collection that still exists.
Sync keeps a pre-stage collection snapshot so an album deleted in the same sync still supplies
the envelope to that sync's trash entries. A malformed or unrecoverable legacy row is skipped
(logged by id only) rather than failing the page or borrowing another album's key.

Because Archive, Hidden and Trash have their own grids, the thumbnail lanes use
`Store::is_available`: not skipped, and either a trash row or a non-skipped membership. A skipped
file stays unavailable even when a trash row exists; a file deleted from every album stays
unavailable. The legacy full-file lane (`media::full_file`) still requires timeline visibility, so
a trash-only file is refused before any plaintext staging. Full-size playback for archived/
hidden/trash items belongs to the viewer lane and remains a follow-up.

## File details

`FileDetails { file }` decrypts the stored envelope on demand and parses both metadata documents
leniently. Every field is read by type: a wrong-typed `editedName`, `cameraMake`, `w`, `caption`
or any other field falls back to `None` and never fails the query. No serde error or decrypted
text is placed in an error or log. It returns:

- `title` (public edited name over the metadata title), `kind` (`Image`, `Video`, `Live`,
  `Unknown`);
- `creation_time` (edited time over metadata creation time) and `modification_time`, both
  optional;
- `size_bytes` (the remote `info.fileSize`), `width`, `height`, `megapixels` only when both
  dimensions exist;
- `camera_make`/`camera_model` from public metadata, trimmed and empty as absent
  (`web/packages/media/file-metadata.ts:154-175`);
- `location` (public edited coordinates over metadata coordinates, `(0, 0)` absent), `caption`,
  `duration_seconds`;
- `albums`: **non-hidden** albums that still contain the file, capped at 1,024 ids. Hidden and
  trash memberships are not exposed.

A file that is not in the readable replica, or that an undecryptable update has marked skipped,
is rejected with `NotInReplica`; availability is checked before the read, after decrypt and again
before publication (the last check runs on the blocking pool, never on the async thread). A trashed file opens from its trash envelope with an empty album list.

## Accessibility

This layer is headless: it returns typed values and owns no control, label, focus or announcement.
The consuming album, grid, trash and info-panel views own their accessible names and live
regions. The echoed `QueryOwner`, `QueryTicket` and query are what let a view ignore an answer
that belongs to another consumer or a screen it already replaced.

## Tests and mutation pins

- `crates/ente-store/src/store_query_tests.rs` / `store_trash_tests.rs`: section filtering,
  hidden-member exclusion, archived files in album counts, any-hidden-collection archive
  exclusion, album ordering, pseudo stats, normal-only FileDetails memberships, keyed trash row
  preference, keyed-page filtering, skipped availability, migration backfill. Fixtures are
  synthetic replica rows.
- `crates/ente-sync/src/query_tests.rs` / `query_file_tests.rs`: real encrypted envelopes for
  sections, share/pinned/sort summaries, paging, pseudo summaries, album ordering, archive/hidden,
  trash ordering/skip/paging, lenient details, skipped rejection and byte/text caps.
- `runner_query_tests.rs`: two pages of one album both answer (Opus probe), equal tickets with
  equal queries stay distinguishable by owner, publishing a finished details answer never waits
  on the store lock, stale generation/attempt zero change nothing, sign-out retires work, and
  query admission stays within its permits.
- `query_tests.rs` also carries the Opus full-queue probe: a `QueryAnswer` is never evicted.

Mutation pins (revert the line, the named test must fail):

| Pin | Mutation | Test |
|---|---|---|
| Hidden album section | drop `visibility='visible'` from normal albums | `fixture_albums_sections_and_offset_paging` |
| Hidden album members | drop the hidden-membership exclusion from `ALBUM_FILE` | `fixture_hidden_members_leave_normal_album_views_and_counts` |
| Archived in album | add back a file-visibility filter to `ALBUM_FILE` | `review_probe_archived_file_stays_in_its_album` |
| Admission | drop a second page (reintroduce supersede) | `review_probe_two_pages_of_one_album_both_answered` |
| Query answer terminal | remove `QueryAnswer` from the terminal predicate | `review_probe_query_answer_survives_a_full_queue` |
| FileDetails albums | include hidden/trash memberships in `albums_of` | `fixture_file_details_lenient_metadata_and_normal_albums` |
| Malformed metadata | fail on a wrong-typed public field | same |
| Album summary lock | hold one lock across all album stats | structural (per-collection lock) |
| Trash dedup | rank by `deleteBy` before key presence | `fixture_trash_keyed_row_wins_over_an_unreadable_higher_ranked_row` |
| Availability skip | let a trash row bypass `skipped_files` | `fixture_skipped_file_stays_unavailable_even_with_a_trash_row` |
| Trash paging | filter unreadable rows after `LIMIT/OFFSET` | `fixture_trash_pages_filter_unreadable_rows_before_limit` |
| Trash raw scan | remove the per-request raw-row cap | `fixture_trash_scan_is_bounded_and_continues` |
| All own-hidden | drop own-visible from `ALL_FILE` | `fixture_pseudo_stats_cover_all_archive_and_hidden` |
| Page bytes | drop the title/page caps | `fixture_page_and_text_caps_hold` |
| Text allocation | truncate in place instead of allocating the prefix | `fixture_page_and_text_caps_hold` |
| UTF-8 cut | truncate at the raw byte limit | `fixture_page_and_text_caps_hold` |
| Query permits | admit without a permit | `query_admission_is_bounded_by_permits` |
| Cancel epoch | keep a read after the epoch bump | `query_cancel_epoch_retires_a_read` |
| Album cover state | read stats and cover membership separately | structural (one `album_stats` statement) |
| Trash snapshot | read the count and page separately | structural (one `trash_page` call under one lock) |
| Publish recheck | check details availability in `query_finished` | `query_finished_never_waits_on_the_store_lock` |
| Skipped during decrypt | publish the decrypted details without the recheck | `details_answer_for_a_file_skipped_during_decrypt_is_not_in_replica` (dropping the call fails clippy: `recheck_details` unused) |
| Answer owner | echo a fixed owner instead of the request's | `identical_tickets_and_queries_stay_distinguishable_by_owner` |
| Owner allocation | hand out the same owner twice | `query_owners_are_never_reused_across_handles` |
| Skipped details | drop the availability checks | `fixture_file_details_lenient_metadata_and_normal_albums` |
| Trash ordering | drop the creation/modification tie-break | `fixture_trash_orders_skips_unreadable_and_pages` |
| Archive hidden members | drop `hc.visibility='hidden'` from the archive exclusion | `fixture_archive_excludes_any_hidden_collection_member` |
| Section filtering | return all collections regardless of section | `fixture_albums_sections_and_offset_paging` |
| Album `asc`/`sortBy` | ignore the public sort settings | `fixture_album_files_honour_asc_and_file_name` |

## Follow-ups (not this PR)

- FileDetails `owner_id`/`uploader_name` and the edited-vs-original distinction.
- An original-backed EXIF query (camera/exposure) distinct from the public metadata.
- A durable deleted-collection key table (the official `savedTrashItemCollectionKeys`
  equivalent); the current pre-sync snapshot only covers one sync.
- A ledger note on migration-5 rollback: an older binary cannot open schema 5; rollback needs a
  compatible replica restore or rebuild.
- A barrier variant of the sign-out retirement test that holds an entered blocking read.
