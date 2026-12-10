# Trash and archive

Interface design for moving files to trash, deleting permanently, restoring,
emptying trash, and archiving files and albums. This PR lands only the
contract later slices build on, following the upload interface pattern
(#149): the engine types in `crates/ente-sync/src/mutate.rs` and the
user-facing machines in `features/ente-feature-trash`. No behaviour is wired:
the runner answers every `Command::Mutate` with `Refused { Closed }`, and no
product code sends one yet. Read paths already exist: trash diff sync into
the replica (`crates/ente-sync/src/replica.rs:293`), `Query::Trash` /
`Query::Archive`, and the store's All/Archive predicates, so archived items
already leave All and trashed items already leave every timeline.

Scope, matching official and no more: select photos and move them to trash,
restore or delete permanently; a Trash view with Empty trash and the
days-left label; archive/unarchive photos and albums. Out of scope: hidden,
favourites, multi-device conflict UX, creating a new album from the restore
selector (official `createOnCreateForCollectionOp("restore")`).

## Reference (ente-io/ente at 82415edd)

| Concern | Official | Native seam |
|---|---|---|
| Trash sync | `GET /trash/v2/diff?sinceTime=` (`web/packages/new/photos/services/trash.ts:114`); vendored `trash_diff` (`vendor/ente/collections/src/client.rs:130`) | Already synced; mutations are followed by this diff reconciling local state |
| Move to trash | `POST /files/trash {items:[{fileID, collectionID}]}` (`collection.ts:783`), batched at 1,000 (`file.ts:19`) | `MutateRequest::MoveToTrash` carries file ids; engine resolves collections |
| Delete permanently | `POST /trash/delete {fileIDs}` (`collection.ts:801`) | `MutateRequest::DeletePermanently` |
| Empty trash | `POST /trash/empty {lastUpdatedAt}` (`trash.ts:139`); the cutoff protects files trashed after the last pull | `MutateRequest::EmptyTrash` carries no timestamp: the engine reads its own trash cursor, the same value |
| Restore | `POST /collections/restore-files {collectionID, files:[{id, encryptedKey, keyDecryptionNonce}]}` (`collection.ts:415`); keys re-wrapped under the destination collection | `MutateRequest::Restore { collection, files }`; engine re-wraps from replica keys |
| Archive files | `updateFilesVisibility(files, archived)` (`utils/file/index.ts:104`) → `PUT /files/magic-metadata` (`file.ts:86`); versioned merge over current private magic metadata | `MutateRequest::SetFileVisibility` |
| Archive album | `updateCollectionVisibility` (`collection.ts:990`) → `PUT /collections/magic-metadata` (`collection.ts:1067`) when owned, `…/sharee-magic-metadata` (`collection.ts:1119`) otherwise | `MutateRequest::SetCollectionVisibility`; engine picks the route from replica ownership |
| Visibility values | `ItemVisibility { visible: 0, archived: 1, hidden: 2 }` (`web/packages/media/file-metadata.ts:56`) | `LibraryVisibility::{Visible, Archived}`; Hidden is deliberately absent |
| Leaving All | All excludes hidden and archived files (`reducer.ts:788`); archived-file ids also cover files in archived albums (`reducer.ts:611`) | Store `ALL_FILE` predicate already matches; no UI work needed |
| Archive pseudo | Individually archived files only (`deriveArchiveItemsFiles`, `reducer.ts:851`); archived albums list in the Archived albums section | `Query::Archive` plus `Query::Albums { Archived }` already exist |
| Days-left label | Per-tile relative `deleteBy` overlay in Trash (`FileList.tsx:1215,1278`) | `TrashItem.delete_by` already returned; the T2 view formats it relative to now |
| Confirmations | Move to trash and Delete permanently ask (`dialog-attributes.tsx:5`, `use-file-context-actions.ts:76`); Restore opens the selector with no dialog (`use-file-context-actions.ts:90`); file archive acts at once; Empty trash asks and its button shows only when trash is non-empty (`CollectionHeader.tsx:354,935`) | `FileOpsState::Confirming` / `ChoosingDestination`; `TrashViewState::ConfirmingEmpty` |

Copy (en-US `translation.json`): Move to trash — title `Delete {{count}}
item(s)?`, message `This item will be deleted from all albums. You can
recover it from Trash.` (singular/plural), continue `Move to trash`.
Delete permanently — `Delete immediately?` / `Selected files will be
permanently deleted from your Ente account.` / `Delete`. Empty trash —
`Empty trash?` / `These files will be permanently deleted from your Ente
account.` / `Empty trash`.

Only owned files are dispatched (`use-selected-file-operations.ts:204`
filters `selectedOwnCount` and notes unowned files afterwards). The machine
enforces this: requests carry `SelectionFile { id, owner_id }` plus the
signed-in `user_id`, and only owned ids reach Confirming/Pending/effects
(pinned by `mixed_owner_selection_sends_only_owned_files`). The types carry
the owner now: `TrashItem.owner_id` is populated in this PR (from the trash
entry), store `File.owner_id` and gallery `Item.owner_id` are fields whose
population lands with their producers — T1 adds the store column/migration
and replica upsert, the gallery mapping already reads the field, and the
fixture library carries 0. The unowned-files note dialog stays host UI in
T4, which can compare the selection it sent against the machine's filtered
ids.

## Ownership decision

- `features/ente-feature-trash` owns the file-operations machine (trash,
  delete permanently, restore, archive/unarchive files) and the Trash
  screen machine. File archive rides here because official dispatches it
  through the same selection operation path as trash
  (`utils/file/index.ts:104-136` `performFileOp`), sharing the pending /
  failed lifecycle; splitting it into the gallery would duplicate it.
- Album archive/unarchive belongs to `ente-feature-albums`, split because
  the reachable screen does not exist yet: today the albums loader drops
  every archived summary (`loader.rs:204`) and there is no Archived section,
  so an archived album would vanish with no way back. T3a keeps archived
  albums in the loader and lists them in an Archived section, where
  Electron shows them in its `archive-albums` mode
  (`AlbumsSection.tsx:141-145`, `AlbumsNavigation.tsx:52`); only then does
  T3b add archive/unarchive actions (official header actions,
  `CollectionHeader.tsx:427-441,558`), so users can always find an album
  again before they can archive it. The engine contract is already in this
  PR.
- The Archive pseudo screen (individually archived files) is a selectable
  paged grid over the existing `Query::Archive`; slice T2 ships its screen
  machine with its view (designs-are-code), needing no new contract here.
  Its selection offers Unarchive — the only entry point, since archived
  files are hidden from All (official offers Unarchive in the archive
  pseudo-collection, `SelectedFileOptions.tsx:127,288-291`) — dispatched as
  `FileOpsEvent::UnarchiveFilesRequested` through the machine in this PR
  (stub: `archive_screen_unarchive_selection`, T2). The Trash screen
  machine is in this PR because Empty trash gives it a mutation lifecycle
  later slices must build against now.

## Engine contract

`MutateRequest::{MoveToTrash, DeletePermanently, EmptyTrash, Restore,
SetFileVisibility, SetCollectionVisibility}` in, one terminal
`MutateReply` out per request (`MovedToTrash`, `DeletedPermanently`,
`TrashEmptied`, `Restored`, `FileVisibilitySet`, `CollectionVisibilitySet`,
`Failed`, `Refused`). Attempts are caller-minted and echoed; only the reply
carrying the live attempt applies. The engine batches file lists at 1,000
like official; a failure stops later batches while earlier ones stay
committed, and the next sync reconciles. The UI machine never holds keys:
restore re-wrapping and magic-metadata version merges happen in T1 from
replica envelopes. `Command::Mutate` / `Event::Mutate` reuse the existing
placeholder seam in `mutate.rs` / `runner.rs`. `Event::Mutate` sits in the
event queue's non-evictable terminal set (`events.rs`), so a full queue can
never drop the reply a Pending/Emptying machine is waiting on. The shell
serializes mutations across both machines (one in flight at a time) and
routes each reply to the machine that issued it, since attempt counters are
per-machine.

## UI machines

Executable spec: `machine.rs` types + exhaustive `step_file_ops` /
`step_trash_view` in `step.rs` (no wildcard arms; unhandled pairs are
written out as no-ops). Attempt exhaustion restores the pre-start state
(dialog stays open, destination selector stays open, view stays ready)
rather than dropping the user's intent.

File operations (`FileOpsState`): `Idle`, `Confirming` (Move/Delete),
`ChoosingDestination` (Restore), `Pending`, `Failed`. Empty selections are
no-ops everywhere, matching `handleDeleteFiles` returning early on zero
owned files. While `Pending`, further requests are ignored; the host clears
the selection when the machine returns to `Idle` on success. `Failed` keeps
the exact operation for a fresh-attempt `Retry` or `FailureDismissed` to
`Idle`.

Trash view (`TrashViewState`): `Loading`, `Ready`, `LoadingMore`,
`ConfirmingEmpty`, `Emptying`, `Failed` (retrying first load, load-more from
its stored offset, or the empty mutation). Page answers carry the load
attempt; stale pages change nothing. `LoadRequested` during `LoadingMore`
restarts the chain at page one (the host sends it on replica sync, so pages
never mix snapshots). A failed empty retries by reloading page one, never by
resending: emptying again needs a fresh confirmation covering anything
trashed since. A successful empty reloads page one
(official navigates away from the emptied trash; reloading shows the empty
state in place — a deliberate, no-worse difference recorded here).

## Slices (each branches from main after this PR; ≤1,000 counted lines)

| Slice | Files owned | Scope |
|---|---|---|
| T1 | `crates/ente-sync/src/mutate.rs`, `crates/ente-sync/src/mutate_tests.rs` (new), `crates/ente-sync/src/runner.rs` (arm only), `crates/ente-store/src/migration_006.sql` (new), `crates/ente-store/src/lib.rs`, `queries.rs` | Real mutations behind a mock server: the six endpoints above, batching, restore key re-wrap, magic-metadata version merges, cursor-read empty, one terminal reply each; sync-after-mutation reconcile; `owner_id` column/migration backfilled from stored envelopes (memberships/trash `remote_json`) so unchanged-cursor rows keep owners; retries skip already-committed ids; admission bounds undrained mutation replies; `TrashList` carries the trash cursor and `EmptyTrash` posts the confirmed cutoff so execution deletes only what was confirmed |
| T2 | `features/ente-feature-trash/src/view.rs` (new), `view_tests.rs` (new), `fixture.rs` (new), `Cargo.toml` (UI deps) | Trash screen (paged `Query::Trash`, days-left overlay, Empty trash), confirmation dialogs with official copy, selectable Archive screen offering Unarchive |
| T3a | `features/ente-feature-albums/src/loader.rs`, `sections.rs`, `loader_tests.rs`, `sections_tests.rs` | Keep archived albums in the loader; Archived albums listing (`archive-albums` mode) |
| T3b | `features/ente-feature-albums/src/machine.rs`, `view.rs`, `machine_tests.rs`, `view_tests.rs` | Album archive/unarchive actions over `SetCollectionVisibility` |
| T4 | `apps/desktop/src/trash_link.rs` (new), `apps/desktop/src/lib.rs`, `apps/desktop/Cargo.toml`, `tests/visual/baselines/` | Selection actions, screen composition and scene registration, effect draining, agent journey. Sidebar Trash/Archive entries belong to the pending gallery navigation slice (`features/ente-feature-gallery` sidebar files); T4 only consumes its open-screen intents and edits no gallery file |

## Untested here

No product behaviour: the engine stub refuses everything, and no view,
dialog, scene or shell wiring exists yet (T2/T4). Transition tests pin the
pure machines; engine round-trips wait for T1's mock server.
