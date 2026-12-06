# Albums overview

The Albums rail entry renders a sectioned album grid. Fixture [`AlbumEntry`] lists drive
it now; the engine's album query (`Command::Query(Albums)`, another agent's slice) maps
onto the same view-model type, so wiring it is a loader swap plus one shell event feed.

This PR is the headless behavior core (the viewer S4 PR-1 precedent: machine first,
views next). The follow-up adds the decode-pool services, the Rune view, the shell
wiring, the sort menu and the scenes; until then the emitted decode jobs are an ignored
service stub and tile presses have no shell effect.

## View-model input

`machine::AlbumEntry`: `id` (collection id), decrypted `name`, `file_count`, optional
`cover_file_id`, `kind` (`Favourites` / `Album` / `SharedByMe` / `SharedWithMe` /
`Uncategorized` / `Hidden`), `pinned`, and `updated_us` (`None` sorts as 0, like the
official `?? 0`). The engine slice maps its rows onto this struct and feeds
`AlbumsEvent::AlbumsLoaded`; nothing else in the feature changes. That slice owns the cover
choice and must match `findCoverFiles` (`web/apps/photos/src/components/gallery/reducer.ts:1046-1075`):
the `coverID` from public magic metadata when it is in the album, else the newest file, or the
oldest when the album sorts ascending (`asc`).

## Groups

The "Ente" section holds every displayable album, including shares in both directions, as the
official `ente` filter does (`web/apps/photos/src/utils/album-filters.ts:38-44` excludes only
system, uncategorized, quickLink, archived and empty favourites); "Shared by you" and "Shared
with you" are the `shared`/`received` subsets (`:45-57`), so a shared album lists in two
sections, keyed to one cover.

## State machine

`AlbumsState`: `Loading` / `Ready` / `Empty` / `Failed`, with an exhaustive `step` and no
wildcards. Async answers carry attempt tokens (`AlbumsLoaded`/`AlbumsFailed`) and cover
answers carry generation + token; stale ones change nothing. Retry from `Failed` returns
`AlbumsEffect::Load { attempt }` for the caller to run. Every phase carries the chosen sort,
so a list that empties or fails and then refills keeps it (Electron persists the preference,
`use-gallery-preferences.ts:28-29`). A reload bumps the cover
generation, cancels in-flight decodes explicitly, and the tail re-admits the visible
covers with a `Rebuild` so the view releases the old handles (checklist #46).

## Covers

Covers decode off the UI thread through `ente-media`'s `DecodePool` in the follow-up;
the core already owns the admission contract: covers are admitted only for albums in the
reported visible rows, reserved up front against `MAX_COVER_ENTRIES` (2048) and
`MAX_COVER_BYTES` (48 MiB, the shared active-pixel budget). Like the gallery's
`ActiveBudget::plan` (`features/ente-feature-gallery/src/budget.rs:84`), a visible set
larger than 48 MiB (4K at 2x) raises the byte cap to exactly its demand, so no visible
cover waits; entries still bound it. A cover that scrolls away while decoding moves to
`Cancelling`: the cancel is sent once, the reservation is held until the pool's single
answer for that attempt (`crates/ente-media/src/pool.rs:41`), then it can readmit. A refused submit or a
pool-budget drop fails the cover closed (terminal for this mount; a reload re-admits it)
rather than spinning without a timer; our own cancels and superseded generations are
silent. Fixture covers use `JobSource::Synthetic`, the same source the gallery's fixture
tiles use. No timers exist, so an answered pool leaves nothing armed: idle is zero frames.

## Layout

Measured grid, virtualized rows in the follow-up's view: section headers (48/44 pt),
tile rows at the official card shape (`tileWidth + 8 + 20 + 2 + 16` by
`tileWidth + rowGap`), empty sections a `no_results` status row. Columns follow
`AlbumsOverview.tsx` (140/22/24, compact 104/12/16 below the `md` breakpoint).

## Sort

Default `updation-time-desc` (`use-gallery-preferences.ts:29`); `AlbumsEvent::ChangeSort`
switches across all six `SortBy` orders (re-sorting and rebuilding layout rows while keeping
cover handles keyed by album id), and the follow-up's menu surfaces the three
`CollectionsSortOptions` categories with the same defaults and click-flips-active
semantics (`SortOptions.tsx:53-62`). Within equal sort priority (favorites 8, pinned 7,
other 0, after the priority sort in `use-album-navigation-data.ts:37-40`), ids break ties.

## Electron reference (ente rev `82415edd`)

- `web/apps/photos/src/components/gallery/sections/albums/AlbumsOverview.tsx:83-93,142-206`:
  grid, tiles, titles, counts, empty branch.
- `AlbumTile.tsx:32-118`: cover, name/count lines, badges, button behavior.
- `AlbumsNavigation.tsx` + `CollectionsSortOptions.tsx:22-58` + `SortOptions.tsx:53-62`:
  sort control.
- `web/apps/photos/src/utils/album-filters.ts:32-57`: group membership.
- `collection-summary.ts:69-119`: priorities, `?? 0`, id-ordered creation.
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
- Production (non-fixture) starts `Loading` until the engine query slice feeds
  `AlbumsLoaded`.
- Gap: the official "Ente" group shows a Create-album tile and never `no_results`
  (`AlbumsOverview.tsx:81-82,169`); album creation is not implemented here, so an empty
  "Ente" section shows `no_results` until that slice adds the tile.
