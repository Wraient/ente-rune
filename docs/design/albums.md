# Albums overview

The Albums rail entry renders a sectioned album grid over the engine's paged album query
(`Command::Query(Albums)`), through the same [`AlbumEntry`] view model the fixtures use.
The headless behavior core ([`machine`], [`covers`], [`layout`]) and the Rune [`view`],
sort menu, cover decode-pool plumbing and scenes landed first; this slice adds the paged
[`loader`] and the shell wiring. Production mounts the same overview the fixtures drive as
soon as a session signs in; the shell links its `EngineHandle` once boot has one. Fixture
scenes drive the same machine without a profile.

Cover decodes go through the same `ente-media` pool the gallery uses; refused submits
synthesize the `CoverDropped { reason: Budget }` answer the admission reserved. Production
covers fetch the album's cover file through the engine's `Command::RequestThumbnails`
pipeline (its own [`ThumbOwner`](https://github.com/Wraient/ente-rune/issues/134), so one
feature's fence never drops the other's jobs) and decode the answered bytes; fixture
scenes keep `JobSource::Synthetic` placeholders with no engine. A tile press carries
`OpenAlbum` to the shell, which buffers it until the album page slice lands.

Scenes: `albums`, `albums-empty` and `albums-loading`, light and dark. The view reports
`Resized` with the net content width (the scroll viewport minus the official 15 pt
scrollbar, `AlbumsOverview.tsx:191-196`) and `VisibleRows` on every layout.

## View-model input

`machine::AlbumEntry`: `id` (collection id), decrypted `name`, `file_count`, optional
`cover_file_id`, `kind` (`Favourites` / `SharedFavourites` / `Album` / `SharedByMe` /
`SharedWithMe` / `Uncategorized` / `Hidden`), `pinned`, and `updated_us` (`None` sorts as 0,
like the official `?? 0`). The engine slice maps its rows onto this struct and feeds
`AlbumsEvent::AlbumsLoaded`; nothing else in the feature changes. That slice owns the cover
choice and must match `findCoverFiles` (`web/apps/photos/src/components/gallery/reducer.ts:1046-1074`):
the `coverID` from public magic metadata when it is in the album, else the newest file, or the
oldest when the album sorts ascending (`asc`). An album with no cover file (empty, or every
member hidden from its view) passes `coverFile: undefined` to `ItemCard`
(`AlbumTile.tsx:41-45`), which keeps the official `LoadingThumbnail` placeholder — a faint
fill, never another album's photo (`web/packages/new/photos/components/Tiles.tsx:61-70`,
`PlaceholderThumbnails.tsx:8-10`).

Paged assembly (one attempt, one answer): the engine's Albums query returns pages
(`Query::Albums { section, limit, offset }`, `crates/ente-sync/src/query.rs`): at most
`MAX_QUERY_PAGE` rows or `MAX_ALBUM_BYTES` of album names per page, with `next_offset`
set while rows remain. The loader requests pages until `next_offset` is absent,
aggregates them under its single attempt, and sends one `AlbumsLoaded` holding the
complete list bounded by `MAX_ALBUMS`. A page failure or an over-bound aggregate sends
`AlbumsFailed` and publishes no partial list: the machine treats one `AlbumsLoaded`
per attempt as complete, so a first-page-only feed would show a partial overview. Pages
are `ORDER BY id LIMIT/OFFSET` reads, not a replica snapshot: a sync commit between two
pages can shift the unread suffix and skip a row. A sync completion supersedes the load
(`ReplicaSynced`) and reloads a published list, so the fresh load is the fence; no skipped
row survives the sync.

Input contract: the engine slice feeds only overview-eligible summaries. Archived,
system (except the positive-id uncategorized collection), share-less quickLink and trash
pseudo-collections are never fed: the overview's `ente` filter excludes system,
uncategorized, quickLink, archived and empty favourites
(`web/apps/photos/src/utils/album-filters.ts:38-44`), and the navigation eligibility
additionally drops the uncategorized placeholder, hidden, archive and trash pseudo ids
(`use-album-navigation-data.ts:34-44` over `PseudoCollectionID`,
`collection-summary.ts:30-41`). A quicklink-kind collection gains the official `quickLink`
attribute only without sharees (`reducer.ts:979-985`), so only share-less quicklinks are
dropped here; one shared with people maps like any other shared album. This core
additionally drops `Hidden` collections (the default-hidden collections, `collection.ts:1282`)
and empty `Favourites` itself.

## Engine wiring

The shell links its `EngineHandle` to [`Albums`] once boot has one and hands the feature the
consumer identity it allocated (`EngineHandle::query_owner`, `crates/ente-sync/src/query.rs`).
One engine stream feeds every consumer; an answer carries its owner, ticket and query, so an
answer for another consumer, an older worker generation or a superseded page changes nothing.
`AuthChanged(SignedIn)` runs the first load (`Albums::initial_load`) or a background `Reload`
after a session refresh. `SyncDone` reloads too: the first load can finish before the first
sync stored any album, and a later sync commit adds or changes rows. A sync completion
supersedes a load still paging (its pages may predate the commit), stays behind a shown
`Ready` list, and refills `Empty`/`Failed`. A completed `SignedOut` retires a page in flight
and resets the machine to `Loading` with a newer attempt and cover generation, so the
previous user's list cannot publish or flash after the next login; the next `SignedIn`
starts a fresh load.
`SignOutFailed` keeps the shown list (the session is still valid) and only clears the
linked-session flag, so a later `SignedIn` reloads behind it. Relinking after an engine
restart aborts an in-flight page and settles its attempt as `Failed`, retires live cover
fetches from the old queue (decodes in the local pool keep their attempts), and re-admits
the visible fetches at the new fence itself; the next signed-in answer loads again. A
refused send is that attempt's terminal `Failed`. Fixture scenes have
no engine: their `Load` settles with an explicit attempt-matched failure instead of leaving
the skeleton (issue #130).

## Groups

The "Ente" section holds every displayable album, including shares in both directions, as the
official `ente` filter does (`web/apps/photos/src/utils/album-filters.ts:38-44` excludes only
system, uncategorized, quickLink, archived and empty favourites); "Shared by you" and "Shared
with you" are the `shared`/`received` subsets (`:45-57`), so a shared album lists in two
sections, keyed to one cover. Ownership decides a favourites collection before its kind
(`reducer.ts:944-958`): an incoming favourites collection lists as an incoming share under
"Shared favorites" (the official `shared_favorites` fallback; the person initial needs an
owner email the summary does not carry), while the user's own shared favourites stay
favourites (priority and star badge) and also list under "Shared by you".

## State machine

`AlbumsState`: `Loading` / `Ready` / `Empty` / `Failed`, with an exhaustive `step` and no
wildcards. Async answers carry attempt tokens (`AlbumsLoaded`/`AlbumsFailed`) and cover
answers carry generation + token; stale ones change nothing. `Reload` and `ReplicaSynced`
(a sync commit) mint the next attempt (pull-to-refresh, window focus, engine sync): they
emit `Load`, staying in `Ready` behind the shown list (a higher answer replaces it; stale or
duplicate answers are ignored), loading like `Retry` from `Empty`/`Failed`, and superseding
a load still in flight for `ReplicaSynced` (`Reload` keeps one flight at a time). `SignedOut` mints a newer attempt and cover
generation and returns to `Loading` with no list, so a delayed page, reload or cover answer
minted under the old session cannot publish. Retry from `Failed` is that same single path
into `Loading`. `Reload` while `Loading` is ignored: one flight at a time. Every phase carries the last viewport, the reported
visible rows, the cover generation and the chosen sort, so a list that empties or fails
and then refills re-admits its covers and keeps its sort (Electron persists the
preference, `use-gallery-preferences.ts:28-29`). Production starts `Loading` with attempt
0; a boot `SignedOut` mints attempt 1 before any login, and the first
`AuthChanged(SignedIn)` runs `Albums::initial_load` with the attempt the phase holds
(`Load { attempt: 0 }` when no sign-out preceded it).
The album list itself is bounded at admission (`MAX_ALBUMS`, 8192): an oversized fresh
load fails explicitly into `Failed` (never a silent truncation), while an oversized
background reload keeps the shown list like any failed reload.

## Covers

Covers fetch and decode off the UI thread: the engine fetches the album's cover file,
`ente-media`'s `DecodePool` (`services.rs`) decodes the answered bytes. The core owns the
admission contract: covers are admitted only for albums in the
reported visible rows, reserved up front against `MAX_COVER_ENTRIES` (2048) and
`MAX_COVER_BYTES` (48 MiB, the shared active-pixel budget). Like the gallery's
`ActiveBudget::plan` (`features/ente-feature-gallery/src/budget.rs:84`), a visible set
larger than 48 MiB (4K at 2x) raises the byte cap to exactly its demand, so no visible
cover waits; entries still bound it. A reload carries over every cover whose album still
names the same cover file at the same target size, so an identical reload keeps painted
covers, live decodes and live fetches with no `Cancel` or re-request; only the delta is
cancelled and admitted (gallery tombstone precedent, decisions #16). A cover that scrolls
away while decoding moves to `Cancelling`: the cancel is sent once, the reservation is held until
the pool's single answer for that attempt (`crates/ente-media/src/pool.rs:41`), then it
can readmit; a cover that scrolls away while fetching retires to `Absent` at once and
releases its reservation, naming its engine cancel. Every admitted `Decode` is answered
exactly once: the follow-up services synthesize `CoverDropped { reason: Budget }` for a refused
submit (`SubmitError::Full`/`TooLarge`, `crates/ente-media/src/pool.rs:155-167`).
Every admitted fetch is answered exactly once too (`CoverThumbReady`/`CoverThumbFailed`,
or the engine's `ThumbnailsOverloaded`): the scheduler answers every admitted attempt for
this owner's fence, and a fence always clears the entries first, so no fetch waits without
an answer. Albums sharing one cover file share one fetch attempt (the scheduler keys jobs
by file, so a second token would supersede the first unanswered) and one answer fans out to
each waiting album; cancelling or reloading away one sharer never cancels the shared fetch
under a visible one. A truncated overload fails only attempts at or below its watermark,
never a fetch minted after the notice was generated. A refused fetch batch fails closed
through `CoverRequestFailed`; a whole batch
the signed-out scheduler refuses arrives as `Error { operation: thumbnail }` and fails every
live fetch closed, since it names no attempt. Relinking a replacement engine handle retires
in-flight fetches — their old queue can never answer — and re-admits the visible ones at the
new fence with fresh tokens (decodes in the local pool survive the relink). Failures fail
the cover closed (terminal for this mount; a reload re-admits it) rather than spinning
without a timer; our own cancels and superseded generations are silent. The official tile
likewise only logs a failed fetch and keeps its placeholder (`Tiles.tsx:34-53,61-70` at
ente rev `82415edd`), retrying when `coverFile`/`isScrolling` changes where this client
waits for a reload (ledger gap). A sign-out fences
the engine one generation past the current fence whether or not any fetch is live (a
retired fetch can still have a queued answer), so late answers are dropped at drain and
can never match the next session's re-minted tokens. Each consumer fetches under its own
[`ThumbOwner`](https://github.com/Wraient/ente-rune/issues/134): the gallery timeline and
the albums overview share one engine queue without superseding or cancelling each other's
jobs, fenced per owner. Fixture covers use `JobSource::Synthetic`, the same source the
gallery's fixture tiles use. No timers exist, so an answered pool leaves nothing armed:
idle is zero frames.

## Layout

Measured grid, virtualized rows in `view`: section headers (48/44 pt),
tile rows at the official card shape (`tileWidth + 8 + 20 + 2 + 16` by
`tileWidth + rowGap`), empty sections a `no_results` status row. Columns follow
`AlbumsOverview.tsx` (140/22/24, compact 104/12/16 below the `md` breakpoint).
`Resized.width` carries the tiles' content width: the view reports the scroll viewport's
width minus the scrollbar (`AlbumsOverview.tsx:191-196`; Rune's bar is an overlay, so the
view subtracts the official 15 pt width to keep Electron's column breakpoints) and the
row's side padding, so columns divide what the tiles can actually use.

## Sort

Default `updation-time-desc` (`use-gallery-preferences.ts:29`); `AlbumsEvent::ChangeSort`
switches across all six `SortBy` orders (re-sorting and rebuilding layout rows while keeping
cover handles keyed by album id), and the view's menu surfaces the three
`CollectionsSortOptions` categories with the same defaults and click-flips-active
semantics (`SortOptions.tsx:53-62`). Within equal sort priority (favorites 8, pinned 7,
other 0, after the priority sort in `use-album-navigation-data.ts:37-40`), ids break ties.
A pinned favourite counts as pinned (7), not favourites (8): the summary assigns
`favorites` first, then the pinned magic-metadata order overwrites it with `pinned`
(`reducer.ts:1006-1017`, over priorities `collection-summary.ts:69-74`).

## Electron reference (ente rev `82415edd`)

- `web/apps/photos/src/components/gallery/sections/albums/AlbumsOverview.tsx:83-93,142-206`:
  grid, tiles, titles, counts, empty branch.
- `AlbumTile.tsx:32-118`: cover, name/count lines, badges, button behavior.
- `AlbumsNavigation.tsx` + `CollectionsSortOptions.tsx:22-58` + `SortOptions.tsx:53-62`:
  sort control.
- `web/apps/photos/src/utils/album-filters.ts:32-57`: group membership.
- `collection-summary.ts:30-41,69-119`: pseudo ids, priorities, `?? 0`, id-ordered creation.
- `NavigationFrame` / `NavigationEmptyState`: header pattern, centred `no_results`.
- `web/apps/photos/src/components/gallery/hooks/use-gallery-preferences.ts:29`: default.
- `translation.json:54-59,517,1036`: `album_overview_count`, `album_items_count`,
  `no_results`, `sort_by`, section titles.

## Intentional differences from Electron (all no-worse, still visible on one screen)

- The three filter groups render as stacked titled sections instead of one group behind
  the sidebar navigation (which does not exist yet). Same albums, same order, same counts.
- `Uncategorized` groups with the owned albums instead of a sidebar shortcut; it stays
  visible on the same screen.
- Hidden collections are excluded from the overview (their mode is a separate slice).
- Name sorting compares case-folded code points; a locale-aware collation is a gap.
- Tile presses emit `OpenAlbum`; the album page itself is a follow-up, so the press is
  recorded and the shell leaves the overview in place for now.
- Covers show the star/pin status pill; the sharee avatar stack and outgoing link badge
  (`AlbumTile.tsx:46-56,149-188`) need owner emails the query summary does not carry, so
  they are a recorded gap rather than a guessed badge.
- Gap: the official "Ente" group shows a Create-album tile and never `no_results`
  (`AlbumsOverview.tsx:81-82,169`); album creation is not implemented here, so an empty
  "Ente" section shows `no_results` until that slice adds the tile.
