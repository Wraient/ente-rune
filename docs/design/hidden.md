# Hidden photos and albums

Interface design for hiding and unhiding photos and albums, and for the
gated Hidden section. This PR (H0) lands only the contract later slices
build on, following the trash/archive interface (#174): the engine types
in `crates/ente-sync/src/mutate.rs` and the user-facing machines in the
new `features/ente-feature-hidden` crate. No behaviour is wired: the
runner fails every `HideFiles`/`UnhideFiles` closed (`Permanent`, syncs
nothing) until H1, and no product code sends one yet. Read paths already
exist: `Query::Hidden`, `Query::Albums { section: Hidden }`, the Hidden
pseudo summary, and the store's All/Archive/Hidden predicates, so hidden
items already leave All and search-shaped reads.

Scope, matching official and no more: hide selected photos; unhide
photos into a chosen album; hide/unhide one album; enter the Hidden
section (hidden-items grid over the default-hidden album plus the list
of hidden albums, each opening to its files). Out of scope: creating a
hidden album from the overview and uploading into Hidden (official
`createHiddenAlbum`/`createHidden` — album creation itself is not built
yet, ledger gap), the app-lock PIN/biometric prompt (tracked ledger
gap; the gate here is password re-authentication, below), and hiding
from the viewer (the viewer's generic visibility update already fits
`SetFileVisibility`, below).

## Reference (ente-io/ente at 82415edd)

Three different mechanisms share the word "hidden"; official keeps them
apart and so does this design.

| Concern | Official | Native seam |
|---|---|---|
| Hide photos | `hideFiles` moves each owned membership into the default-hidden collection (`web/packages/new/photos/services/collection.ts:1320`); a membership in a shared collection is removed instead (`collection.ts:816`). Move posts `/collections/move-files` with keys re-wrapped under the destination (`collection.ts:447`, `encryptWithCollectionKey` `collection.ts:768`); remove posts `/collections/v3/remove-files`. Files already in the default-hidden album are skipped. | `MutateRequest::HideFiles { files }`; H1 resolves the destination and every source from the replica and re-wraps like `Restore` |
| Default-hidden album | `getOrCreateDefaultHiddenCollection` (`collection.ts:1254`): the user's owned `defaultHidden` album (smallest id when concurrent clients made several), else created named `.hidden` with `subType: defaultHidden, visibility: hidden` (`collection.ts:1275`); user-facing name "Hidden" by kind | Engine find-or-create inside `HideFiles` (H1); no caller data needed |
| Unhide photos | Destination selector, then `moveToCollection` (`web/apps/photos/src/components/gallery/helpers.ts:71`): per source collection, `moveFromCollection` to the choice. No confirmation. Only owned files are processed (`use-collection-operations.tsx` filters `userFiles`) | `MutateRequest::UnhideFiles { collection, files }`; groups by replica membership |
| Hide/unhide an album | `updateCollectionVisibility` (`collection.ts:990`): owned → private magic-metadata route, sharee → sharee route; `hideAlbum`/`unhideAlbum` act at once, no dialog (`web/apps/photos/src/components/collections/CollectionHeader.tsx:486,495`) | `SetCollectionVisibility` with `Hidden`/`Visible` (already routed in `mutate.rs`) |
| File visibility `hidden` | `ItemVisibility { visible: 0, archived: 1, hidden: 2 }` (`web/packages/media/file-metadata.ts:56`). `updateFilesVisibility` (`web/packages/new/photos/services/file.ts:51`) is the viewer/legacy path; the Hide *action* never sets it | `LibraryVisibility::Hidden` (2) added; viewer wiring reuses `SetFileVisibility` unchanged |
| Is-hidden test | `isHiddenCollection` (`collection.ts:1293`): owned reads private visibility, sharee reads shared visibility | Replica already stores `hidden` (`vendor/ente/photos/src/collections.rs:43`); file hidden only for its owner (`vendor/ente/photos/src/files.rs:200`) |
| Hidden screen | Pseudo `hiddenItems` ("Hidden items", default-hidden members) plus every hidden album as a card; opening one lists its files (`web/apps/photos/src/components/gallery/reducer.ts:861`, `album-files.ts:41`). Reached from the sidebar Hidden shortcut (`AlbumsNavigation.tsx:165`) | `Query::Hidden`; `Query::Albums { section: Hidden }`; `AlbumFiles` (own-view rule already allows hidden members) |
| Actions inside Hidden | `hidden-albums` bar mode offers download, add, move (own files), unhide, trash — no archive/hide (`web/apps/photos/src/utils/file-actions.ts:133`) | H2 selection bar modes |
| Exclusion | `hiddenFileIDs` = members of any hidden collection (`reducer.ts:598`); excluded from All (`reducer.ts:790`), from Archive items, and from the search index (`web/packages/new/photos/services/search/index.ts:38`) | Store predicates already match (`crates/ente-store/src/queries.rs:12`): `ALL_FILE`, `ARCHIVE_FILE`, `album_file` |

Copy (en-US `translation.json`): `section_hidden` "Hidden" (`:671`),
`hidden_items` "Hidden items" (`:857`), `hide_collection`/`unhide_collection`
"Hide album"/"Unhide album" (`:679`), `hide`/`unhide` "Hide"/"Unhide"
(`:1034`).

Only owned files dispatch, as in trash: requests carry
`SelectionFile { id, owner_id }` plus the signed-in `user_id`, and only
owned ids reach Pending/effects (pinned by
`hide_files_filters_to_owned_and_sends_only_owned_files`). Album
hide/unhide needs no owner filter: the engine routes owned/sharee from
the replica envelope, exactly as archive does today.

## Gating decision

Official gates *entry* to Hidden, not the data: from outside Hidden
mode, `showCollectionSummaryWithAuthentication` re-authenticates when
the last authentication is over five minutes old, and aborts the
navigation on failure (`helpers.ts:35`); inside Hidden mode it never
re-prompts (`use-album-actions.ts:54`). On desktop the prompt is the
app-lock (PIN/biometric, `app-lock.ts:729`), falling back to the
password dialog (`use-gallery-authentication.ts:24`,
`AuthenticateUser.tsx` verifying the master password locally).

Decision: **same gate, password-only prompt.** `HiddenGateState`
(Locked/Prompting/Unlocked) owns the five-minute window; the shell owns
the clock (timestamps arrive on events) and the password dialog, so no
secret enters any state/event/effect — the dialog answers
`ReauthAnswered { attempt, ok }` and a failed answer stays Prompting
for another try, as official keeps the dialog open on a bad password.
The app-lock prompt itself remains the tracked ledger gap (no app lock
exists yet); when it lands it answers the same event. Leaving Hidden
or signing out re-locks (`ExitRequested`).

## Engine contract

`LibraryVisibility` gains `Hidden` (wire value 2). That alone makes
album hide/unhide and the viewer file-visibility path work through the
existing `SetFileVisibility`/`SetCollectionVisibility` arms — versioned
magic-metadata merge, owned/sharee routing and batching are already
implemented and tested for archive.

New requests, one terminal reply each, caller-minted attempts echoed
(`FilesHidden`, `FilesUnhidden { collection }`):

- `HideFiles { files }` — H1 execution: resolve the default-hidden
  album (find-or-create, `POST /collections` with the master key from
  the session), then per replica membership: owned source → move with
  keys re-wrapped under the destination key (`secretbox`, the
  `Restore` path); shared source → remove-files. Already-hidden
  memberships skip, so a retry after a partial commit finishes.
  Batches at 1,000 like official; a failure stops later batches and
  the reply still reconciles by sync.
- `UnhideFiles { collection, files }` — H1 execution: group by source
  membership collection, move each group to `collection`, and clear a
  legacy own-file `hidden` visibility (`SetFileVisibility` merge to
  visible in the same request) so the file leaves the Hidden query;
  official derives hidden from memberships only, but this replica's
  `HIDDEN_FILE` also matches own-hidden legacy rows
  (`queries.rs:38`), and moving alone would strand them.

`HideFiles` deliberately does **not** set file visibility: official
hide is a membership move, and setting `hidden` on the file would
strand it in Hidden even after an unhide move. The default-hidden
album itself is never offered album hide/unhide in the header (its
kind forces hidden visibility in `interpret`, so unhiding it cannot
work); H2's menus simply omit it, as the pseudo summary has no header
menu in official either.

Replies ride the existing non-evictable `Event::Mutate`; the shell
serializes hidden mutations through the same one-in-flight slot as
trash and routes replies by attempt (H3).

## UI machines

Executable spec: `machine.rs` types + exhaustive `step_hidden_gate` /
`step_hidden_ops` in `step.rs` (no wildcard arms). Attempt exhaustion
restores the pre-start state, as in trash.

Hidden ops (`HiddenOpsState`): `Idle`, `ChoosingDestination` (unhide
only), `Pending`, `Failed`. Hide and album hide/unhide act at once
(official has no confirmation for any of them); unhide opens the
selector. Empty owned selections are no-ops. While `Pending`, further
requests are ignored; `Failed` keeps the exact operation for
`RetryRequested`.

Gate (`HiddenGateState`): `Locked`, `Prompting`, `Unlocked`. See the
decision above. Stale dialog answers change nothing, `already_inside`
is honored only in `Unlocked`, and a backwards clock step counts as
expired. The unhide selector carries its own identity
(`ChoosingDestination.selector`); a cancelled selector's late
`DestinationChosen` changes nothing in a later selection.

## Slices (H1, H2 parallel from main; H3 merges last, after H1 and H2; ≤1,000 counted lines each)

| Slice | Files owned | Scope |
|---|---|---|
| H1 | `crates/ente-sync/src/mutate.rs`, `crates/ente-sync/src/mutate_tests.rs`, `crates/ente-sync/src/runner.rs` (arm only if needed) | Real `HideFiles`/`UnhideFiles` behind a mock server: default-hidden find-or-create, per-source move/remove grouping, key re-wrap, legacy own-hidden clear on unhide, batching, partial-commit retry skip, one terminal reply each, sync-after-mutation reconcile |
| H2 | `features/ente-feature-hidden/src/view.rs` (new), `view_tests.rs` (new), `fixture.rs` (new), `lib.rs`, `Cargo.toml`, `features/ente-feature-gallery/src/selection.rs`, `features/ente-feature-gallery/src/view.rs` | Hidden screen (Hidden items grid over `Query::Hidden`, hidden-albums list over `Query::Albums { Hidden }`, album files via `AlbumFiles`), selection bar in hidden mode (Unhide opening the destination selector, Hide entry points in All/album/search), password dialog view; scenes registered by H3 |
| H3 | `apps/desktop/src/hidden_link.rs` (new), `apps/desktop/src/lib.rs`, `apps/desktop/src/sidebar.rs`, `apps/desktop/Cargo.toml`, `tests/visual/baselines/` | Last, after H1/H2 merge: sidebar Hidden entry through the gate, effect draining (serialized mutations, replies routed to issuer), gallery Hide/Unhide intents, agent journey, baselines |

## Untested here

No product behaviour: the engine stub fails every hide/unhide closed,
and no view, dialog, scene or shell wiring exists yet (H2/H3).
Transition tests pin the pure machines; engine round-trips wait for
H1's mock server.
