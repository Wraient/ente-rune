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
| `Command::Mutate(MutateRequest)` | `crates/ente-sync/src/mutate.rs` | Uninhabited placeholder; writes agent fills it |
| `Command::Account(AccountRequest)` | `crates/ente-sync/src/account.rs` | Uninhabited placeholder; settings agent fills it |

`lib.rs` owns the public enum and re-exports; the runner matches the three variants once, and
each module owns its behaviour. Adding a query kind edits `query.rs` only. Adding a write or an
account command edits its own module and, for a new answer, the matching event. The placeholders
are deliberately uninhabited: nothing can construct them until their owner adds a request.

Every query request carries a `QueryTicket { generation: u64, attempt: u64 }`. The answer is
`Event::QueryAnswer { ticket, result: Result<QueryAnswer, QueryFailure> }`. `generation` must be
the engine worker's generation; `attempt` is minted by the calling machine and compared by it.
The query gate (`QueryGate` in `query.rs`) additionally remembers the newest admitted attempt
per slot (albums, one album id, archive, hidden, trash, one file id). Admitting a newer attempt
retires the older one, and a completion the gate no longer holds is dropped, so a late answer
changes nothing. An answer carries the attempt it answers, and the consumer must still compare
it before publishing; the gate cannot know which attempt a *different* consumer holds.

`QueryFailure` has three terminal variants: `LoginRequired`, `Busy` (more than 16 queries in
flight; retry the same attempt) and `Unavailable(String)` (replica or envelope read/decrypt
failure). Every admitted request gets exactly one answer unless a newer attempt for the same
slot supersedes it: a superseded request is a no-answer case, and its consumer must retire it
without waiting for an event. A stale worker generation or attempt zero also gets none.

## Execution and bounds

`Runner::start_query` (`runner_queries.rs`) spawns a task, and the actual store read plus
envelope decryption runs in `tokio::task::spawn_blocking`, on the engine's two blocking workers.
No SQLite call, key unwrap, or metadata parse runs on the UI thread or on the engine's single
async thread. The command channel, the 16-query task cap and the per-slot gate bound concurrent
work; a store error is one terminal answer, never a retry loop or a timer.

| Query | Bound |
|---|---|
| `Albums` | `MAX_QUERY_ALBUMS = 1024` rows or `MAX_ALBUM_BYTES = 256 KiB` of names; `AlbumList::truncated` reports either cut |
| `AlbumFiles`, `Archive`, `Hidden`, `Trash` | `limit.min(MAX_QUERY_PAGE)` with `MAX_QUERY_PAGE = 1000`, plus `offset` |
| `FileDetails` | one row |

`Albums` also runs at most three small indexed reads (count, newest, oldest) per collection, so
the work is linear in the returned list, not in the library. An answer is a plain owned value;
no cache is retained by the engine, and idle queries arm no timer or frame.

## Album list

`Albums` returns collections where `visibility != 'archived'`, owned or shared, plus the three
system collections users expect in the sidebar:

- `Favorites` (`kind = 'favorites'`) — the server's favourites album;
- `Uncategorized` (`kind = 'uncategorized'`);
- `Hidden` (`kind = 'defaultHidden'`, stored visibility `hidden`) — included as a collection so
  the UI can show it after unlock; hidden *files* are listed by `Hidden`, not by the timeline.

Archive is a visibility filter, not an album: archived collections and archived files are
absent here. `AlbumSummary` carries `id`, `kind` (`CollectionKind`), the decrypted `name` sync
already stored, `file_count`, `cover`, and `shared` (owner id differs from the signed-in user).
A skipped collection (its update could not be decrypted) is absent, not counted.

`file_count` is exactly the number of items `AlbumFiles` returns for that album, so the card
count and the grid cannot disagree. A visible album lists only files whose own visibility is
visible; the hidden and archived album views list every non-trashed file, because those views are
the only way to reach their contents. Trashed files, skipped files, and membership in a skipped
collection are always excluded.

Cover selection matches the official reducer at `82415edd`:

1. `pubMagicMetadata.data.coverID` when it names a file the album view contains
   (`web/apps/photos/src/components/gallery/reducer.ts:1053-1060`; `coverID` schema
   `web/packages/media/collection.ts:248,258`);
2. otherwise the newest file, or the oldest when `pubMagicMetadata.data.asc` is set
   (`reducer.ts:1062-1068`; the official list is newest-first, `web/packages/media/collection-sort.ts:30-49`);
3. an unreadable public metadata block falls back to (2) and logs only the collection id — a
   cosmetic cover never fails the album list.

`AlbumFiles { collection, limit, offset }` returns the same `ente_store::File` item shape and
newest-first ordering as `Command::LoadTimeline`, so the gallery grid can reuse its view. The
album's own visibility decides the file filter as above.

## Archive and Hidden

`Archive { limit, offset }` lists individually archived files: own visibility `archived`, at
least one non-hidden membership, not in the default-hidden album, not skipped or trashed. This
mirrors `deriveArchiveItemsFiles` (`reducer.ts:838-850`, `web/packages/media/file-metadata.ts:120`).
Archived album contents are still reachable with `AlbumFiles { collection }`; a flat archive
timeline is not where official puts them.

`Hidden { limit, offset }` lists members of a `defaultHidden` collection and files whose own
visibility is hidden (older clients wrote that without moving the file), with at least one
non-skipped membership. This mirrors `deriveHiddenCollectionSummaries` and `defaultHiddenFiles`
(`reducer.ts:869-884`, `web/packages/new/photos/services/collection.ts:1270-1283`). A file in
both the hidden and a normal album appears once here and is not shown in the normal album view.

## Trash and its key path

`Trash { limit, offset }` returns one item per file, newest `deleteBy` first, with `title`,
`kind`, creation time, dimensions, the album it was trashed from, `delete_by`, and `days_left`.
`days_left` is the ceiling of the remaining microseconds over a day, exactly like the mobile
overlay (`mobile/apps/photos/lib/ui/viewer/file/file_icons_widget.dart:161-165`); an overdue entry
is zero or negative, never rounded up to a fresh retention window.

A trashed file usually has no membership left (the file diff removes it), so
`Store::file_envelope` falls back to the trash row. Migration 5 adds `trash.file_json` and
`trash.collection_json`, filled by sync from the trash entry's embedded file and the collection
envelope at trash time; the official client persists trash collection keys for the same reason
(`web/packages/new/photos/services/trash.ts:50-95`, "Trash can outlive its collection"). The
migration backfills old rows from the stored trash JSON and any collection that still exists.
Sync keeps a pre-stage collection snapshot so an album deleted in the same sync still supplies
the envelope to that sync's trash entries. A malformed or unrecoverable legacy row is skipped
(logged by id only) rather than failing the page or borrowing another album's key.

Because Archive, Hidden and Trash have their own grids, the thumbnail lanes now check
`Store::is_available` (a membership in a non-skipped collection, or a trash row) instead of
`is_visible`. A file deleted from every album remains unavailable; archived, hidden and trashed
files keep their thumbnails. Full-file delivery (`publish_full`) keeps the old visibility gate
until the viewer lane owns archive/hidden/trash playback; that is a tracked follow-up, not a
claim of parity.

## File details

`FileDetails { file }` decrypts the stored `remote_json` on demand with the same vendored
decoder sync uses (`vendor/ente/photos/src/files.rs:129-208`) and returns:

- `title` (public edited name over the metadata title) and `kind` (`Image`, `Video`, `Live`,
  `Unknown` — official `FileType` 0/1/2);
- `creation_time` (edited time when set, otherwise metadata creation time) and
  `modification_time`;
- `size_bytes` (the remote `info.fileSize`), `width`, `height`, and `megapixels` only when both
  dimensions exist — one axis never invents a count;
- `camera_make` and `camera_model` from the public magic metadata, trimmed and empty as absent
  (`web/packages/media/file-metadata.ts:154-175`); the vendored decoder does not parse these
  fields, so the query parses the already-decrypted public document itself;
- `location` (public edited coordinates over metadata coordinates, `(0, 0)` absent), `caption`,
  and `duration_seconds`;
- `albums`: every collection that still contains the file (including the album a trashed file
  came from), capped at 1,024 ids (an 8 KiB answer); a skipped collection is omitted.

The envelope is read before decryption and the store lock is released before any key work, so a
slow decrypt never blocks a sync commit. A file that is not in the replica is a terminal
`Unavailable`, never an empty detail with invented fields.

## Accessibility

This layer is headless: it returns typed values and owns no control, label, focus or announcement.
The consuming album, grid, trash and info-panel views own their accessible names and live
regions. The API exists to keep their data work off the UI thread; `QueryTicket` is what lets a
view ignore an answer that belongs to a screen it already replaced.

## Tests and mutation pins

- `crates/ente-store/src/store_tests.rs`: album counts/covers, shared state via the collection
  JSON, favourites, archive/hidden timelines, trash key fallback and dedupe, migration backfill,
  `is_available`, page limits. Fixtures build replica rows directly; they are labelled fixtures
  and are not service responses.
- `crates/ente-sync/src/query_tests.rs`: real encrypted envelopes for cover id/asc fallback,
  shared-with-me, favourites, hidden, album files, archive, trash days left and details
  decryption (camera, caption, location, megapixels, albums, trashed files).
- `crates/ente-sync/src/runner_tests.rs`: a stale query attempt and a stale generation publish
  nothing at the real runner call site.

Mutation pins (revert the line, the named test must fail):

| Pin | Mutation | Test |
|---|---|---|
| Trash key fallback | remove the trash branch from `Store::file_envelope` | `fixture_trash_row_keeps_the_key_after_the_membership_is_deleted` |
| Cover id | ignore `cover_id` and always use the fallback | `fixture_albums_cover_cover_id_shared_favourites_and_hidden` |
| Cover order | swap `newest`/`oldest` for `asc` | same |
| Visible album filter | drop `f.visibility='visible'` from `ALBUM_FILE` | `fixture_album_files_archive_hidden_and_trash_filter_visibility` |
| Hidden membership | drop the `defaultHidden` membership arm | same |
| Stale attempt | publish every completion instead of gating it | `stale_query_attempt_is_not_published` |

## Known gaps

- The favourites, uncategorized and hidden collections exist only after a client creates them
  (the official web app does this on first login). This read-only slice lists what the server
  has; an account that has never used Favourites has no favourites collection to list yet. The
  writes slice owns creation, as the official `savedOrCreateUserFavoritesCollection` does.
- Archived *album* cards are not in `Albums` yet (the archive screen can still call
  `AlbumFiles` on a known archived collection id). Tracked with the archive UI work.
- A collection deleted in one sync whose trash pull then fails before storing the entry can
  leave that retried entry without a collection envelope. The query skips that row until the
  file is restored; the official pull rejects the whole trash page in the same situation, so
  this is no worse. A durable deleted-collection key table (the official
  `savedTrashItemCollectionKeys` equivalent) is a follow-up.
- The sign-out retirement test proves the query wrapper is aborted and no answer drains; a
  variant that holds a blocking read at an entered checkpoint and releases it during sign-out
  is a follow-up (the store lock serialises an entered read behind logout's clear).
- The viewer lane (`viewer_*.rs`) still gates archived/hidden/trash files with
  `is_visible`; full-size playback for those items follows when that lane changes hands.
- Cover metadata is decrypted per album on each `Albums` query. It is a small public blob and
  runs off the UI thread; a future replica column could cache `coverID` if measurement shows it.
