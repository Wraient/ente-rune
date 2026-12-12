# Settled decisions

Review bots (CodeRabbit, Greptile, Codex) and reviewers read this file. Each entry was decided with
evidence on a PR; don't re-raise it as a finding. To challenge one, show new evidence; otherwise a
finding that repeats an entry here is answered with a link to it. Authors add an entry whenever they
rebut a finding with evidence, so the next push doesn't get the same finding again.

## Parity or better in every user-visible domain (2026-12-05)

Source: owner directive, “we need to support all media that is supported in electron version.
if anything we can do better than electron in any domain not worse.” Resource savings must never
cost supported media or features. An intentional difference requires evidence that it is no worse
for the user; otherwise it is a parity gap tracked as work. A smaller implementation slice is
allowed, but does not settle a missing feature as an acceptable difference.

The previous full-cap refusal, narrower prefetch and “no user-visible loss” resend rationale are
withdrawn. [Viewer design](../design/viewer.md) specifies the replacement; the
[ledger audit](../parity/ledger.md#difference-audit-2026-12-05) records every former `Differs` row.
Auth deadlines are also gaps until slow-success reconciliation is demonstrated (#61). Existing
S3 scope deferrals below remain work, not exceptions to this rule; in particular mutual exclusion
must preserve the user's submit intent (#59).

## Converter scratch is plaintext until #62's encrypted backing lands (2026-12-06)

`ente_media::convert` writes the converter input and output as 0600 files inside a 0700,
owner-verified scratch directory, removes them on drop and sweeps leftovers at startup. This is
not crash-safe privacy: a crash can leave plaintext until the next start, and the design's
encrypted/non-persistent scratch backing is still #62 work. No production caller passes private
media to this path yet; a caller must not do so until that backing lands. This is the same
tracked gap as the slice-9 scratch decision, not a new exception.

## Baseline image converters: owner sign-off (2026-12-05)

Wraient approved bundling **libvips 8.18.7 as a helper subprocess on Linux and Windows**, and
using built-in **sips on macOS**, for HEIC/RAW/TIFF/PSD/JP2, matching Electron's converter choice
(`desktop/src/main/services/image.ts:33-61`, `desktop/scripts/vips.js:6`, official rev
`82415edd33928745d9b0ac1b2eccbe6755d7ee7d`). Native Rust decoders may replace individual formats
later where they are better. Packaging, loader coverage, thumbnail/region memory bounds and
crash-safe encrypted scratch remain implementation acceptance work under #62; approval to bundle
does not claim stock converter RSS or plaintext temp paths already satisfy that contract.

## Bounded JPEG and seekable encrypted source (2026-12-05)

The 600 MP [spike](../research/jpeg-fit-spike.md) invalidated visible-block-only progressive
replay: refinement scans need prior nonzero history. Select a headless lockstep multi-scan
row decoder with checkpoints every eight MCU rows; keep zune 0.5.15 for admitted ordinary
outputs. Drop the rc4 upgrade and coefficient-paging fallback. Background index construction
and region tiles share the serial admitted codec lane. DRI, arithmetic coding, CMYK and
orientation remain tracked acceptance work, not implied coverage.

Owner/orchestrator accepted the authenticated session-key-encrypted **encoded-source spool**
for random access (2026-12-05). Originals and spool stay ciphertext at rest; keys remain in
zeroizing memory and stale files are swept on startup. Sequential original authentication must
finish before random decode. This is encoded-byte storage, not coefficient paging. Storage
failure is recoverable, never a content diagnosis; crypto-inclusive latency remains unmeasured.

## Boot/resume wiring (S3 slice A, part of #28)

- **A presented frame, not a poll, launches the engine.** A Sol review caught that
  `Tx::request_poll` can run a same-frame follow-up poll before Rune paints anything.
  `BootState::Starting` now waits for `Tx::read_presented("auth-splash")` to report the
  splash in the last presented frame; its callback then runs `FrameDrawn` directly.
  The runtime test drives Rune's real headless runtime and asserts the first poll leaves
  `Starting`; launching on the first poll fails it. `on_frame_presented` is desktop-only,
  so the presented-frame read is the boundary every runtime has at the pinned rev.
- **Boot owns only engine lifetime.** `SignedOut`/`SignedIn` stay in the auth machine;
  the root tree is derived from `AuthState::SignedIn`. A second signed-in flag in the
  shell would be the duplicate-state bug the design forbids.
- **One engine, split handle.** `Engine` keeps the worker/profile lock;
  `EngineHandle` is the cloneable command/event side. The shell owns the engine so boot
  can precede the gallery; the gallery no longer creates a profile in `setup`, so
  scene/headless/`--fixture` runs never touch one.
- **Interactive login is slice B.** Slice A sends no auth commands. Every `Send*` effect
  is answered immediately as the terminal, non-retryable `Unsupported`, so a fresh-login
  submit never stays `Busy`/`Sending`; a test pins this. Slice B adds the zeroizing
  outbox, real `Command::Auth`/`AuthResult` mapping, typed errors, the resend timer and
  the end-to-end login. The B findings are kept on `wip/pr54-slice-b`.
- **Fixture-mode submissions terminate the same way.** A scene/headless app has no
  engine; the immediate `Unsupported` answer is the same terminal path the app uses until
  B, and the affected screen tests assert `Failed` instead of a forever-`Busy`.
- **Tagged logout and tombstone-side reporting remain #28.** Slice A has no sign-out UI
  and does not change legacy logout.


## Login wiring slice B1 (S3, part of #28)

- **Interactive login is wired end to end.** `features/ente-feature-auth/src/effects.rs`
  moves each consumed secret out of its zeroizing buffer into the engine `AuthCommand` at
  queue time; the app drains `request.rs` on each poll and sends a tagged `Command::Auth`
  with the worker generation and an absolute 45 s deadline. `link.rs` maps tagged
  `AuthResult`/`AuthChanged`/`SessionStorage`/`Error` answers back onto the machine,
  rebuilding a `Challenge`'s email/purpose from the waiting form. The 3 s resend cooldown
  is one one-shot shell wake correlated by its arming attempt.
- **A refused request is a terminal answer.** A full command queue or a stale/busy
  admission settles the attempt as `EngineError` (`Transient`/`SessionExpired`), never by
  leaving `Busy` or resend `Sending` pending. Typed backend failures keep their class;
  `TotpRateLimited` keeps the 2FA session and is retryable (official `generic_error`,
  `TwoFactorForm.tsx:37-45`), and dead-worker/panic failures stay `Other` → retryable
  `Transient`.
- **Session-save failures are `SaveFailed`.** `Fence::commit` reports a failed save after
  valid credentials as `AuthFailureKind::SaveFailed`, which the feature maps to its
  non-retryable `SaveFailed` copy. Users are not invited to retry a password the server
  already accepted; the tagged outcome settles the attempt only.
- **The auth outbox is transition-bounded, not backlog-bounded.** A CodeRabbit minor asked
  for an entry/byte cap on `LoginView::requests`. It is a one-transition outbox: `step`
  emits at most one `Send*` per event, the primary chain adds at most `Retry` + one submit,
  and the shell drains it in a loop on every poll and after every answer. A hard cap would
  have to drop a command whose attempt is owed a terminal answer, which is the stuck-Busy
  bug this slice fixes. The bound is structural: only `run_effects` can enqueue, and it
  drains in the same poll; a refused-enqueue path would need a second terminal-answer
  channel for an attempt that is already owed one. `queue_request` carries a debug assertion
  and `a_primary_chain_never_emits_more_than_one_submit` pins the transition bound; no cap
  added. Release builds rely on the structural invariant, not a runtime `assert!`.
- **Fixture-mode submits also settle.** Scene/headless apps have no engine, so a submit in
  that mode receives one terminal `Transient` refusal; the affected screen tests assert
  `Failed` instead of a forever-`Busy`. A logout request is reported as
  `LogoutNotAdmitted`, so scene runs land on the session-return dialog, not a failure
  claiming cleanup ran.
- **Secrets move at queue time.** The view owns the buffers; `run_effects` moves a password
  out of the secure `TextEdit` or a code out of `Secret` into the zeroizing `AuthCommand`,
  then `ClearSecrets` wipes the empty buffer. No secret enters `AuthEvent`, `AuthState`,
  `AuthEffect` or Debug output.
- **Passkey targets stay in `PasskeyUrl` end to end.** A CodeRabbit major on the wiring
  review showed that converting the engine's `PasskeyUrl` to `String` put a live challenge
  URL into `SecondFactorMethods`/`SecondFactorOptions`/`AuthEffect::OpenBrowser`, whose
  derived Debug printed it and whose `String` did not zeroize. The feature carries
  `ente_sync::auth::PasskeyUrl` in those types, and that wrapper implements a redacting
  Debug over its zeroizing buffer.
- **Backend error text never leaves the backend.** `AuthOutcome::Failed` carries only the
  fixed `AuthFailureKind`; `auth_backend::Failure` keeps no raw `to_string()` (reqwest
  errors include the request URL/email, serde errors echo input). Logs use the kind only.
- **A second factor settles unsupported.** A `SecondFactor` challenge maps to the tagged
  `TwoFactorUnsupported` error, which `restores_form()` returns to the password/code form
  with the user-facing copy; no `OpenBrowser` is emitted because no 2FA screen exists yet.
  Pinned by the transition and screen tests. *(Superseded by 98b: passkey-only challenges
  enter `PasskeyWaiting` and open the browser; `TwoFactorUnsupported` is removed, and an
  empty-factor challenge settles as terminal `Unsupported`.)*
- **Forgot password is reachable but unsupported.** The password screen emits
  `RecoverAccount`; `effects.rs` queues `AuthRequest::Unsupported { attempt }`, and the
  shell answers the attempt with the terminal `Unsupported` error. The `Busy` transition
  keeps the originating form, so the user lands back on the password screen (email kept,
  password cleared) with the fixed message, not an empty email screen. Recovery itself is
  a tracked ledger gap, not claimed.
- **The wiring mock's sync 404 is not a parity claim.** End-to-end tests serve only the
  accounts routes; the first sync fails visibly. Sync itself is covered by its own
  fixtures, and the orchestrator's real-account smoke run is the live check.
- **Boot fence failures and logout are wired in B2.** Startup resume maps a pending
  `Logout` fence that still cannot clean up to `AuthChanged(SignOutFailed)`; B2 renders
  the real retry dialog and wires `SendLogout` to the legacy untagged `Command::Logout`,
  including the boot-fence e2e. See the B2 section below.
- **Tagged logout and tombstone-side reporting remain #28.** B2 sends the legacy untagged
  `Command::Logout`; tagged logout and tombstone-side reporting stay under #28.

## Logout wiring (S3 slice B2, part of #28)

- **Logout is a dialog state machine on the engine's answer.** The signed-in rail's red
  **Logout** row dispatches `RequestSignOut`; `SigningOutConfirm` keeps the full session
  snapshot so Cancel is lossless. Confirm sends the legacy untagged `Command::Logout`; a
  second Confirm while `SigningOutInProgress` is ignored, and a stale untagged
  `SignOutFailed` after `SignedOut` changes nothing (the login screen ignores it).
- **The engine owns durability and cleanup on its thread.** The existing runner writes the
  #38 logout fence before revoking, then clears replica and cache through
  `profile::clear_cache` (partial-wipe failures keep the fence and report
  `SignOutFailed`) and asks the OS keyring to delete this profile's `io.ente.rune`
  session; no UI-thread I/O is added. Only the engine's `AuthChanged(SignedOut)` moves the
  UI to `Email`.
- **A keyring that cannot be opened is the one cleanup exception.** `Vault::new` treats
  `keyring::Entry::new` returning `NoStorageAccess`/`PlatformFailure` as "no keyring"
  (`crates/ente-sync/src/session.rs:130-136`); `Vault::clear` then has no entry to delete
  and still succeeds (`session.rs:596-613`). Logout therefore completes, and the fence it
  wrote makes any existing keyring credential unresumable, but that credential is not
  deleted. A delete failure after the entry opens is different: `clear` clears files, then
  errs, and logout reports `SignOutFailed` so the user can retry.
- **Failure is retryable, never "nothing was removed".** `SignOutFailed` shows the
  dialog copy and **Try again** re-sends `Command::Logout`; a boot fence failure reaches
  the same dialog. This does not claim the server was not revoked or that no local data
  was removed (the failure can follow either).
- **A refused enqueue is a separate, cancelable outcome.** `EngineHandle::send(Command::Logout)`
  can fail before the engine admits anything. The adapter reports `LogoutNotAdmitted`; the
  machine moves to `SignOutNotAdmitted`, keeps the exact session snapshot, and offers
  **Keep signed in** or **Try again**. A refused *retry* from `SignOutFailed` returns to
  `SignOutFailed` instead, because an earlier admitted attempt may already have revoked or
  cleared; Cancel is never offered once cleanup may have begun. Both confirmation buttons
  also use `press_on_return`, so Enter presses the focused button as a native dialog and
  the auto-focused MUI continue button do.
- **Dialog over content is replaced by a modal auth page.** The official confirmation and
  loading dialogs overlay the gallery; this build keeps the gallery out of the tree once
  the auth machine leaves `SignedIn`, so the 440 px dialog is the whole page. Both are
  modal and block interaction until the engine answers; no functional loss is claimed
  beyond the visible backdrop (`docs/parity/ledger.md`).
- **The entry point is in the shell chrome, not the gallery.** `chrome::sign_out` adds the
  official red Logout row to the rail bottom; it calls the auth feature's public effect
  runner, so the gallery's scrubber files and the app shell's viewer root stay untouched.

## Slice B is split by capability for the hard size gate (2026-12-05)

The full interactive-login+logout checkpoint measures 1,364 counted non-test lines against
the 1,000 budget (`BASE=d9bb3a9 scripts/guardrails.sh`). It splits cleanly on the user
capability: B1 (this PR) wires email → code → password → signed in, the resend timer, typed
failures, the effect outbox and the `BootFailed` restart. B2 (follow-up, branch
`wip/slice-b-full` locally) adds logout: `SendLogout`/`Command::Logout`, the boot fence's
real `SignOutFailed` screen and retry, the non-cancelable progress screen, passkey/recovery
command queueing and their scenes/parity rows. B2 is not stacked on B1; it starts from the
B1 merge base after this PR lands. No `size-exception` label is used.

## Loop v2: bounded review rounds, hard PR size gate, WIP limit (2026-12-05)

Owner-approved review-loop changes:

- **Bounded review rounds.** Rounds 1–2 (local or hosted) fix or rebut every CodeRabbit, Greptile and
  Codex-bot finding, minor included, and resolve its thread. After two hosted CodeRabbit review rounds
  on a PR, Critical and Major findings still block until fixed or rebutted with evidence; every new
  finding below Major from any of those bots (Minor, Trivial/nitpick, "architecture" note) is not
  fixed in that PR — it goes into one follow-up issue per PR titled
  "Follow-ups from PR #N review", labelled `review-followup`, with a checklist of thread links; each
  thread gets a reply citing the issue, then is resolved.
- **The 1,000-changed-line PR size budget is a hard gate at open.** CI fails a pull request over
  budget (`PR_SIZE_STRICT=1`) and fails closed when it cannot resolve the base or diff; local
  pre-push guardrails stays warn-only. The only escape hatch is the `size-exception` label
  (`PR_SIZE_EXCEPTION=1`) **and** a change to this file in the same diff: CI rejects a label without
  a `docs/garden/decisions.md` change. `--no-renames` counts a pure move as a delete plus an add.
- **WIP limit is orchestrator-enforced.** Originally at most ~4 open feature PRs. Raised on
  2026-12-05 by the owner to about 8 concurrent agents/PRs, because agents sat idle waiting on
  reviews. Quality gates are unchanged. Concurrent PRs must own disjoint file areas named in their
  briefs. Build contention is managed by `build-slot` (2 slots) and a shared target by default, with
  private targets for branches that change vendored crates or a first-party crate's public API
  and for every mutation run, exactly as the "Disk and machine etiquette" section of AGENTS.md
  requires.
- **Gate changes need cross-model review.** A PR that changes `scripts/guardrails.py` or the CI gate
  wiring is visible in its diff; the orchestrator's cross-model reviewer checks that the gate was not
  weakened for that PR before merge. No base-checkout machinery is added.
- **Grandfathered over-budget PRs** (opened before the gate): #43, #46, #51, #54, #55 and #56. They
  carry the `size-exception` label and need no separate entries; CI passes the PR number and
  guardrails exempts this set from the decisions-diff check. New exceptions do need an entry. Over
  budget means counted lines after the documented exclusions, not GitHub's raw additions; #52 and #68
  pass on counted lines.

## A save is fenced before writing credentials (#38)

`Vault::store` durably creates the existing per-endpoint sign-out record before
writing either backend. It removes the fence only after a persistent save's
cleanup succeeds, as the last fallible operation. Every save-path rename and
unlink is followed by a parent-directory fsync on Unix (`durable_write` /
`durable_unlink`), so an acknowledged save or fence removal survives a power
loss; a missing file is success for the unlink. Windows has no directory fsync:
metadata stays consistent, but an acknowledged rename/unlink is not guaranteed
durable across power loss. A lost fence write can leave the later credential
durable without a fence, so a restart can resume an unconfirmed save; a lost
unlink re-blocks a committed save until the next cleanup. The Unix post-unlink
restore below cannot observe a sync error on Windows because there is no
directory fsync to fail. Memory-only saves retain the fence. `save` constructs
the client before calling `store`, so a client-construction error cannot follow
this commit point. No credential format, keyring service, generation, or epoch
migration is needed. Failure also fences any previous session for this endpoint;
the next successful login clears it. Other endpoints are unaffected.

The fence's content is its durable reason. A save writes the fixed marker
`save` (`FenceReason::UnconfirmedSave`); a logout writes empty content
(`FenceReason::Logout`). Empty, unknown or unreadable content reads as
`Logout`, the pre-reason format and the fail-safe: a fence that cannot be
classified keeps the logout retry instead of admitting a login as a failed
save. A logout started over an unconfirmed save's fence rewrites it as
`Logout`. `store` never downgrades a logout fence: when one exists it keeps
that reason (and its cleanup requirement) through the save, still runs
`clear_files`, and removes the fence only after a durable successful save. A
save on an unfenced profile writes `UnconfirmedSave`. `store` on a profile
that was already fenced also finishes the file half of the old cleanup
(`clear_files`: the plaintext fallback and every `session-*.tmp` /
`signed-out-*.tmp` staging file) before writing a credential, and returns
before writing if that fails. The staging sweep always ends with a
parent-directory sync, even when it removed nothing, so a retry after an
unlink whose sync failed still makes the directory durable. It deliberately
does not retry the keyring delete: `set_password` overwrites this endpoint's
one entry, and a delete failure must not block every login on a fenced profile.

**Windows in-place fence replacement (residual).** A logout rewrites the save fence
in place. If its acknowledgement survives but the rename-replace is lost (NTFS has
no directory fsync), the older `save` marker can survive; the next start's cleanup
failure then publishes `SignedOut` (login admitted) instead of `SignOutFailed`. No
record resumes while any fence exists, so only the admission restriction is lost.
A separate logout marker with logout-wins precedence was evaluated but not adopted:
it adds a second durable marker and two-marker removal/restore logic (about 30
non-test lines plus tests) to a file already at the 800-line guardrail, and its
creation is itself not directory-durable on Windows, so a power loss can still lose
it. This is the documented Windows double-fault limitation: power loss during a
logout and a cleanup failure on the next start. (CodeRabbit review 6190235109.)

A fenced save that takes the plaintext fallback first deletes the prior keyring
entry. The failed keyring write cannot have replaced it, so committing the
fallback and clearing the fence would otherwise retain credential material with
no remaining cleanup obligation. If that delete fails (other than `NoEntry`), the
save returns before writing the fallback and the fence keeps its reason. This is
deliberately stricter than the general rule that a delete failure must not block
a login: a fallback commit would clear the only cleanup marker while retaining
the credential, so this branch fails instead.

The synchronous storage path adds no async operation, lock, timer or retry.
External auth inputs and completions still pass through `auth_execution::step`;
`Fence::commit` releases its state lock before invoking storage. The cases are:

| Exit / interruption | Restart outcome |
|---|---|
| Generation reservation fails | No new backend record; a previous session may still resume if the counter did not advance |
| Serialization, recovery-key or client construction fails after reservation | No new backend record; the advanced counter or fresh epoch already supersedes the previous record |
| Initial fence write fails | No credential was written; the advanced counter or fresh epoch already supersedes the previous record |
| Keyring write fails fatally | No credential was written and the fence stays; no resume |
| Keyring unavailable; opted-in fallback succeeds | Fence clears last; new fallback resumes |
| Keyring unavailable; fallback write/cleanup fails | Fence stays; no resume |
| Keyring unavailable; memory-only succeeds | Fence stays; no resume, current login stays in memory |
| Keyring succeeds; fallback cleanup succeeds | Fence clears last; new keyring record resumes |
| Fallback cleanup fails; rollback succeeds | Fence stays; no resume |
| Fallback cleanup and rollback both fail | Fence stays; no resume |
| Final fence removal fails before the unlink | Fence remains (including a directory at its path); error and no resume |
| Panic or process death before any new credential write | No new session to resume; old successful session or signed out, depending on durable progress |
| Panic or process death after credential write, before fence removal | Durable fence blocks every surviving record |
| Process death/panic during or after successful fence removal, before success delivery | Commit may have happened; restart may resume although the UI never confirmed login |

A failure once the fence is written leaves it; an earlier failure writes no
credential and may leave the previous session resumable or already supersede
it, depending on whether the counter advanced. The final row is the unavoidable
commit/acknowledgment window, not a returned storage error. A user can see an
interrupted login and then be signed in on the next start. The fence removal is
followed by a parent-directory fsync. If the unlink lands but that fsync fails,
`unmark_signed_out` rewrites the same reason durably before returning the error,
so a delivered failure still cannot resume; only if that rewrite also fails can
the fence be gone while the credential is durable, the documented double-fault
residual. The OS keyring's own persistence is the keyring service's contract.
Hardware or storage that violates acknowledged fsync durability is outside the
contract; no new platform durability guarantees are claimed.

A fence found at startup with local cleanup still failing reports its reason:
`Logout` becomes `SignOutFailed` (the UI retries `Logout`), while
`UnconfirmedSave` becomes `SignedOut` (a login is admitted). No credential can
resume while the fence exists. A new login's save wipes the local replica and
cache, then `store` finishes the fenced file cleanup before writing credentials
(and fails before writing if either step fails); an explicit logout is still
retried at every start. This keeps a failed save's fence from making an ordinary
login retry depend on finishing logout storage (CodeRabbit review 6185893793)
without presenting an unfinished explicit logout as a plain sign-in (CodeRabbit
review 6187962933).

The existing execution machine owns exactly-once answers: success/error settle
`Commit`/`Fail`; a worker panic settles `Fail`. Deadline or retirement before
commit prevents storage; during commit it owes the single winning answer.
Logout waits for the entered save and then fences/clears it. Shutdown retires the
consumer and joins the worker; it can discard the old reply, with restart
reconciliation as documented below (#32). Process death has no live consumer to
answer. None of these exits adds a second answer or bypasses the machine.

## The publish point is the only replica-owner writer (#47)

CodeRabbit review 6166169048 flagged that every login ran a second owner/cache pass and waited for
it. Resolved by deleting the worker's post-save bookkeeping and the fence completion latch: `save`
wipes the replica, and `Runner::auth_finished` (the publish point, before `StartSync`) is the only
writer of the replica owner and owner cache. No further change.

## The login owner pass waits at the publish point (#47)

A local CodeRabbit review flagged that `auth_finished` awaits the owner pass, so queued commands
(including logout) are not dispatched while it runs. Accepted by design: publishing `SignedIn`
before the owner write is the bug this PR fixes. After `save`'s `clear_local`, the pass is one
`INSERT OR REPLACE` for the owner row plus `enter_owner_cache` over a cache that holds only the lock
file (one `read_dir`, one `create_dir_all`, chmod); it never runs `clear_local`/`compact` (it
deliberately does not use `claim_replica`). The same disk just did the wipe and the vault save, and
the previous design made logout wait for this same bookkeeping through the fence signal. Deferring
publication behind a new wake is a separate change.

## A failed login owner pass reports and still publishes (#47)

CodeRabbit review 6167707231 flagged that if the owner task unwinds, `SignedIn` still publishes and
the next start wipes the ownerless replica and resyncs. Accepted: the vault save has already
committed, so refusing `SignedIn` would show the user as signed out while the next start resumes
the same session anyway. `save`'s `clear_local` means the replica holds only this account's data,
so the cost is a local resync, with no loss and no cross-account exposure. `lock` recovers poisoned
mutexes and both steps return `Result`, so the `JoinError` arm only defends against the
unreachable case. Returned errors report `RecordReplicaOwner`, as the base did.

## `LoginView::new` keeps empty buffers by contract (#44)

A local CodeRabbit review suggested initializing the email editor from the supplied auth state in
`LoginView::new`. Rebutted with evidence: `new` documents "empty buffers"; production constructs the
view once over `Booting`/`Email(empty)` (`apps/desktop/src/lib.rs`) and the editor feeds the machine
through `EditEmail`, so machine-held email text always originates from the editor and the editor is
never stale-empty on a populated form. Every code-scene fixture seeds the editor (`auth_scenes.rs`,
pinned by `back_from_code_scene_keeps_the_typed_email_visible`); the `code_view` helper the finding
cited is test-only. No change made.

## Token-scoped decode outcomes, not anonymous capacity (#55)

An executor must report every accepted job that ends without a `Decoded` answer as a
`Dropped { id, generation, token, reason }`; `DecodeExecutor::take_dropped` is required and
`take_freed` was removed (review 6192513827). Anonymous capacity could retry a different held
tile while the tile whose job was silently dropped stayed `Decoding` with its bytes and
reservation, closing the fetch gate while the executor was idle. The gallery retires only the
matching attempt: it releases the payload and reservation into `Deferred` (uncharged); stale
or superseded tokens change no tile; each outcome may retry one held payload. `DecodePool`,
`ManualDecodePool` and the test fakes report queued cancellations and undelivered results too,
so capacity always follows an outcome. Pinned by
`a_dropped_current_attempt_releases_bytes_and_recovers`,
`a_dropped_cancelled_or_superseded_token_changes_nothing`, and
`a_silently_cancelled_executor_job_reports_its_token`; removing the `Dropped` transition makes
the first test fail.

## Decode admission counts pending terminal outcomes (#55)

CodeRabbit discussion r4804465101: with capacity 1, repeated submit/cancel cycles each appended
a `Dropped` without draining, so `dropped` grew without bound. `Shared` now tracks `accepted`,
the jobs whose terminal outcome the consumer has not taken (queued, running, undelivered
results and drops). `submit` refuses at `capacity`; `drain`/`take_dropped` release one slot
per taken outcome, and a generation bump releases the slots it supersedes. Outcomes are never
discarded to make room. Pinned by
`undelivered_dropped_outcomes_hold_admission_capacity_until_taken` and
`undrained_results_hold_admission_capacity_until_drained`; counting only `queue.len()` makes
the first fail.

## Repeated budget drops are bounded per tile (#55)

CodeRabbit review 6194953407: a token-scoped `Budget` drop leaves the tile `Deferred` for an
uncharged refetch, so an executor that always drops drives an endless fetch/decode loop.
`Tile::budget_drops` now counts `Budget` outcomes since the last successful decode; at
`MAX_BUDGET_DROPS` (3) the tile goes `Failed`. The count resets on `Ready` and a re-mounted tile
starts at zero; other drop reasons still retire the attempt without charging it. Pinned by
`a_persistently_budget_dropping_executor_bounds_refetches_and_fails_the_tile`; removing the
bound makes the tile keep refetching instead of quiescing.

## Direct pool callers must consume both outcome streams (#55)

CodeRabbit review 6196095355 flagged that a direct `DecodePool`/`ManualDecodePool` caller can
`drain()` while ignoring `take_dropped`, leaving cancelled/dropped outcomes holding admission
slots. The requirement is now documented on `drain`/`cancel` and in `docs/design/thumbnails.md`;
`Services` is the only in-tree caller and already drains both. No behavioural change: silently
discarding the drops to free slots would reintroduce the token-outcome loss the new admission
slots exist to prevent.

## Admission headroom is checked once per pass (#55)

The final review noted the admission gate is checked once per pass, so several fetches can start
on one worst-case payload of headroom. Making it per-fetch with the 4 MiB worst case would cap a
pass at eight fetches and serialize the 5K/`MAX_PENDING` admission that the gallery's bounded
batches rely on, so the documented claim is now pass-wide: the pass starts no gated fetch when
`retained_encoded + 4 MiB` exceeds the budget, and a returned payload that still overflows
becomes an uncharged `Deferred`. This is a wording correction, not a behaviour change.

## Product rules

- **Visible thumbnails are always sharp.** The decoded-pixel target (48 MiB active, PLAN D6) bounds
  the prefetch ring, not the visible set: the visible set is bounded by window pixel area and an entry
  cap and may exceed 48 MiB on large, high-density windows. At rest, only visible tiles are held.
  Not a defect. *(docs/design/thumbnails.md; #4)*
- **The active cap scales to the visible set; it never downscales it (#10).** `target_px` is the
  displayed device edge (rounded up to a 16 px resize step, capped at the official 720 px source);
  the budget is `max(ACTIVE, visible_bytes)` with the ring taking only the remainder. On a full 5K
  viewport the visible tiles need 53.7 MiB, so decoding 347 px to fit 48 MiB would be blurrier than
  Electron's 720 px source and dropping tiles would make them vanish; the 48 MiB constant stays the
  ring target, and the scaled cap is exactly the on-screen demand. A dense 5K grid at the top of the
  timeline (91 tiles) fits 48 MiB plus one ring tile. *(docs/design/thumbnails.md; #10)*
- **Idle is zero frames** and zero periodic work (AGENTS.md "Performance").

## Known follow-ups (tracked; out of scope for other PRs)

| Issue | Topic |
|---|---|
| #10 | Cap visible decoded bytes on high-DPI/5K screens |
| #11 | Sign-out and retry actions in the desktop shell (S3) |
| #13 | Scrubber parity: year ticks, month pill, keyboard seeking |
| #14 | Scrubber drag desyncs if the window resizes mid-drag |
| #16 | Prune tiles as soon as a sync commit makes them ineligible (stale tiles after a partial sync failure) |
| #23 | A stale midnight wake after a clock jump |
| #24 | The narrow-window mobile layout |
| #17 | Keep fetched payloads when the decode pool is full (re-fetch under decoder saturation) |
| #18 | Cancel thumbnails by id set, not by global generation (visible downloads restart on Rest) |

A finding about an unchanged instance of one of these gets a reply linking the issue; don't fix it in
an unrelated PR. A change that makes one worse (e.g. raises the visible-set bytes behind #10) or adds
new code relying on it **is** a finding.

## Tracked deferrals (not exceptions)

Recorded with evidence in [docs/parity/ledger.md](../parity/ledger.md). Current auth-flow deferrals
(docs/design/auth.md §8):

- No sign-up in S3: link out to the web app.
- No custom-server field in S3 (the official app hides it behind a developer dialog); deferred to the
  settings slice.
- Resend code and code submission are mutually exclusive (the official app allows Verify during a
  resend); backend serialization only; lost submit/navigation intent is a parity gap (#59).
- Post-recovery key re-encryption is included (the password reset, §3.6), not deferred.

## Review scope

- `vendor/ente/**` is unmodified upstream code (vendor/ente/VENDOR.md); review it upstream.
- Findings about code outside a PR's diff go to an issue, not into that PR (review-checklist #21).

## Local mechanical scripts (Garden PR B)

- **Keep local tooling bounded.** The step guard enforces an immediately adjacent
  deny attribute; Clippy provides type-aware enum checks. It deliberately does
  not lex Rust or prove tuple exhaustiveness. Checklist #25 remains the review
  gate for total transition tables. Obfuscated/macro-generated steps need review,
  not an expanding hand-written Rust parser.
- **Pruning is oldest-built first, opt-in deletion.** Cargo 1.100 build hash
  directory mtimes determine order. No access-time policy, newest-per-crate
  retention, cargo-sweep fallback or second-phase heuristic is needed for a
  disposable local cache. Locks protect existing profiles; stop builds before
  deleting so new-profile creation cannot race it. Dry-run is the default.
- **Review trusted source through an allowlist.** The cross-model script rejects
  diff paths outside its source/docs allowlist and isolates OpenCode's ambient
  instructions/config instead of recursively scanning arbitrary global config.
  A small marker tripwire is defense in depth, not a general secret detector.
  Credentials must never be committed or supplied in task text. Hypothetical
  malicious local filesystem replacement/encoded credentials in trusted source
  are outside this local developer script's scope.

## Post-recovery password reset (#99)

Account recovery ends at `/change-password?op=reset` in the official app, so signing in and
opening the gallery would diverge from the only flow that re-encrypts the account key for
the new password. The reset therefore runs before the gallery: the engine keeps the
recovery sign-in's token, master key and key attributes only in memory (`FlowState::PasswordReset`),
and `AuthCommand::ChangePassword` calls the vendored `lifecycle::change_password`. That is
the same code the official web client's `changePassword` Wasm binding runs (Sensitive KDF,
`logOutOtherDevices: false`, SRP setup → update); no new derived-key or SRP protocol code
lives here. `zxcvbn-rs` 3.1.2 is a first-party UI dependency for the official strength
message and weak-password gate (the web pins zxcvbn 4.4.2, the same model). The reset
presentation has no back action, keeps both typed values while busy/failed for correction,
and clears them on success or exit. A crash after the recovery save resumes the signed-in
session only when it was persisted (keyring or opted-in plaintext fallback); a `MemoryOnly`
session is lost like any other login.

**Size exception.** The reset is one capability, so it cannot split without shipping a
dead intermediate: the engine commit marker and pending-reset flow exist only for this
screen, the `ChangePassword` machine state only answers this command, and the screen only
makes sense once the command exists. The next independent slice is settings
change-password, which has no recovery pending state. The counted lines group as 185 in
`ente-sync` (command, pending flow, runner/worker wiring), 885 in the auth feature (machine,
step, view, password modes and screen), 87 in the desktop (scenes and the updated test
harness) and 9 in manifests/scripts; each group is only testable end to end through the
loopback mock journey.

## Account recovery entry (#26)

A matching `AccountRecoveryReady` is not restricted to the password snapshot.
At official rev `82415edd33928745d9b0ac1b2eccbe6755d7ee7d`,
`web/packages/accounts/pages/recover.tsx:37-59` accepts direct recovery, sending OTT
and routing through `/verify` when no token is held. Password recovery is one
entry (`web/packages/accounts/pages/credentials.tsx:322-324,373`), not the only one.
The engine owns the verified recovery context; the feature correlates its answer
and preserves the originating form. A blanket password-only guard would reject
that official path.

## Ignored passkey OS handoffs (#26)

An ignored deep link returns only `DropDeepLink`, not `ClearSecrets`: any web page
can invoke the registered scheme, so rejecting a link must preserve the user's typed
password, code and recovery key. Accepted secret-consuming sends still precede
`ClearSecrets`; the shell routes `DropDeepLink` only to its handoff payload buffer.

## Session-storage producer split (#26)

The feature's pre-sign-in states intentionally do not buffer `SessionStorage`.
Merged [PR #27](https://github.com/Wraient/ente-rune/pull/27) changes login's `finish_login` emitter
and resume to publish `AuthChanged(SignedIn)` before the backend report, with offline
fixture tests for each producer. The feature has no shell wiring in this PR; that
wiring uses the merged producer fix. A finding that inspects this branch's unchanged
engine in isolation should be assessed with that independent PR and the §2 plan.

## Visual baselines are committed in the gate PR (visual-regression)

A CodeRabbit `major` claimed `tests/visual/baselines/` is missing from the
visual-regression branch and every Linux CI run fails on an empty baseline set. Evidence:
`git ls-files tests/visual` on the branch lists all seven committed baselines
(`albums`, `gallery-1920x1080`, `gallery-600x710`, `gallery-dark`, `gallery-empty`,
`gallery-light`, `gallery-mid`), and the workflow's compare step reads that same
directory — a fresh checkout of the branch has the inputs. The reviewer's own
`excludedBinaryFiles` listed those PNGs while claiming they are absent, so the finding
inspected the base ref, not the PR head. Do not re-raise it without checking the head.

## Auth link contrast kept at the official green (3a)

The light-theme auth link `#08c225` on white measures ~2.4:1, under WCAG 1.4.3.
It matches the official `--auth-ui-link` token
(`web/packages/accounts/components/auth/styles.ts:34`, `PhotosAuthShell.tsx:18`)
exactly, so this client keeps it for parity: the brand-green link is an upstream
design choice, not a behavior bug, and this match is not an exception to the parity-or-better rule. Revisit if upstream changes the token.

## Shutdown retires the reply consumer, not the durable session (#32)

An entered auth save may complete after teardown discards its tagged reply. This is
intentional lifecycle behavior: `Engine::shutdown(self)` consumes the old consumer;
shutdown is not logout. Runtime drop waits for blocking work before profile locks
are released, and the joined worker cannot overlap a replacement engine. The next
generation must reconcile through startup resume instead of assuming a missing
old attempt reply means no credentials were saved.

The offline restart fixture `shutdown_reconciles_entered_save_on_new_generation_startup`
verifies stop before commit entry stays signed out and stop after entry resumes the
saved session, with no stale tagged reply. Profile exclusion is also tested through
the public Engine API. See `docs/design/auth-execution.md` for the lifetime contract.

## Thumbnail per-attempt tokens (#41)

Identity is `(id, generation, token)`: every admission mints a fresh token, answers and
cancels are keyed by it, and a stale token's answer is a no-op. Settled alongside the fix:

- A stale answer never suppresses admission. `Tiles::step` admits due work after every
  event unconditionally; a no-op answer changes nothing about what `admit` does, so there
  is nothing to skip. (No separate match reporting.)
- A resize restarts replaced attempts at 0. A target-size change is an explicit reset
  (thumbnails.md invariant 5), and a `Decoding` tile already finished its fetch, so the new
  fetch is a new attempt — the same accounting as before this change.
- Resize needs no tiles-level `Rebuild`. Every resize reaches the tiles through the machine,
  which emits `GalleryEffect::Rebuild` on each path that changes the layout (`resized`,
  timeline `relayout`); a dropped `Ready` tile with no re-admission simply has no entry to
  paint. The tiles-level `Rebuild` still fires whenever `admit` inserts an entry.
- `candidates` may overshoot the ring cap within one distance step. Pre-existing behavior:
  `admit` enforces the real byte/pending budgets per tile, so extra ring ids stay `Absent`
  until capacity frees; the window list itself is not a reservation.
- Truncated overload notices carry a covered-token watermark (#41 review). `watermark` is the
  highest attempt token truncated batches cover; the gallery defers an unlisted `Requested`
  attempt only when `token ≤ watermark`. A re-admission minted after the notice has a larger
  token and is left alone, so a stale truncated notice can never defer its own replacement.
  Complete batches extend the range only for tokens the merge cap itself drops (rejected but
  unlisted); a fitting complete batch extends nothing. Pinned by
  `stale_truncated_overload_does_not_defer_the_replacement_attempt` (fails before the
  `t <= watermark` guard, passes after) and the merge test pinning `watermark` through
  truncation (`undrained_overload_notices_stay_bounded_and_say_when_they_overflowed`).
- A same-token re-request is not deduped against a winding-down cancelled job (#41
  review). The aborted completion is dropped without delivering, so deduping would leave the
  attempt queued nowhere and answered never. Aborted jobs are marked `Cancelling` in the
  active map (`JobPhase::{Running, Cancelling}`) and still count toward `MAX_ACTIVE`, but
  they no longer claim the attempt's identity. Pinned by
  `same_token_rerequest_after_cancel_is_not_deduped_against_the_aborted_ticket`.
- `Clear` always bumps the generation and fences it at the engine and the pool, even
  with no live entries (#41 review round 6163736763 — fixes the earlier "stays silent"
  rebuttal below). A dropped same-generation cancel can leave queued/running work with no
  `Requested` entry; the next (possibly empty, possibly decode-only) `Clear` carries an
  empty cancel at the new generation, which aborts the stale-generation orphans at the
  scheduler and drops their late answers at drain. The old silence argument (an orphan is
  bandwidth-only) is withdrawn: orphaned work could still start through the normal download
  path and compete for media capacity. Pinned by
  `empty_and_decode_only_clear_still_fence_the_engine_generation` (tiles: an empty and a
  decode-only `Clear` bump and emit the fence) and
  `empty_cancel_at_a_newer_generation_aborts_stale_orphans` (engine: an empty cancel at a
  new generation aborts queued + running orphans).
- Pre-PR review of the watermark round (local CodeRabbit, 11 minors): 8 fixed, 3 rebutted.
  Fixed: merged-notice coverage grows only with truncated batches and cap-dropped tokens
  (a fitting complete batch extends nothing); README retired-token wording (a dropped
  cancel's orphan still answers, so consumers must match generation and token); running
  reservations count in a `Shared`-level admission test; queued cancel pins same-id
  two-token delivery; property choice-10 keeps a live token under a stale generation;
  wrong-generation decode pinned while `Decoding`; retry test asserts each attempt below
  the cap; pending-cap test asserts the exact admitted batch. Rebutted with evidence:
  duplicate live pool submissions are unreachable (invariant 4 forbids a second `Decode`
  for one key — pinned by the duplicate-`Decode` oracle assert — and `admit` skips
  `Decoding` tiles while a duplicate `ThumbReady` is ignored); property drains may read
  the live token because `admit` mints it into state and request from one binding with
  no interleaving; stale-generation probes need no admission guard because those arms
  return before `admit`.
- A superseding re-request aborts the running same-id job before checking pending capacity
  (#41 trivial, rebutted). Keeping the old job would hold an `active` slot for work whose
  answer is unusable under token identity (accepting it reintroduces the stale-paint major),
  while aborting frees the slot for other tiles. The watermark fix above removes the
  spurious-defer churn; genuine omission retries must re-request (no answer will ever come).

## Scrubber accessibility value is inverted (#43)

The official handle exposes `scrollOffset / max * 100` (0 at the newest, 100 at the oldest,
DateScrubber.tsx:269), while ArrowUp/Left move newer and ArrowDown/Right older (DateScrubber.tsx:279-289), lowering that number. Pinned Rune maps
AccessKit Increment and Up/Right to the same positive step, so the official value makes native
Increment decrease the reading. This client keeps Electron's arrow directions and exposes
`100 - scroll%` (newest = 100), so Increment raises the value and Decrement lowers it. The
percentage is not shown to sighted users; the parity ledger records the deliberate a11y
difference. Pinned by `accesskit_increment_steps_the_slider_one_month`.

## Scrubber focus ownership and Back to top (#43)

A year button focused by pointer is not `:focus-visible`, so it must not keep the rail active
after the pointer leaves or keep Back to top hidden (FileList.tsx:931-934). The strip tracks
which descendant owns focus and whether focus is visible separately: only the slider's own
focus keeps the scroll preview, and only focus-visible (not pointer focus) keeps Back to top
hidden. Pinned by `pointer_press_on_a_year_button_focuses_it_and_seeks` and
`back_to_top_hides_while_the_scrubber_is_active_and_returns_after_leave`.

## RSS probe is diagnostic, not an allocation proof (#46)

The ignored Linux WebP RSS probe allows twice the encoded file length for encoded
Vec capacity (growth can retain roughly 1.5–2 times length), plus 1 MiB allocator
slack. This cannot discriminate every missing plane: at 1024 squared, green is N
(1 MiB) and each chroma plane N/4 (256 KiB), both within that slack. Exact pinned
codec-plane admission tests remain authoritative; no process-RSS bound is claimed.

## Viewer round-4 review rebuttals (#46)

Downgrade leaving an orphan `.viewer`: no code fix is possible in the older
binary — its startup sweep recognizes `.full`, `.part` and `.tmp`, never
`.viewer`, and it cannot be taught a layout that did not exist when it shipped.
The current head documents the rollback procedure in
`docs/design/viewer-runner.md` (finish close/startup cleanup before
downgrading; a pending sign-out's whole-cache wipe is the other recovery path).
Mutation evidence is structural: the old sweep's extension set is fixed at
`media.rs:clear_full_staging_with`, and no in-tree binary predates the layout.

Unremovable `.viewer` aborting startup: the same fail-closed class as the
existing `.full`/`.part`/`.tmp` sweep — `runner.rs` propagates that sweep's
error with `?` before resume on `main`, and the credential-clear attempt still
runs first. Degrading viewer work while serving everything else needs the sweep
moved after resume and split per file class, which changes logout and
multi-profile guarantees; that is new scope, not a review-round fix.

Size budget 2050 vs 1000 (round 6 final; +1814/−236 counted lines; the
`size-exception` label is set on #46). This diff cannot split at a capability
boundary as it stands:
- Fetch, decode handoff, deadline delivery and retirement are states of one
  `viewer_execution::Fence`/`ExecutionState` machine. `ViewerAnswer::Fetched`
  carries the `FetchedFile` lease that the same runner's decode job consumes and
  retains through decode exit; splitting fetch from decode would ship an
  unconsumed lease/cleanup half, or need a duplicate fence and a fake decode
  source that bypasses the real path.
- The plaintext lifetime fixes are the same coupling: admission's reservation
  becomes the live lease at fetch install, and decode keeps that lease through
  worker exit while the bound counts it. Cutting the PR between fetch and decode
  would break the invariant those tests pin.
- `ViewerCommand`, `Event::Viewer/ViewerProgress/ViewerWake` and `Engine::send`
  admission are one public API revision. A split needs two incompatible command
  and event revisions and two rounds of the feature-adapter migration.
- The integration tests are shared by construction: the loopback test drives
  fetch → stream decrypt → lease → native decode, and the retention/bound tests
  span fetch admission and decode exit. Splitting them duplicates the harness or
  replaces real paths with mocks.
- The `fetch | decode+wake` seam declined in round 5 was an internal code split,
  not a capability split: cutting there still duplicates the shared fence, event
  coalescing and lease registry, then rewrites them in the follow-up.
- About 358 of the 2050 counted lines are the mechanical `impl Events` →
  `events.rs` move that #51 forced to keep `lib.rs` under the 800-line file cap;
  the size metric counts both sides of a move. The feature delta before that
  merge was 1692.
`guardrails.sh` passes with a warning; the number is also stated in the PR body.

One-worker fetch-limit doc (local minor): already at
`viewer-runner.md:137-143` ("One runner-owned fetch permit ... cannot grow
the blocking queue"), so it left the NOT-done list without a new edit.

Cross-process `.viewer` names: rebutted as fixed-scope, not as impossible.
`engine.lock` drops when the engine thread ends while the process-wide lane
can still hold a lease, so a new process's sweep or fetch creation can collide
on the deterministic `{generation}-{attempt}-{file_id}.viewer` name behind
the process-local lease registry. Follow-up:
[#49](https://github.com/Wraient/ente-rune/issues/49); single-process
operation is the supported scope until it lands.

## A queued plaintext deletion is reclaimable (#46)

The lease registry separates `live` leases from `pending` deletions: only a live `FetchedFile`
protects a `.viewer` from the startup sweep, so a deletion queued with (or failing in) the cleanup
worker cannot leave an orphan that this startup skips. A deletion that fails with anything other
than NotFound keeps its pending entry, so the remaining file stays charged against the plaintext
bound until the startup sweep reclaims it; a saturated cleanup queue likewise leaves the orphan
charged. A fetch whose creation rollback cannot unlink its just-opened file transfers its
reservation to that pending set instead of releasing it. The sweep releases a pending charge when
it removes the path or finds it absent, and keeps it charged on any other removal error. Pinned by
`startup_sweep_reclaims_a_viewer_with_a_queued_deletion` (counting `pending` as owned fails it)
and `install_failure_charge_transfers_to_the_startup_sweep` (the failed install returns its
reservation, and the sweep releases the transferred charge). The cleanup checkpoint (a timed
flush job) keeps the retention test free of wall-clock polling.
Total plaintext is bounded at four live, queued or reserved files: a fifth fetch is refused
with the retryable `SendRefusal::ViewerPlaintextBound` and admitted after one lease is
released and cleaned, pinned by `viewer_plaintext_bound_refuses_and_recovers`.

## A cache wipe releases pending viewer charges (#46)

`clear_cache` (logout and account switch) and the startup staging walk call
`viewer_execution::reconcile_absent(root)`: a pending path under the root whose file metadata
is `NotFound` is released, while a path that still exists or reports another metadata error
stays charged (error is unknown, never absent). Without this, a viewer deletion that failed
with a non-NotFound error stayed charged after a later logout removed the file, and four such
charges blocked every fetch until process exit. Pinned by
`wiped_pending_viewer_charge_is_released`: a directory named `stuck.viewer` makes the cleanup
worker's `remove_file` fail and stay charged; `clear_cache` then removes the directory and must
release the charge, and an absent pending path must be released by the startup walk. Removing
the wipe reconcile fails the first assertion (1 vs 0); removing the walk reconcile fails the
second (1 vs 0).

## Fetch admission reserves its plaintext slot (#46)

The four-file bound is enforced at admission, not only observed there. `Engine::send`
reserves an owned `PlaintextReservation` from the same process-wide registry that holds the
live leases and queued deletions, under that registry's lock, so a concurrent admission
cannot pass a bound the first one will fill. The reservation travels with the fetch command
and is owned by the blocking closure: installing the created file converts it into the live
lease under the same lock (never double-counted), and a fetch that retires, fails or unwinds
before creating a file releases it from `Drop`. A retired closure keeps its slot until it
exits, so it cannot write a fifth `.viewer` beside its replacement. Pinned by
`retired_fetch_past_begin_cannot_exceed_the_plaintext_bound` (a gated blocking closure past
`fence.begin()` is retired, then a replacement arrives: 5 files without the reservation, 4
with), `retired_fetch_releases_its_plaintext_slot` (retire before creation, let the closure
exit, then a later fetch is admitted only because the slot was released) and
`installed_lease_consumes_its_reservation_once` (installation leaves the total unchanged).

The registry is process-wide, so independently locked engines would share the four slots.
Today the app hosts one profile engine per process: `apps/desktop/src/lib.rs:247` builds the
single `Gallery`, `features/ente-feature-gallery/src/lib.rs:93` creates its one `Services`,
and `services.rs:105` starts one engine from `Config::standard()`. Per-registry scoping is
therefore deferred with the rest of the process-wide viewer lane ownership; a second engine
per process is not reachable from the app.

## A refused engine command returns its ownership (#46)

`Engine::send` returns `SendRefused { command, reason }` on every admission refusal (auth payload/
results, viewer replies, viewer wakes, full/closed queue), so a refused
`DecodeSource::Fetched` keeps its `.viewer` lease and a retry does not refetch. Pinned by
`refused_decode_returns_its_fetched_lease`; dropping the command in the refusal path fails it.

## The viewer publish point rechecks visibility on the engine thread (#46)

The fetch supervisor rechecks the replica through `FetchBackend::visible`
immediately before `fence.complete`, with no await between the check and the
terminal answer, so a hide committed before the recheck is refused instead of
published. A hide committing between the check and `fence.complete` can still
publish: the store lock is released when `visible` returns, the same short
check-to-publish window as the legacy publish paths (`publish_thumbnail` at
`lib.rs:702`, `publish_full` at `lib.rs:735`), which recheck visibility on the
engine thread right before queueing their events. No async task interposes
between the check and completion; only a concurrent replica writer can. This runs
a synchronous indexed `is_visible` under the store lock on the engine thread. A
point SELECT on the local replica is microseconds against work the engine thread
already does there (timeline reads, gate accounting); moving it off-thread would
add an await and widen the check-to-publish window. The blocking worker keeps its
own post-stream gate as defense in depth. Pinned by
`publication_rechecks_visibility_after_backend_returns` (the fake verifies the
file is visible when its fetch starts, hides it as the lease returns, and the
publish-point check refuses it → `Permanent`; deleting the supervisor call
publishes `Fetched`, and a check made only before the fetch would also publish it).

## Incremental eligibility diffs retain the existing commit thread (#16)

The first local review requested moving `apply_collections` into `spawn_blocking`
because name-only updates scanned every membership. Fixed the scan instead:
readable visible collection updates do not inspect memberships; only deleted,
hidden or skipped collections enumerate the memberships whose eligibility can
change. File and trash pages probe only their changed ids through indexed lookups.
The before/after predicates run in the same transaction and return ids only after
commit. No query scans unrelated collections or the whole file library.

The existing inline SQLite commit model is retained. Moving it to a detached
blocking task requires a separate cancellation/logout ownership design; aborting
its async waiter alone could allow a commit after sign-out cleanup. That widening
is outside this issue (orchestrator scope decision).

Paired in-memory SQLite fixture on 2026-12-03, 100,000 files/memberships in one
collection, debug test profile: main's 100 name-only updates took 1.782 ms and
this change took 8.497 ms (about 0.067 ms added per update); a single file hide
took 75.766 µs versus 198.250 µs. These are one paired headless run, not an I/O or
UI latency benchmark. Large collection removals still visit their affected
memberships, as deletion already does; worst-case disk/large-deletion latency is
unmeasured and remains part of the existing synchronous commit model.

## Removal FIFO, restores and the large-collection cap (#16 review)

A committed removal may only coalesce into the event queue's tail when that tail is a
`FilesRemoved` of the same generation. A queued timeline page or `FilesRestored` is an
ordering fence: the old "find the first removal anywhere" merge could deliver a later
removal before a page read earlier, and the page would then resurrect the file. The
merge itself is one linear pass for batches over 64 ids (the reviewer's 32k + 32k case
no longer performs a billion element moves under the queue lock); small ascending pages
use binary-search insertion, which appends. Dedup is preserved and `Overflowed` is
emitted only when the unique union exceeds 65,536 ids.

The restoration path keeps a per-generation ledger of reported-removed ids in the
engine (same 65,536 cap; exceeding it emits `Overflowed` and stops restore tracking).
After each committed stage one batched visibility probe (`Store::visible_among`, a
temp-table join over the same `VISIBLE_FILE` predicate) finds the ids a restore or move
made visible again; they leave the ledger and publish `FilesRestored`. The gallery keeps
at most 4096 metadata-only tombstones per generation and re-inserts them by
`(creation_time, id)` order; a failed reload can no longer leave a restored file missing.
Tombstones survive `SyncDone` (a failed reload must not hide a restored file, and a later
sync's restore still finds them); they clear on a completed reload, a generation change or
sign-out. A file removed before this session has no tombstone and no ledger entry, so its
restore re-inserts nothing: the shell asks the gallery for a fresh synced timeline once the
post-restore reconcile sync lands (`GalleryEvent::ReloadTimeline`, PR #185 review round). No
commit moved off the engine runtime; the added work is bounded by the same caps and runs
in the existing synchronous stage.

`apply_collections` stops enumerating a losing collection's memberships as soon as the
unique affected set passes 65,536 and returns the over-cap set without probing; the
caller degrades to `Overflowed` exactly as before, but no longer walks a large collection
that cannot be reported id by id. The before/after probes are now one temp-table join per
commit instead of one prepared lookup per id.

A restore is merged into the timeline in one linear pass (existing entries win on a duplicate
id), never by scanning every survivor and inserting: 100,000 entries plus 4096 tombstones is
O(n + m), not the ~410 million comparisons the first draft performed in the event handler.
Buffered `Loading` pages hold `Item`s, so a file pruned while a retry's page load is still in
flight is tombstoned and restored into the shown list immediately, and into the buffered pages only when the
item sorts inside the already-read prefix, so the buffer stays ordered and unread suffix
entries are left to pagination. Undrained removal/restore events are bounded at 32 entries
(32 x 512 KiB payload): alternating removals and restores cannot merge without changing
their order, so an over-long run collapses to one explicit `Overflowed` marker at its oldest
position instead of growing the queue; pages keep their relative order and the gallery
reloads, so nothing is dropped silently. Only one undrained `Timeline` answer is kept:
a newer `LoadTimeline` replaces the queued page in place (the newest request wins), so
a client submitting many undrained timeline requests cannot grow the protected set.
`SyncDone` coalesces the same way: one undrained completion is kept, a newer one replaces
it with the latest `Counts`, and failures remain separate `Error { operation: Sync |
SyncWorker }` events, so a later success cannot mask an earlier error. Together these keep
the protected set constant and let media admission reopen once the queue drains.

Sign-out resets the removal ledger at the same point it clears the replica: a bounded
overflow from the previous session must not make the next session's first sync keep
ineligible tiles. `SyncDone` is published only after the store counts read succeeds; a
failed count read after committed stages leaves the ledger in place, so a same-generation
retry still probes its ids and can publish the restores, while the gallery receives the
sync error and retries.

A committing sync refreshes a `Live` gallery (2026-12-11): `SyncDone` in `Live`
or in `Failed { SyncedTimeline }` now starts the synced timeline load instead of
being a no-op, and mid-reload it marks the load to reload again on completion
(`Purpose::SyncedAgain`) rather than restarting it — timeline answers are
untagged, so a restarted load could accept the in-flight load's stale page as
its first page, while finishing the current load keeps the single outstanding
page request paired. Two gaps compounded — no sync
followed an upload (the pump never writes the replica; only a restart's startup sync
pulled the uploaded files), and the gallery ignored the `SyncDone` of any sync it had
not itself started via `Syncing`. The runner now requests a reconcile sync when upload
replies drain with a server-changing finish (`Uploaded`/`AddedToCollection`), exactly
as a successful mutation already did; the scheduler coalesces repeats. The reload
keeps the shown items (and scroll) until it completes, and a fixture library never
reloads on engine syncs. No periodic pull is added, so remote changes still wait for
the next sync that runs for another reason.

Paired in-memory SQLite fixture on 2026-12-04, debug test profile, one collection with
100,000 memberships, archiving it in one stage: before this round 491.6 ms and 99,999
reported ids (every membership enumerated, then 100k per-id probes before and after);
after 48.3 ms and 65,537 ids (enumeration stops at the cap, probes skipped, caller reports
`Overflowed`). Same ignored `issue16_benchmark` fixture, one run each, not an I/O or UI
latency benchmark. The remaining 48 ms is dominated by enumerating 65,537 rows and the
transaction itself, still on the engine runtime and still bounded by the notification cap.
- Benchmark scope-stop failure remains terminal (#53 local review, 2026-12-04).
  Do not retry probes, samples or manager stop requests automatically: the
  comparison brief requires fail-closed operation with no retries.
  `cleanup_processes` logs the exact failed unit, returns nonzero, and continues
  identity-checked helper cleanup. The `scope-stop failure rejects cleanup`
  fixture proves rejection and helper retirement, not descendant containment.
  An unacknowledged stop requires operator investigation of the logged unit;
  neither a failed row nor helper termination proves the scope is gone.

## Viewer zoom remains owned by the viewer machine (S4 PR-3a)

Pinned Rune `45e2375` supplies `ImageZoom`/`ZoomPan` widgets, but they own and mutate
independent zoom state (`crates/rune-kit/src/image_zoom/mod.rs:135-141`,
`crates/rune-kit/src/zoom_pan/canvas.rs:148-160`). Binding them would bypass
`ViewerState::step` and its padding, zoom limits and navigation reset. The viewer
therefore uses Rune's existing `El::on_drag`, `on_wheel`, `on_magnify`, press and
key primitives, emitting viewer events. Rune still owns pointer capture, click
slop, cancellation and focus. A small explicit pointer machine only translates
cumulative gesture positions into incremental pan events; it never owns zoom.

## Viewer PR-3a leftovers answered without code change (CodeRabbit round 2)

Round 2 (after the I/? and touch-cancel fixes) returned four minors, gate
`major` passed with 0 blocking. Each is answered here with evidence so the next
push does not get the same finding again.

- **Tab does not reveal hidden controls (rebutted).** Tab is outside the S4 key
  subset (`docs/design/viewer.md` "Keys": Esc, arrows, WASD/Up/Down, Z, H, I,
  F, ? — no Tab), and H is the documented keyboard reveal path. Which element
  takes Tab focus when the chrome is absent is focus-traversal parity that
  belongs to PR-3b's overlay-focus work, not this slice. No change made.
- **A tap reveal clears the fullscreen H lock (deliberate difference).**
  Correction to the earlier rebuttal: the official tap path only toggles the
  `pswp--ui-visible` class (PhotoSwipe `tap-handler.js:110-117`) and keeps the
  `areFullscreenUIControlsHiddenByShortcut` H lock; only H
  (`photoswipe-core.ts:1647-1658`, `:1784`) touches the flag and the auto-hide
  timer. Ours deliberately differs: `TapBackground` toggles visibility *and*
  (re)arms the standard three-second auto-hide (`docs/design/viewer.md`), so a
  tap always reaches the same transient-visible state instead of a second,
  sticky visible-but-locked state. Rationale: one tap semantic for all
  modalities (touch users get a transient reveal they can re-trigger; no
  hidden sixth control state), at the cost that an H-locked session resumes
  auto-hiding after any tap. Recorded in the ledger; revisit if upstream
  evidence shows taps must preserve the lock.
- **Both taps of a double-tap toggle controls (deferred).** The end state is
  correct — controls end visible and the image ends zoomed — pinned by
  `touch_double_tap_zooms_and_cancelled_drag_never_clicks` plus the new
  `mouse_double_click_toggles_twice_without_a_third_retoggle`. Suppressing the
  intermediate toggle would need a tap-delay timer (a new async gesture path
  holding the first tap past the double-tap window): follow-up scope, not PR-3a.
- **A stationary touch tap leaves auto-hidden fullscreen controls hidden
  (CONFIRMED, deferred).** Headless probe (touch Started/Ended on
  `viewer-auto-hidden`): ends `FullscreenAutoHidden` instead of revealing —
  Rune's touch-down synthetic move dispatches `PointerMoved` (reveal), then
  the release tap toggles back to hidden. The machine is correct (`Tap` on
  `AutoHidden` → `Visible`, pinned by
  `background_tap_never_creates_the_fullscreen_visibility_lock`); the
  composition breaks because the view cannot tell a touch-down move from a
  mouse hover — `Tx::touch_tap` is press-scoped, `PointerEvent` carries only
  `pressing`, touch sets no button state — so filtering the down-move needs
  Rune touch modality on move events or implicit view-side touch tracking
  (forbidden by the explicit-state-machine rule). Needs Rune support; listed
  in the PR body.

## Comparison idle interval ends at the launch deadline (#53)

CodeRabbit thread 4803914762 requested a full `IDLE_S` idle interval after mapping.
The comparison's defined endpoint remains `--idle` seconds after launch; startup
and discovery therefore reduce the post-map CPU interval. Requiring another full
`IDLE_S` would change that measurement. All timestamps now use CLOCK_MONOTONIC;
we reject baselines later than deadline minus one second and idle intervals below
one second, and report CPU duration and observation completion separately.
The near-deadline and distinct-observation fixtures pin rejection/reporting.
No sample retries are added, and runtime results remain unmeasured.

## Viewer review deferral: thumbnail restore on window entry (S4 PR-3a round 3)

A local CodeRabbit review noted that `trim_thumbs_to_window` discards an
out-of-window slide's thumbnail at open, and navigation to that slide before
its full image is ready shows no placeholder until a timeline sync resupplies
thumbs. Restoring it on entry would need a gallery/engine fetch-by-id effect —
a new async path owned by PR-2's gallery wiring, not this slice (the design
deliberately keeps thumbnails flowing in through timeline updates, which is
also what trims them back into the window). Deferred to the gallery wiring
follow-up; the placeholder path itself stays covered by the grid-thumb scenes.

## Viewer fullscreen is wired to the window (S4 PR-3a merge round)

CodeRabbit Major r4810264487: the toolbar Fullscreen button and the F key
showed fullscreen chrome while the window stayed windowed. The first fix
gated the control on a false premise ("no window-fullscreen request at this
rev") — Rune rev `45e2375` does expose one: `Tx::set_full_screen` /
`Tx::toggle_full_screen` (`crates/rune/src/el/tx/window.rs`), OS-confirmed
via `Cx::is_full_screen` (`runtime/cx.rs:456`; `Runtime::set_full_screen`
for headless). The gate is reverted; the control is wired instead:
`ViewerView::input` forwards the machine's `SetFullscreen` to the window,
and a `WindowFullscreenSync` machine (`Unseen`/`Assumed`/`Synced`, total
`step_sync`, no wildcards) folds every OS report into polled reconciliation
at the head of `input`/layout. Opus's review asked for an explicit machine
rather than the two-`Cell` encoding; the `Requested` example variant was
deliberately omitted — a denied request has no verdict signal at this rev,
so suppressing the follow-up while "in flight" would leave refused chrome
stale indefinitely, and the level-triggered poll converges both confirmation
and refusal (same-turn flicker is bounded by the frame rate and self-corrects).
`Assumed` holds fixture chrome without a window: unconfirmed reports never
dislodge it, so interactive fixture tests stay stable. `app_poll`/desktop
`view` cannot host the converge point (no `Cx`/no `&mut`+`tx` there), so
`input`/layout own it; the idle test still passes (no transitions, no
Rebuild churn). `key` reconciles before reading the chrome, so Esc after an
unconfirmed request (or a lapsed OS exit) closes instead of re-requesting
fullscreen. Esc in fullscreen exits first per
`FileViewer.tsx:1219-1225` (second Esc closes). Pinned by
`step_sync` unit tests (every state × event pair),
`zoom_button_visible`/`dims_over_limit` unit tests (M11),
`fullscreen_request` unit tests, plus desktop
`fullscreen_button_and_key_request_the_window`,
`os_confirmed_fullscreen_updates_the_chrome`,
`os_initiated_exit_is_reflected`, `opening_into_fullscreen_converges`,
`refused_fullscreen_request_reverts`, `escape_exits_fullscreen_before_closing`
and `escape_after_unconfirmed_fullscreen_closes`.
The one-line `tx.set_full_screen`
forward is headless-unobservable (headless drops window requests by design)
and stands review-verified against Rune's documented example. Toolbar
baselines regenerated for the restored button.

## 2026-12-05 — A dropped upload cannot certify a retained preview (#87)

Completion belongs to the upload whose texture is accepted. When a sharper retained bundle
causes a smaller Complete upload to be released, keep refinement pending rather than borrow
that completion flag. This conservative rule also keeps a previously complete retained view
pending after a dropped smaller result; it remains mounted and sharp. A future coverage-reuse
optimization may carry explicit provenance, tracked with the remaining #82 work.

## Size exception: agent driver PR1 (virtual clock, mock mode, assertions)

Agent driver: size exception — orchestrator-approved; the protocol, driver and run loop
are one capability that cannot be exercised separately.

PR1 of the `--agent` driver lands at ~2,233 counted lines against the 1,000 budget (local
guardrails warns; CI needs the `size-exception` label plus this entry). It cannot split
at a capability boundary:

- The counted bulk is one capability in four modules: `apps/desktop/src/agent/driver.rs`
  (~770 lines: the `Driver` session and command dispatch), `apps/desktop/src/agent/seed.rs`
  (~110 lines: the explicit `SeedState` machine, split out by the 800-line file cap),
  `apps/desktop/src/agent/protocol.rs` (~595 lines: key parsing, secret validation,
  assertion matching, run-dir evidence) and `apps/desktop/src/agent/mod.rs` (~246 lines:
  explicit `RunLoopState` machine and run loop). Each command is 5–30 lines; no command works
  without the session setup (engine start, gallery link, secret snapshot, run-dir
  evidence), and the split is purely the 800-line file cap — the two halves call each
  other constantly and would land dead separately.
- Mock mode (`MockSync::EmptyLibrary`, the reseed on first `SignedIn`) is the same
  session setup with a different `Config`: landing the driver without it ships a CLI
  that can only run against the real profile, which the brief forbids touching, and
  landing the mock without the driver ships unused code (the loopback server's only
  other consumer is `wiring_tests`).
- The remainder (~300 lines) is the option parsing (`options.rs`), the `lib.rs`/`main.rs`
  hook, `scripts/agent-drive` and the AGENTS.md pointer — all required to invoke the
  driver at all.
- The capability split already happened: PR2 takes real-clock mode, the `metrics`
  command and the CI wiring. The residual ~1,022 lines over budget are dispatch arms,
  redaction guards, the explicit `SeedState`/`RunLoopState` total tables and zeroizing
  `Secret` plumbing, not a separable capability; trimming them further would golf the
  code (duplicate match arms, abbreviated diagnostics) against review-checklist #25's
  total-transition-table spirit. The post-merge growth over the original ~1,168 estimate
  is the 2FA-mock merge (combined `MockSync` + `SecondFactorMode`), the review round-1
  hardening (evidence redaction, fail-closed secrets, run-dir hardening, teardown and
  hit-testing), and the compliance hardening above.
- Round-2 (review round 2, 13 threads): +127 counted lines (2,022 → 2,149), all
  fix-required: single-reader stdin, BrokenPipe-only quiet exit, exact OTP-box keys with text-lookup exclusion and skipped failure snaps,
  component-wise run-dir checks with `O_NOFOLLOW` opens and staged `final.json`,
  empty-object/empty-needle rejection, drag `verify_hit` with fraction-first finite
  steps, `SignOutNotAdmitted` as signed-in, wrapper reply validation and quit checks,
  plus `protocol_tests.rs` split out so `protocol.rs`/`driver.rs` stay under the
  800-line file cap. Follow-up #128 tracks gallery scroll-restore on mount.
- Round-3 (final fix round, 5 items): +84 counted lines (2,149 → 2,233), all
  fix-required: system-ancestor symlink tolerance (pure `system_symlink` rule
  plus a live-ancestor test, so macOS `--run-dir "$(mktemp -d)"` is accepted
  while planted links stay refused), the planted-symlink transcript test gated
  on unix, Windows stage-then-rename evidence and transcript pre-check via
  test-pinned `std` helpers (unix `O_NOFOLLOW`/0600 claims narrowed to unix),
  and drag/wheel delivery asserted through the presented scroll position with
  the recorded-input test fields removed. Mutation-verified: a false rule, a
  false wiring check, a write-follows-link `write_private_std`, a pre-check-less
  transcript open, and dropped pointer/wheel delivery each fail their test.
## Viewer slice 3: documented compositor and bounded broker first (2026-12-05)

Source: approved slice-3 scoping; pinned Rune source/API audit in
[viewer-broker.md](../design/viewer-broker.md). Land the executable broker/lease/runner boundary
without editing #56's now-merged view/reconciliation/desktop files, then independently land the
compositor and wiring after their prerequisites. Each PR stays below 1,000 counted lines unless explicitly excepted below.
Rune's ordinary Pixels path retains CPU RGBA and has no per-image acknowledgement/refusal;
its documented Compositor/effect-slot/encoder-completion APIs allow an app-owned tiled texture
renderer with GPU-only retention and retirement acknowledgements. Use that supported extension;
no upstream missing-contract issue is required for this route. Do not claim actual GPU parity
until its adapter, resource peaks, device-loss and cross-platform fixture journeys are verified.

## Viewer upload broker: size exception — this PR, feat/viewer-upload-broker (2026-12-06)

Orchestrator-authorised exception under the owner’s delegated size authority for this one
reservation/ownership/publisher capability: 1,500
counted changed lines (tests, fixture and docs excluded). Keep the broker, move-only leases,
resize gate and ordered runner publication together. Separating the review fixes from this
boundary would land a broker with known Major accounting and self-wakeup bugs; stacking is
forbidden. The dependency graph and smaller next capabilities (compositor, then desktop wiring)
remain in [viewer-broker.md](../design/viewer-broker.md). The approved honest total includes the livelock repair and hosted round-one ownership fixes:
runner-scoped teardown, explicit abandonment, panic settlement (including owner disposal during an existing unwind), completed-upload suppression,
incompatible-coverage preview preservation, retired-target resize validation, terminal-retained reconciliation before replacement coverage,
current-first reservation dispatch after a capacity release, settlement of a completed or abandoned texture before its invalidation can
start a replacement reservation, and one abandonment record per outstanding lease rather than per source generation.
These repair the same admission/ownership capability; splitting would expose its known Major
accounting paths. The exception does not extend to the later slices. Add the `size-exception` PR label.

## Viewer 3b-lite: fenced abandonment teardown (2026-12-07)

viewer-broker.md:58-60 asks the host to tear an abandoned texture's device generation down
before `release_gpu(&ack)`. The host cannot make Rune drop its device, and does not need to: wgpu
keeps a dropped texture alive until the submitted commands that use it finish, so the
`on_submitted_work_done` fence of the next frame proves no command still references it. The
host acks after that fence and keeps every other owner. Retiring live textures and discarding the
in-flight replacement as well (the first draft) left the photo in `Recoverable` with nothing
drawn, contradicting viewer-broker.md:153-156; `abandoned_preview_keeps_the_in_flight_replacement`
pins this. A real device loss still goes through Rune's `release_gpu`, which completes every
owner at once. Revisit if a backend is found that frees a dropped texture before its commands
complete.

## Viewer 3b-lite: device-key change waits for the old device (2026-12-07)

A local CodeRabbit round asked `FitCompositor::render` not to wait for the old device when the
`DeviceKey` changes without `Compositor::release_gpu`. Kept, with evidence: Rune calls
`release_compositor_gpu` on every device drop and loss (pinned Rune 45e2375
`overlay/gpu_loss.rs:113-132`, `overlay/surface.rs`), and `compose.rs:53` names an overlay moved to
another GPU as the only other key change. ente-desktop attaches no overlay, so the branch is
unreachable today. If it is reached, the old device is healthy and its last submission is at most
one frame of work, while refunding its leases without that wait (the first draft) lets the broker
admit replacements against memory the old device still holds. Revisit with a non-blocking
old-device registry if an overlay ever hosts the viewer.

## Viewer 3b-lite: decode scratch and native Metal allocation stay upstream (2026-12-07)

Two local CodeRabbit Majors on the Fit host are not fixed in this PR:

- **JPEG decoder scratch.** `WORKSPACE` reuses ente-media's audited peak (RGBA cap plus buffered
  input); `full_decode.rs:6` already records that JPEG scratch is outside `max_alloc`. That gap
  belongs to `ente_media::full::decode_full`, which the existing full-image lane calls with the
  same caps, so a host-side constant here could only guess at it. It stays with the decoder
  memory work in #57, where the codec audit names its scratch.
- **Native Metal allocation panics.** The Fit upload captures wgpu OutOfMemory and Validation
  scopes, so allocation failures on wgpu backends refuse placement. Whether Rune's native Metal
  device can panic on allocation before a scope sees it is a framework question; per AGENTS.md
  ("Framework bugs are fixed in Rune first") it is raised with Rune, not worked around here.

## Viewer 3b-lite: feature jobs share the auth worker (2026-12-07)

The engine pool has two workers (`lib.rs` `max_blocking_threads(2)`). `Command::Blocking` jobs
run one at a time on the worker auth work already holds through `auth_blocking`, so logout's
sign-out record and the engine's other blocking steps always find the second worker (CodeRabbit,
PR #118 round 1). A second job waits for that worker instead of being refused: the viewer's broker
admits one decode at a time, and its next job can arrive while the previous one is still exiting.
The cost: an auth command that arrives while a decode runs is refused `Busy` (a transient error the
user can retry). Auth commands run while signed out and decodes while signed in, so they meet only
in the moment after a logout.

**Size exception (PR #118).** Before the round-1 review fixes the PR counted 999 lines; the shared
worker, its refusal unwind boundary and their docs bring it to 1,013. The fix changes the lane
that the same PR introduces, so it cannot land separately. Moving `Runner::new` into
`runner_viewer.rs` to keep `runner.rs` under the 800-line cap after the #108 merge counts 32 more
(1,045). Trimming already-reviewed code to fit
would churn lines the pending cross-model review has to re-read. Labelled `size-exception`.

## Engine read queries: size exception — this PR, t3/engine-queries (2026-12-07)

Orchestrator-authorised exception under the owner’s delegated size authority for the engine
read-query capability: 1,733 counted changed lines (tests, fixtures and docs excluded). Keep the
migration-5 trash-key columns, the public `Command::Query`/`Event::QueryAnswer` API, the store
read predicates, the runner admission/retirement and the album/archive/hidden/trash/details
semantics together: the albums, archive and gallery agents are about to build on this exact API,
and splitting the schema or the event shape from the predicates would land consumers against an
old replica schema or silently missing fields. The Electron-parity fixes in review round one
(section filtering, archived-in-album counts, hidden-member exclusion, real paging, typed
failures and byte bounds), review round two (store input-byte bounds, section-scoped
album stats, numeric file-name collation, non-wrapping pagination, the unjoined-result admission
bound and one trash page order) and review round three (caller-recognizable answer identity and
publishing FileDetails availability without blocking the dispatch loop, with its pins) are the same capability,
not separate features. Follow-ups explicitly
outside this PR are listed in [engine-queries.md](../design/engine-queries.md): FileDetails
owner/uploader and original EXIF, a durable deleted-collection key table, the migration-5
rollback note, and a barrier sign-out test. Add the `size-exception` PR label.

## 2026-12-06 — `ente-video` FFmpeg gating, safe AVIO, and licensing (slice 3)

- **Zero-`unsafe` custom AVIO via `ffmpeg-next` 9.1.0 `StreamIo`:** `ffmpeg-next` 9.1.0 ships safe
  `StreamIo::from_read_seek` + `format::input_from_stream_with_interrupt`, owning both the
  `AVIOContext` and the boxed `Read + Seek + Send` stream (`src/format/context/stream_io.rs`).
  `crates/ente-video` keeps `#![forbid(unsafe_code)]` at its root with no `unsafe` exception.
- **Linux-gated FFmpeg dependency until slice 8:** `ffmpeg-next` is scoped under
  `[target.'cfg(target_os = "linux")'.dependencies]` in `crates/ente-video/Cargo.toml`, while
  non-Linux targets compile `worker::Backend` returning `VideoError::UnsupportedPlatform`. This avoids heavy
  vcpkg/Homebrew FFmpeg setup on `windows-latest`/`macos-latest` CI until slice 8 bundles
  per-OS FFmpeg binaries. The state machine and bounded queue compile and pass unit tests on all
  platforms; `.github/workflows/ci.yml`'s `linux` job installs `libavcodec-dev`,
  `libavformat-dev`, `libavutil-dev`, `libswscale-dev`, `libswresample-dev`, `libclang-dev`, and
  `ffmpeg` so all real-media tests run in Linux CI.
- **License compatibility:** `ente-rune` is `AGPL-3.0-only`. Dynamic linkage against system
  FFmpeg on Linux (GPLv3 or LGPLv2.1+) is compatible; slice 8's bundled FFmpeg builds must use
  LGPLv2.1+ or GPLv3 (`--enable-version3` if GPL), never GPLv2-only.
- **Core vs follow-up split (slice 3a vs 3b):** This PR ships the core decode engine
  (crate/CI/guardrails wiring, `DecoderState` machine, bounded queues with reader-disconnect
  unblocking, `MAX_LIVE_WORKERS = 16` admission cap + bounded 500 ms `stop()`,
  open/metadata/rotation, sequential NV12 + 48 kHz PCM decode, pause/stop/EOF drain) within the
  1,000-line PR budget. Accurate keyframe seek, seek-epoch queue fencing, `EngineConfig`,
  `VideoColor`/`ColorMatrix` (BT.601/BT.709/full-range), `sample_aspect_ratio`, and
  `is_10bit`/`pixel_format` sit on `wip/video-decode-full` for the immediate slice 3b follow-up PR
  before viewer rendering integrates NV12 shaders in slice 4.

## Albums overview core: size exception — PR #119, feat/albums-overview-2 (2026-12-07)

An exception granted by the orchestrator under the owner's delegated size authority. The core
stood at 999 counted lines when the cross-model review returned one Major (a reload dropped
painted covers) and eight sub-Major findings, all in the same state machine. Their fixes take it
to 1,185. They cannot land separately: shipping the core without them would merge a known Major,
and the reload, attempt, sort and visible-window fixes all change the same `step` transitions and
its exhaustive transition table. The hosted round 1–2 fixes (admission split into
`admission.rs`, settled-list fencing, reload cover hygiene) bring it to 1,257. The exception does not extend to the albums view/scenes
follow-up. Add the `size-exception` PR label.

## Upload effect runner: size exception — PR #135, feat/upload-runner (2026-12-08)

An exception granted by the orchestrator under the owner's delegated size authority, at 2,300
counted lines. The runner is one boundary: injected seams (transport, source, spool, store,
metadata, thumbnail), move-only artifact bundles, admission bounds, publish-after-worker-exit and
panic containment. Every effect of the slice-1 machine needs it to execute. No two-way split fits
the budget (each half is about 1,100), and a three-way split would land seams with no runner to
exercise them, so the halves would be reviewed against fakes twice. The code lives entirely in
`crates/ente-upload` and touches no other crate, so review risk stays contained. The owner's
2026-12-08 direction to build fast weighs against a multi-PR split here. Wiring into `ente-sync`
and the app is the next slice and gets no exception. Add the `size-exception` PR label.

## Viewer 3c-1 review follow-ups (2026-12-08)

- **A refused `RequestFullFile` retries, then fails retryably.** A refusal means the engine queue
  is full or closed. The source machine now resends on a `WakeAt` backoff (0.5 s, 1 s, 2 s) with a
  fresh attempt token per request, bounded at four attempts; exhaustion enters `SourcePhase::Failed`
  and shows Electron's retryable "Couldn't download" with its Retry button
  (`download-progress.ts:4-16`). Retry starts a fresh bounded sequence. The legacy
  `FullFileReady` has no attempt token, so the host tags it with the live request; slice 3c-2
  replaces the path with the leased `ViewerCommand::Fetch`, whose failures are typed end to end.
- **`viewer-open` decodes inline.** Only the snapshot scene does this, so its PNG is
  deterministic; `viewer-fit-texture` (#118) does the same. The app decodes on the engine runtime,
  or on a fixture thread when there is no engine (`startup.rs`).

## Viewer 3c-1: size exception (orchestrator-approved), PR #127 (2026-12-08)

Viewer 3c-1: size exception (orchestrator-approved). The async full-file failure path is the same
user-visible stall as the refusal path the PR fixes, and splitting it would merge a known
loading-forever bug. An admitted `RequestFullFile` that fails before answering left the source in
`Fetching` with no timer, so the viewer loaded forever; `Event::FullFileFailed` and its bounded
retry belong with the refusal recovery that changes the same source-machine transitions. The
review rounds added the publish-time visibility refusal on the same path (`publish_full` now
answers a file hidden, archived or trashed mid-download with a terminal failure instead of
silence), its host and classification tests, and the property-run dispositions. Round 3 added the
request-identity correlation: `RequestFullFile`/`FullFileReady`/`FullFileFailed` carry the source
attempt, the engine renames a still-running job's answer to the newest request for its file, and
the host rejects any other attempt, so an A→B→A return cannot take the old failure for the new
attempt. It is the same crash-free-fetch capability, not a separable feature: without the identity
the new failure path can terminate a live request. Counted at 1,313 non-test lines (budget 1,000);
the label is `size-exception`.

## Review findings: only realistic Majors block; no fix rounds for sub-Major (2026-12-09)

Supersedes the bounded-review-rounds bullet of "Loop v2" (2026-12-05) above. The rounds 1–2
"fix or rebut every finding, minor included" rule is gone: CI, CodeRabbit and the cross-model
review start together on the draft PR and the implementer fixes every realistic Critical/Major
finding in one batch. Minor, nitpick and hypothetical findings never block merge and get no fix
rounds — brief reply (rebuttal or deferral to the per-PR `review-followup` issue), then resolve
the thread. The finding rules in `docs/garden/review-checklist.md` apply (state in one sentence
what goes wrong for a real person and how often; a rare-setup finding is low priority; stop when
nothing new is above low priority). The size gate and WIP-limit bullets of Loop v2 stand.

## Upload effect runner: round-3 rebuttals — PR #135 (2026-12-08)

Hosted CodeRabbit review at 14:25Z, after two hosted rounds. One Major was fixed: a committing
stage that failed before recording evidence (a source missing or changed before the `Finalize`
re-check) used to reconcile with nothing to query and strand in `Unresolved(Io)` forever. With no
evidence no remote request could have started, so reconciliation now settles as confirmed absent:
Retry restarts at Read or the committing stage, and Cancel settles without a query. Four Majors
are rebutted on evidence, and the three sub-Major findings are tracked in this PR's follow-up
comment on #125 under the bounded-review rule.

- **Retry rehashes do not take a CPU stage slot.** `MAX_CPU_STAGES` bounds the automatic
  concurrency of Hash/Metadata/Thumbnail/Encrypt. A retried `Put`/`Finalize` digest happens once
  per user retry over a slice-2 file bounded at 16 MiB (`MULTIPART_CHUNKS = 5`, four 4 MiB
  chunks), so it is tens of milliseconds; reserving or releasing a slot per dispatch adds
  reservation state for no observable user effect, and charging every PUT retry would serialise
  ordinary uploads. Revisit with multipart in 2b, where the same digest stops being small.
- **The `Finalize` retry digest bound is slice-2b work.** #125 (comment 7519677090) already
  records that this re-check must follow the `put` pattern (bounded, cancellation-aware) once
  large multipart files exist. At slice 2 a grown source changes its stamp and is rejected before
  the digest; the remaining unbounded read is at most 16 MiB.
- **A cancel during the journal write is a commit race, not data loss.** The design keeps
  confirmed commits (`UploadEffect::Abort`: "Confirmed Created/link facts remain valid");
  `created_answer_during_abort_wins_the_cancellation` pins that a create which starts before the
  abort lands reports `Uploaded`. An uncertain create/link settles through `settle_after_exit`
  before the job finishes, so cancellation never discards an unrecorded remote object; a lost
  cancel only means the upload the user queued completed.
- **`LinkExisting` replay binds to the matched remote file, not fresh source bytes.** This
  attempt's `Dedupe` rehashed the source before accepting the match, and the link request adds
  that exact server-side file to the collection without uploading any local bytes. A replacement
  at the same path is a later upload job; re-reading the source on every link replay would add a
  full digest pass for a rare same-path replacement after a failed link, with no ciphertext to
  invalidate.

## Viewer 3c-2a leased fetch: size exception — PR #137 (2026-12-09)

Review-round fixes (separate fetch/decode answer spaces, fetch-deadline removal, fetch
cancel/close retirement) pushed the counted size to ~1,220 non-test lines (budget 1,000).
The lane change is atomic: the legacy `RequestFullFile` lane is removed in the same PR the
leased `ViewerCommand::Fetch` lane lands in, so no split leaves main working. The label is
`size-exception`.

## PR #144: size exception (orchestrator-approved) (2026-12-09)

PR #144: size exception (orchestrator-approved). Passkey sign-in is one capability that cannot
sensibly be split: registering the `ente://` scheme with the OS is part of the same browser
hand-off the rest of the PR implements. Counted over the 1,000-line budget; label `size-exception`.

## 2026-12-09 — PR #156 size exception granted by the orchestrator

U1 exceeds the 1,000 counted-line budget (~1,390) because replica duplicate
seeding and within-run dedupe claiming belong with the pump wiring that
consumes them; splitting would strand the cross-model review fixes.

## PR #172: size exception for vendored licence texts (2026-12-10)

PR #172 (libvips bundle, #62 slice 9) exceeds the 1,000 counted-line budget
solely because `packaging/vips/THIRD-PARTY-NOTICES.md` appends verbatim
third-party licence texts (~730 lines: GPL-3.0, the upstream
per-dependency table, on top of LGPL-3.0/LGPL-2.1): zero authored logic, and
not splittable — LGPL-3.0 section 4(b) requires the GPL text to accompany
the bundled helper, so the first PR that ships the bundle must ship it
licence-complete. The label is `size-exception`.

## T2 trash+archive screens: size exception (orchestrator-approved) (2026-12-10)

T2 trash+archive screens: two screens of one slice sharing widgets/fixtures;
splitting would duplicate the shared widget layer. The PR exceeds the
1,000 counted-line budget; the label is `size-exception`.

## PR #185: size exception for the cross-model review-fix round (2026-12-11)

PR #185 (T4 trash/archive wiring) stood at 998 counted lines when the
cross-model review found a Major: a photo restored or unarchived after
leaving All before the app session began stayed missing from All until
restart. The fix (gallery `ReloadTimeline` transition, the shell flag that
fires it after the reconcile sync, Escape clears Trash/Archive selections)
is part of this PR's own wiring and cannot split without stacking a PR on
the open #185; the counted total therefore exceeds the 1,000-line budget.
The label is `size-exception`.

## H2 hidden screen: size exception (2026-12-12)

H2 (hidden screen, selection bar and password dialog) is one capability: the overview grid,
hidden-album cards, album file list, hidden-mode bar and the gate dialog all render through the
same screen model and selection, so splitting them would duplicate the model and leave H3 with
half a surface. Features cannot share widgets across crates (AGENTS tier rule), so the grid,
bar, selector and dialog code cannot reuse the Trash/Gallery implementations and must be
authored here. The slice lands at ~1,470 counted lines; the label is `size-exception`.

## H3 hidden wiring: size exception (2026-12-12)

H3 (Hidden section, gate and hide/unhide wired into the desktop shell) is one
capability: the gate routing, the attempt-stamped load machine, hide-source
resolution, the serialized ops draining and the gallery failure surface all
meet in the shell link, and the cross-model review fixes (prompt cancel
restore, locked-gate sync guard, attempt tokens, load bounds, failure
dialog) are part of this PR's own wiring. Splitting them out would stack a
follow-up on the open PR. The counted total is ~1,241 lines; the label is
`size-exception`.

## PR #208: size exception for the cross-model review-fix round (2026-12-12)

PR #208 (S2 search dialog, suggestions and results grid) stood at 999 counted lines when the
cross-model review found a Major: the keyboard-selected suggestion could leave the 320 pt menu
without scrolling into view. The fix (the dialog's input key handler reveals the selected row
through Rune's `scroll_into_view`, with a headless runtime test) is part of this PR's own dialog
behaviour and cannot split without stacking a PR on the open #208; the counted total therefore
exceeds the 1,000-line budget. The label is `size-exception`.

