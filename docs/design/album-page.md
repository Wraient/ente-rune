# Album page (AP0)

Open a real album from Albums, Hidden, Archive or an album search hit. See its cover, name,
total and photos in saved order, change album visibility, or go back to the right list.
AP0 ships only the [transition contract](../../features/ente-feature-albums/src/page.rs).
AP3b routes overview presses through `apps/desktop/src/album_link.rs`.
Hidden **already** opens a gated file list (`hidden_link.rs:470-474`,
`hidden_load.rs:200-218,471-533`). Preserve its gate, membership-aware selection and
file actions during integration. Search currently specifies a [result grid](search.md).

## Reference

Official Ente at `82415edd`. Paths start at `web/apps/photos/src/` unless prefixed
with `web/`. In the table, G means `components/gallery/`, A means
`components/gallery/sections/albums/` and H means
`components/collections/CollectionHeader.tsx`.

| Official source and behaviour | Native seam |
|---|---|
| `pages/gallery.tsx:22-39,52-76` composes navigation and section views. `G/navigation/use-gallery-navigation.ts:36-49` derives bar mode. `A/album-files.ts:95-127` selects summaries by mode and falls back within the section. | Shell forwards the destination. Albums resolves a real id in Normal, Archived or unlocked Hidden. Pseudo timelines stay with their current features. |
| `A/use-album-actions.ts:93-135` retains the overview filter/query and returns special albums to Hidden or Archive items. `A/AlbumsSection.tsx:413-419`, `H:171-173`, `G/SectionBackButton.tsx:12-18` condition the Back button on origin. | Keep the originating overview mounted with its position. Return by section. Show the header arrow for overview and special-section entries. |
| `G/sections/search/use-search-navigation.ts:60-65` opens a collection summary. | Route album suggestions by id before issuing a generic result query. Normal search opens without an overview origin. |
| `A/AlbumsSection.tsx:353-421` switches overview to media. `components/collections/AlbumContentHeader.tsx:91-130` installs the list header. `H:120-129,171-209` renders status, name, count and actions. | Keep the header above the window, including loading, empty and failure. Count comes from the summary. At sm and wider show the summary cover tile (`H:118,174-185`, ItemCard with GalleryItemsCoverTile). |
| `A/album-files.ts:37-94` includes individually archived members, suppresses duplicates and applies saved order. `A/AlbumsSection.tsx:388-398` disables grouping for filename order. `components/FileList.tsx:284-333,373-386` groups virtual rows and inserts album empty content. | Use engine order, date groups for Date only, mounted rows and the album empty treatment. Verify shared-copy suppression separately. |
| `G/media/GalleryMedia.tsx:126-129,155-224` presents the selection toolbar and viewer list. `components/SelectedFileOptions.tsx:121-128,170-202` includes download, favourites and conditional removal. | Preserve Hidden controls. Full album selection and viewer integration remain gaps. |
| `H:523-589,597-704` distinguishes incoming, special, quick-link and owned menus. `H:427-441,486-503` sets archived, visible or hidden. `web/packages/new/photos/services/collection.ts:990-996` selects owner or sharee metadata. | `Header::allows` gates visibility commands. Owned hidden albums offer Unhide alone. Incoming hidden albums also offer Archive. |
| `H:266-280,486-503` refreshes even on failure, goes to All on hide and Hidden items on unhide. `A/album-files.ts:149-184` falls back when a summary leaves its mode. | Refresh on settlement. Archive from Normal and Hide go to All, Unarchive to Archive items, Unhide and archive from Hidden to Hidden items. |

## Data and ownership

The page belongs to `ente-feature-albums` alongside the overview. It owns destination
validation, menu policy and window transitions. The shell runs effects and composes
independent features. Shared row widgets go in `ente-ui`. Never import Gallery,
Hidden or Search into Albums.

| Action | Route to data and acceptance |
|---|---|
| Press a tile or card | Forward `AlbumsEffect::OpenAlbum` via `take_open_album`, or the gated `HiddenNavEffect::OpenAlbum`. Archive needs a reachable album strip from `Query::Albums { section: Archived, .. }`. Its file-only `Query::Archive` cannot supply albums. |
| Pick a suggestion | Search emits an open intent for `SearchMatch::Album { id, .. }` instead of `FetchResults`. Resolve Normal then Archived, never Hidden. Non-album hits retain the current path. |
| Resolve the header | Use a current section summary or walk `Query::Albums` one page at a time by `AlbumList.next_offset`, dropping unrelated rows. Require a matching id, section and live account. Project name, file_count, kind, share and sort_by into Header (`crates/ente-sync/src/query.rs:444-539`). `Header::from_summary` takes `AlbumSummary.cover` directly, just like the overview’s `AlbumEntry.cover_file_id`, including the empty fallback. Missing or failed resolution must not open files. |
| Open, scroll, retry | `Open` reads offset 0. `Read` wraps `Query::AlbumFiles { collection, limit: 256, offset }` in a `QueryRequest`. `QueryAnswer::Files` supplies id and creation time in saved order (`query.rs:571-596`, `crates/ente-store/src/queries.rs:268-294`). Keep one boxed window of at most 256 fixed-size tiles. Seek by absolute visible index, advance by actual rows received even on a short byte-capped page, stop at file_count. On failure, including a count mismatch, Retry resolves a fresh header before reading files again. Empty requires a successful empty first read and zero count. |
| Sync while open | On ReplicaSynced send `ReplicaChanged` with a fresh ticket. Drop tiles, cancel any outstanding lookup or file read and `Resolve` the same id and section from the new replica. Only the matching `Resolved` can start a new file read with its own ticket. Keep the absolute offset on refresh and retry, clamped to the last index (zero for empty). Retire on lost membership or gate. A lookup error remains retryable. |
| Back, leave or lock | `Return` restores the section. `Retire` drops the page without navigation. `Cancel` retires local interest and drains the eventual engine reply. Drop thumbnails, menu, pending lookups and focus requests on exit. |
| Archive / Unarchive / Hide / Unhide | `Change` emits `MutateRequest::SetCollectionVisibility` with Archived / Visible / Hidden / Visible respectively (`crates/ente-sync/src/mutate.rs:687-710`). No member moves. Only a matching `CollectionVisibilitySet` completes the write. Failure restores the window with an error unless sync invalidated it. In that case retain the write attempt, discard the window and resolve on failure using the newest sync ticket. The mutation dispatcher reconciles via sync even after Back or an uncertain failure, without navigating a retired page. |

Use a dedicated QueryOwner and unique generation/attempt tickets for summary reads
and windows. Match owner, ticket and query before projecting a reply. Extend the existing serializer
(`apps/desktop/src/trash_link.rs:28-49`) with an album target. Route by target and
attempt, check the collection on success and never reuse an album attempt on reopen. Settle refusal, timeout, worker failure or success
once. Logout and shutdown retire ownership. No automatic retries or idle polling.

**Hidden entry.** At `82415edd`, `G/sections/albums/use-album-actions.ts:53-64`
passes authentication only for entry from outside hidden-albums mode. The five-minute
check in `G/helpers.ts:36-55` runs on that navigation. An open album stays open,
and Back and card presses inside Hidden do not renew or expire the window.
A locked gate or ended session retires the page and its selection.

**Privacy boundary.** `album_timeline` follows current visibility (`queries.rs:12-25`).
An id alone can therefore return hidden members after sync. Fence lookup, file delivery
and thumbnail publication against replica changes and the live gate. Invalidate before
repaint, discard stale rows and resolve again. Require a race test where a normal album
becomes hidden during a read. Keep Hidden on its existing path until both this check and
its file-action journey pass.

The desktop scroll machine starts each window in `Mounting`, then tracks the first
visible tile. Crossing the bottom advances to the first visible index. Crossing the
top prepends up to half a window and restores the old first tile by its virtual row.
Sync resets tracking and restores the local scroll offset clamped by Rune. Explicit
Previous and Next actions also work when a short read has no scroll range.

## Slices

Each PR starts from origin/main after its dependencies merge. Budgets are counted
lines, excluding tests, docs and fixtures. Serialize shared registration edits. Ship
named light/dark scenes and visual-baselines workflow output with each visible change.

| Slice | Owner and budget | Acceptance |
|---|---|---|
| AP1 after AP0 | Albums `page_view.rs`, `page_layout.rs` and scene fixtures, ≤900 | Header with cover at sm+ and empty cover fallback, Back, virtual rows, filename order and loading, empty, failed and populated snapshots. |
| AP2 after AP0 | Albums `page_menu.rs` and overflow scenes, ≤650 | Role-aware visibility items, focus return, busy and failure. Exercise both inverses. |
| AP3a after AP0 | Albums `page_service.rs`, ≤900 | Resolve summaries for open, sync and retry, project the overview cover, prepare reads/writes and fence responses. Fixture engine tests cover short pages, refusal, retirement and sync races. |
| AP3b after AP1–AP3a | Desktop `album_link.rs`, `trash_link.rs`, `wiring.rs` and route registration, ≤950 | Connect overview, window, cover and tile thumbnails, overflow and Back. Forward ReplicaSynced before repaint and restore the clamped scroll position. Verify the real event path. |
| AP3c after AP3b | Desktop `hidden_link.rs`, `hidden_load.rs` and Hidden adapter, ≤850 | Reuse gated cards, retain source ids and selection actions, clear on lock. |
| AP3d after AP3b | Search suggestion transition and desktop search adapter, ≤500 | Activate normal and archived albums by keyboard and pointer. Other results unchanged. |
| AP3e after AP3b | Archive album strip and desktop archive adapter, ≤800 | Reach archived albums without search, unarchive and refresh the strip. |
| AP4 after AP3 | Agent fixtures and journey scripts, ≤400 | Drive overview → album → Back, archive → Archive → unarchive, hide → unlock Hidden → unhide, then search → album. Sync mid-scroll and check cover, title, total, offset, ordered ids, destination, logout and idle. Inspect both themes. |

## Remaining parity gaps

AP0 changes no screen. All routes above remain open until their slices land. Additional
gaps include Edit details/rename (`A/AlbumsSection.tsx:250-281`), delete with keep/delete
choices (`H:284-351`) and changing date/name direction (`H:516-520,1180-1185`).
These need distinct encrypted writes or destructive confirmation beyond the existing
visibility command. Defer description, cover editing, add photos, sharing, pin, map,
cast, leave/link actions and slideshow (`components/collections/AlbumContentHeader.tsx:91-96`,
`A/AlbumsSection.tsx:385-421,442-457`, `H:539-723`), shared-copy filtering verification,
full selection, viewer and search-origin navigation parity. Do not show inert actions.
