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
filters `selectedOwnCount` and notes unowned files afterwards). Parity
decision: the host hands the machine an already owner-filtered selection;
the unowned-files note dialog is host UI in the wiring slice, not machine
state.

## Ownership decision

- `features/ente-feature-trash` owns the file-operations machine (trash,
  delete permanently, restore, archive/unarchive files) and the Trash
  screen machine. File archive rides here because official dispatches it
  through the same selection operation path as trash
  (`utils/file/index.ts:104-136` `performFileOp`), sharing the pending /
  failed lifecycle; splitting it into the gallery would duplicate it.
- Album archive/unarchive belongs to `ente-feature-albums` (slice T3):
  official puts it in the album header (`CollectionHeader.tsx:427`), and
  the albums feature already owns the `archived` flag, the Archived
  section, and the owned/shared distinction that selects the magic-metadata
  route. Its machine events land in T3; the engine contract it needs is
  already in this PR.
- The Archive pseudo screen (individually archived files) is a read-only
  paged grid over the existing `Query::Archive`; slice T2 ships its screen
  machine with its view (designs-are-code), needing no new contract here.
  The Trash screen machine is in this PR because Empty trash gives it a
  mutation lifecycle later slices must build against now.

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
placeholder seam in `mutate.rs` / `runner.rs`.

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
attempt; stale pages change nothing. A successful empty reloads page one
(official navigates away from the emptied trash; reloading shows the empty
state in place — a deliberate, no-worse difference recorded here).

## Slices (each branches from main after this PR; ≤1,000 counted lines)

| Slice | Owner area | Scope |
|---|---|---|
| T1 | `crates/ente-sync` (`mutate.rs`, runner arm) | Real mutations behind a mock server: the six endpoints above, batching, restore key re-wrap, magic-metadata version merges, cursor-read empty, one terminal reply each; sync-after-mutation reconcile |
| T2 | `features/ente-feature-trash` (view) | Trash screen (paged `Query::Trash`, days-left overlay, Empty trash), confirmation dialogs with official copy, Archive pseudo screen machine + view, named scenes |
| T3 | `features/ente-feature-albums` | Album archive/unarchive machine events and header/menu actions over `SetCollectionVisibility` |
| T4 | `apps/desktop` | Selection-bar/context actions dispatching `FileOpsEvent` (owner-filtered), sidebar Trash/Archive navigation, `trash_link.rs` effect draining and `Event::Mutate` mapping, agent-drive select→trash→restore journey |

## Untested here

No product behaviour: the engine stub refuses everything, and no view,
dialog, scene or shell wiring exists yet (T2/T4). Transition tests pin the
pure machines; engine round-trips wait for T1's mock server.
