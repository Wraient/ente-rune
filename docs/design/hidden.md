# Hidden photos and albums

Interface design for hiding and unhiding photos, and for the gated
Hidden section. This PR (H0) lands only the contract later slices
build on, following the trash/archive interface (#174): the engine types
in `crates/ente-sync/src/mutate.rs` and `crates/ente-sync/src/account.rs`,
and the user-facing machines in the new `features/ente-feature-hidden`
crate. No behaviour is wired: the runner fails every
`HideFiles`/`UnhideFiles` closed (`Permanent`, syncs nothing) and answers
every `VerifyPassword` `ok: false`, until H1; no product code sends one
yet. Read paths already
exist: `Query::Hidden`, `Query::Albums { section: Hidden }`, the Hidden
pseudo summary, and the store's All/Archive/Hidden predicates, so hidden
items already leave All and search-shaped reads.

Scope, matching official and no more: hide selected photos; unhide
photos into a chosen album; enter the Hidden section (hidden-items grid
over the default-hidden album plus the list of hidden albums, each
opening to its files). Out of scope: hide/unhide one album — official
hosts it in the open album's header (`CollectionHeader.tsx:486,495`),
this app has no album page yet, so it is deferred exactly as album
archive was (ledger parity gap below; the engine
`SetCollectionVisibility` variant stays for that later work); creating
a hidden album from the overview and uploading into Hidden (official
`createHiddenAlbum`/`createHidden` — album creation itself is not built
yet, ledger gap); the app-lock PIN/biometric prompt (tracked ledger
gap; the gate here is password re-authentication, below); and hiding
from the viewer — official's viewer visibility update is only
archive/unarchive (`web/packages/gallery/components/viewer/FileViewer.tsx:1300-1337`),
and file hiding is the membership move, so no viewer Hide is wired
through `SetFileVisibility` (that would leave the file in album views).

## Reference (ente-io/ente at 82415edd)

Three different mechanisms share the word "hidden"; official keeps them
apart and so does this design.

| Concern | Official | Native seam |
|---|---|---|
| Hide photos | `hideFiles` groups the selection by each file's viewed `collectionID` and moves exactly that membership (`web/packages/new/photos/services/collection.ts:1326-1346`), skipping only the default-hidden collection itself (`collection.ts:1329`); a shared source is removed instead (`collection.ts:816`). Move posts `/collections/move-files` with keys re-wrapped under the destination (`collection.ts:447`, `encryptWithCollectionKey` `collection.ts:768`); remove posts `/collections/v3/remove-files`. Other albums' memberships of the same photo stay. | `MutateRequest::HideFiles { files: Vec<SourcedFile> }`; H1 groups by the carried source, resolves the destination, and re-wraps like `Restore` |
| Default-hidden album | `getOrCreateDefaultHiddenCollection` (`collection.ts:1254`): the user's owned `defaultHidden` album (smallest id when concurrent clients made several), else created named `.hidden` with `subType: defaultHidden, visibility: hidden` (`collection.ts:1275`); user-facing name "Hidden" by kind | Engine find-or-create inside `HideFiles` (H1); no caller data needed |
| Unhide photos | Destination selector, then `moveToCollection` (`web/apps/photos/src/components/gallery/helpers.ts:95-96`): per source collection, `moveFromCollection` to the choice. No confirmation. Only owned files are processed (`use-collection-operations.tsx` filters `userFiles`) | `MutateRequest::UnhideFiles { collection, files: Vec<SourcedFile> }`; groups by the carried source |
| Hide/unhide an album | `updateCollectionVisibility` (`collection.ts:990`): owned → private magic-metadata route, sharee → sharee route; `hideAlbum`/`unhideAlbum` act at once, no dialog (`web/apps/photos/src/components/collections/CollectionHeader.tsx:486,495`) | Deferred (no album page yet, ledger gap); engine `SetCollectionVisibility` with `Hidden`/`Visible` already routed for that later work |
| File visibility `hidden` | `ItemVisibility { visible: 0, archived: 1, hidden: 2 }` (`web/packages/media/file-metadata.ts:56`). The viewer update only archives/unarchives (`FileViewer.tsx:1300-1337`); the Hide *action* never sets it | `LibraryVisibility::Hidden` (2) added for collection visibility and legacy replica reads; no viewer Hide |
| Is-hidden test | `isHiddenCollection` (`collection.ts:1293`): owned reads private visibility, sharee reads shared visibility | Replica already stores `hidden` (`vendor/ente/photos/src/collections.rs:43`); file hidden only for its owner (`vendor/ente/photos/src/files.rs:200`) |
| Hidden screen | Pseudo `hiddenItems` ("Hidden items", default-hidden members) plus every hidden album as a card (the default-hidden summary is `hideFromCollectionBar` and filtered from the list, `reducer.ts:968-972`); opening one lists its files (`reducer.ts:861`, `album-files.ts:41`). Reached from the sidebar Hidden shortcut (`AlbumsNavigation.tsx:165`) | `Query::Hidden`; `Query::Albums { section: Hidden }` filtered to `kind != CollectionKind::Hidden` in H2; `AlbumFiles` (own-view rule already allows hidden members) |
| Actions inside Hidden | `hidden-albums` bar mode offers download, add, move (own files), unhide, trash — no archive/hide (`web/apps/photos/src/utils/file-actions.ts:133`) | H2 bar: Unhide (opens the selector) and Move to trash (the shell's existing trash file-ops path); download, add-to-album, move-to-album and create-album-in-selector are deferred parity gaps in the ledger |
| Exclusion | `hiddenFileIDs` = ids of members of any hidden collection (`reducer.ts:598-606`); a photo also in a visible album is still excluded from All (`reducer.ts:790`), Archive and search (`web/packages/new/photos/services/search/index.ts:38`), while its visible-album membership row still lists in that album (`album-files.ts:41`). Hide moving only the viewed membership is what keeps that other membership alive | Store `ALL_FILE` already excludes any hidden membership (`crates/ente-store/src/queries.rs:52`); `ARCHIVE_FILE`/`album_file` likewise |

Copy (en-US `translation.json`): `section_hidden` "Hidden" (`:671`),
`hidden_items` "Hidden items" (`:857`), `hide_collection`/`unhide_collection`
"Hide album"/"Unhide album" (`:679`), `hide`/`unhide` "Hide"/"Unhide"
(`:1034`).

Only owned files dispatch, as in trash: requests carry
`SelectionFile { id, owner_id, collection_id }` plus the signed-in
`user_id`, and only owned memberships reach Pending/effects (pinned by
`hide_files_filters_to_owned_and_sends_only_owned_files`). The carried
collection is load-bearing: selection rows are per-membership, so the
same photo selected in two albums arrives as two rows and hides from
exactly the viewed one, as official does.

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
secret enters any gate state/event/effect. The data path is in the
contract: the dialog moves its password buffer into
`Command::Account(AccountRequest::VerifyPassword { attempt, password })`
(`Zeroizing<String>`, the `AuthCommand::Password` type) and the engine
answers `Event::PasswordVerified { attempt, ok }`, which the shell maps
to `ReauthAnswered { attempt, ok, now }`; a failed answer stays
Prompting for another try, as official keeps the dialog open on a bad
password. H1 implements the command in `crates/ente-sync/src/account.rs`:
use the session's saved attributes offline
(`web/apps/photos/src/components/AuthenticateUser.tsx:35-58,71-77` at `82415edd`),
derive the KEK with Argon2id over `kekSalt` at the stored limits, then
secretbox-decrypt `encryptedKey`
(`web/packages/accounts/services/verify-master-password.ts:36-48,80-93`).
Older sessions fetch attributes from `GET /users/session-validity/v2` until the first successful online unlock. Only a password that decrypts the current session’s master key populates the cache. Later attempts work offline, including after a restart.
The app-lock prompt remains the tracked ledger gap (no app lock
exists yet); when it lands it answers the same event. Navigation away
keeps the window; sign-out forgets it (`SessionEnded`).

## Engine contract

`LibraryVisibility` gains `Hidden` (wire value 2), completing the
collection-visibility values the existing `SetCollectionVisibility` arm
already routes (owned/sharee, versioned merge, tested for archive);
album hide/unhide UI is deferred with the album page, so nothing sends
`Hidden` there in H1–H3.

New requests, one terminal reply each, caller-minted attempts echoed
(`FilesHidden`, `FilesUnhidden { collection }`):

- `HideFiles { files: Vec<SourcedFile> }` — H1 execution: group by the
  carried source collection; skip the group whose source is the
  default-hidden album; resolve that album (find-or-create,
  `POST /collections` with the master key from the session); owned
  source → move with keys re-wrapped under the destination key
  (`secretbox`, the `Restore` path); shared source → remove-files.
  Exactly the carried membership moves per file, other memberships
  stay. Replay after a partial commit recognizes completed moves: a
  group whose membership is already in the destination (checked against
  the replica at execution) is skipped, so machine `RetryRequested`
  reissuing the original memberships finishes the remaining groups
  instead of rejecting the moved one. H1 pins this with a fixture that
  fails after the first source succeeds. Batches at 1,000 like official; a failure
  stops later batches and the reply still reconciles by sync.
- `UnhideFiles { collection, files: Vec<SourcedFile> }` — H1 execution:
  group by the carried source collection (official `moveToCollection`),
  move each group to `collection` (groups already at the destination
  skip on replay, as for Hide), and clear a legacy own-file
  `hidden` visibility (`SetFileVisibility` merge to visible in the
  same request) so the file leaves the Hidden query;
  official derives hidden from memberships only, but this replica's
  `HIDDEN_FILE` also matches own-hidden legacy rows
  (`queries.rs:38`), and moving alone would strand them.

`HideFiles` deliberately does **not** set file visibility: official
hide is a membership move, and setting `hidden` on the file would
strand it in Hidden even after an unhide move.

Replies ride the existing non-evictable `Event::Mutate`; the shell
serializes hidden mutations through the same one-in-flight slot as
trash and delivers each reply only to the machine that issued it
(ownership by routing, then attempt matched there — the trash-link
contract), so per-machine attempt counters starting at 1 cannot
cross-deliver. `PasswordVerified` joins the same non-evictable
terminal set in `events.rs` (H0).

## UI machines

Executable spec: `machine.rs` types + exhaustive `step_hidden_gate` /
`step_hidden_ops` in `step.rs` (no wildcard arms). Attempt exhaustion
restores the pre-start state, as in trash.

Hidden ops (`HiddenOpsState`): `Idle`, `ChoosingDestination` (unhide
only), `Pending`, `Failed`. Hide acts at once (official has no
confirmation); unhide opens the selector. Empty owned selections are
no-ops. While `Pending`, further requests are ignored; `Failed` keeps
the exact operation for `RetryRequested`.

Gate (`HiddenGateState`): `Locked`, `Prompting`, `Unlocked`. See the
decision above. Stale dialog answers change nothing, `already_inside`
is honored only in `Unlocked`, and a backwards clock step counts as
expired. The unhide selector carries its own identity
(`ChoosingDestination.selector`); a cancelled selector's late
`DestinationChosen` changes nothing in a later selection.

## Slices (H1, H2 parallel from main; H3 merges last, after H1 and H2; ≤1,000 counted lines each)

| Slice | Files owned | Scope |
|---|---|---|
| H1 | `crates/ente-sync/src/mutate.rs`, `crates/ente-sync/src/mutate_tests.rs`, `crates/ente-sync/src/account.rs`, `crates/ente-sync/src/account_tests.rs` (new), `crates/ente-sync/src/runner.rs`, `crates/ente-sync/src/events.rs` | Real `HideFiles`/`UnhideFiles` behind a mock server: default-hidden find-or-create, per-carried-source move/remove grouping (skip default-hidden source), key re-wrap, legacy own-hidden clear on unhide, batching, partial-commit retry skip, one terminal reply each, sync-after-mutation reconcile; `VerifyPassword` execution offline (saved attributes, KEK derivation, secretbox decryption) |
| H2 | `features/ente-feature-hidden/src/screen.rs` (new), `view.rs` (new), `view_tests.rs` (new), `fixture.rs` (new), `machine.rs`, `step.rs`, `machine_tests.rs`, `lib.rs`, `Cargo.toml`, `features/ente-feature-gallery/src/selection.rs`, `features/ente-feature-gallery/src/view.rs`, `apps/desktop/src/trash_link.rs` (intent `match` arm only), `tests/visual/baselines/` | Hidden screen (Hidden items grid over `Query::Hidden`, hidden-albums list over `Query::Albums { Hidden }` filtering `kind == CollectionKind::Hidden`, album files via `AlbumFiles`), selection bar in hidden mode (Unhide opening the destination selector, Move to trash through the shell's trash path, Hide entry points in All/album/search), password dialog (secure buffer, explicit verifying phase, reveal reset per prompt, sends `VerifyPassword`); scenes registered by H3. Deferred bar actions are parity gaps in [`docs/parity/ledger.md`](../parity/ledger.md) |
| H3 | `apps/desktop/src/hidden_link.rs` (new), `apps/desktop/src/lib.rs`, `apps/desktop/src/sidebar.rs`, `apps/desktop/src/trash_link.rs` (slot/drain re-edit after H2), `apps/desktop/src/wiring.rs`, `apps/desktop/src/mock_trash_tests.rs`, `apps/desktop/src/mock_accounts_tests.rs`, `apps/desktop/Cargo.toml`, `tests/visual/baselines/` | Last, after H1/H2 merge: sidebar Hidden entry through the gate, effect draining (serialized mutations, replies routed to issuer), `PasswordVerified` routing to the gate, gallery Hide/Unhide intents, move-files/remove-files in the desktop mock, agent journey, baselines |

## Untested here

No product behaviour: the engine stub fails every hide/unhide closed
and answers every password verification `ok: false`, and no view,
dialog, scene or shell wiring exists yet (H2/H3). Transition tests pin
the pure machines; engine round-trips wait for H1's mock server.
