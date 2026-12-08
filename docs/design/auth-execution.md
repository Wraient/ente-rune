# Auth execution (S3 PR-2a, part of #28)

Scope: every **auth** request uses `Command::Auth { ticket, deadline, command }`;
media and sync retain their existing scheduler API. The caller supplies an absolute
Tokio `Instant`, a nonzero monotonically increasing attempt, and the generation
returned by `Engine::worker_generation()`. Queue time counts toward the deadline.
`RetireAuth` carries the same ticket. A rejected `Engine::send` requires caller
handling; it has not admitted work. Drain results before admitting more requests.

`auth_execution::step` is the total `ExecutionState × ExecutionEvent` transition
matrix (6 states × 7 events = 42 pairs, exhaustive with no wildcard arms over
these enums, matching `crates/ente-sync/src/auth_execution.rs`). Each request owns a separate fence, timer, snapshot and supervisor. Phase
lives in the fence; the separate Initial/Seen identity-admission machine retains the last request identity
to reject replays, including after Busy refusal or retirement. A clock completion closes over that fence,
so an old clock cannot answer a later request or worker generation.

| State | `BeginCommit` | `Complete(answer)` | `Commit(answer)` | `Fail` | `Deadline` | `Retire` | `Deliver` |
|---|---|---|---|---|---|---|---|
| `Running` | `Committing` + `BeginCommit` | `Finished(answer)` | `Running` (ignored) | `Fail(kind)` → `Finished(Failed { kind })` + `Settled` | `Finished(PasskeyPollExpired)` if poll else `Finished(Failed { kind })` + `Cancel` | `Retired` + `Cancel` | `Running` (ignored) |
| `Committing` | `Committing` (ignored) | `Committing` (ignored) | `Committed(answer)` + `Settled` | `Fail(kind)` → `Finished(Failed { kind })` + `Settled` | `Committing` + `Owed` | `Committing` + `Owed` | `Committing` (ignored) |
| `Committed(answer)` | `Committed` (ignored) | `Committed` (ignored) | `Committed` (ignored) | `Committed` (ignored) | `Committed` + `Owed` | `Committed` + `Owed` | `Published` + `Publish(answer)` |
| `Finished(answer)` | `Finished` (ignored) | `Finished` (ignored) | `Finished` (ignored) | `Finished` (ignored) | `Finished` (ignored) | `Retired` + `Cancel` | `Published` + `Publish(answer)` |
| `Published` | `Published` (ignored) | `Published` (ignored) | `Published` (ignored) | `Published` (ignored) | `Published` (ignored) | `Published` (ignored) | `Published` (ignored) |
| `Retired` | `Retired` (ignored) | `Retired` (ignored) | `Retired` (ignored) | `Retired` (ignored) | `Retired` (ignored) | `Retired` (ignored) | `Retired` (ignored) |

Effects: `BeginCommit` admits the save closure (only `Running → Committing`);
`Settled` wakes `wait_commit` (logout/shutdown waits for an entered save);
`Cancel` notifies the supervisor's `cancelled` to drop the network future;
`Owed` means expiry/retirement during `Committing`/`Committed` returns immediately
and that save's result is the sole answer; `Publish(answer)` hands the answer to
`take()` for the runner to emit. Ignored pairs return the current state with no
effects.

The dispatcher spawns auth work without awaiting its network/crypto operation.
The existing two-worker blocking pool runs vendored `LoginFlow` operations, including
manual passkey polling and resend. Retirement changes the fence before aborting
its supervisor. Dropping that supervisor cancels the network future; already-running
synchronous crypto can finish but cannot publish or save. Owned flow snapshots are
adopted only by winning completions, so an expired poll cannot consume the surviving
challenge before a queued deep-link check. Deep-link input never authorizes a session:
the worker rechecks the active server challenge through `poll_passkey`.

The fence moves `Running -> Committing` under its mutex, then releases the lock
before storage I/O. `Committing -> Committed(answer)` stores the durable result in
the fence itself. The save closure only wipes and saves; a panic after it returns
cannot turn a saved credential into a retryable failure, and logout can still take
its client for revocation. The runner records the replica owner and enters the
owner cache when it takes the committed `SignedIn` answer, before publishing and
starting sync; that is the only owner writer, so no late bookkeeping can land
after a logout's cleanup. A committed signed-in answer is not a durability promise: when
the keyring is unavailable and plaintext fallback is disabled, `Vault::save`
returns `MemoryOnly` and only memory holds the session, so a restart still signs
out. Expiry/retirement during `Committing` return "owed" immediately;
that save's result is the sole answer. The dispatcher remains available throughout.
A deadline/retirement winner before `Committing` denies entry to the save closure.
There is no hard request deadline once committing: the save runs to completion and
the fence keeps owing its result. A stalled backend can delay it without bound --
filesystem `write_all`/`sync_all` have no timeout on this path -- and no second UI
timer is armed.

`Finished(answer)` suppresses duplicates; retirement can discard an uncommitted
answer still waiting for publication. `Committed(answer)` preserves success even
if its supervisor panics. Delivery transitions to `Published`. A worker panic before
commit produces a tagged retryable answer. Requests with zero, replayed or foreign
tickets receive typed `Stale` refusals; invalid protocol inputs receive
`UnexpectedInput` through the existing `auth::step` admission machine. Challenges
and authenticated completions also pass through that machine's `Busy` state.

One semaphore permit is held by blocking auth work, including work detached by an
abort. A second request is refused as `Busy` before any current work is retired;
this leaves the runtime's other blocking thread available to media and credential
cleanup. Shutdown fences work before releasing the profile lock. A replacement
engine owns a fresh generation; result draining filters old results while retaining
the current worker's explicit refusal of an incorrectly tagged request.

Legacy logout wins over a committing or committed login: it waits for an entered
save, takes the committed client for revocation, detaches its publication slot,
emits `Superseded`, and clears credentials only when `mark_signed_out` succeeds. A late supervisor cannot publish a signed-in
session after logout. If recording the sign-out fails, logout still emits
`Superseded` for the displaced attempt but removes nothing: it reports the
`Logout` error, enters `SignOutFailed`, and the caller must retry `Logout`.
What the next start does depends on how far `mark_signed_out` got: if the
tombstone was never written, it resumes the still-saved session as `SignedIn`;
if the tombstone was written but a later step (the parent-directory sync) failed,
it normally sees the tombstone and finishes cleanup instead of resuming, but after
a crash or power loss the unsynced tombstone may be gone, in which case it resumes. `Superseded` is
the same terminal answer whether logout stopped a login before it saved or took
over one that had already saved a resumable credential; in the second case, a
crash or tombstone-less failure before the sign-out is recorded can leave a
session that startup resumes although its login ticket never reported success.
The UI must therefore treat a post-restart `SignedIn` from resume as
authoritative, not the ticket's last answer. Existing tagged terminal answers
are retained when logout clears obsolete queued state.

Admission caps each auth input allocation at 8 KiB (capacity, not just length),
and undrained protected auth results at 16 before queueing (plus the
32-command transit queue and two supervisor slots). Media keeps its own independent
budget. Protected terminal answers are never evicted by timeline/progress events.

The vendored `LoginFlow::snapshot` patch exists because the upstream type has neither
Clone nor a public-state reconstruction/serialization API. Its explicit KEK copy
stays in zeroizing `SecretVec`; the snapshot has no Debug implementation. The vendor
script reapplies the recorded patch. This is a transactional ownership addition, not
a second implementation of Ente's login protocol.

Deferred: tagged logout/tombstone-side reporting and feature logout-attempt changes
need the next independent PR; legacy `Command::Logout` remains. Tagged logout
variants currently return typed `Unsupported` under the same request bound
(account-recovery commands run for real since #99).
Backend failures now carry `AuthOutcome::Failed { kind: AuthFailureKind }`:
accounts errors (`IncorrectPassword`, `IncorrectEmailCode`, `EmailCodeExpired`,
`EmailRateLimited`, `IncorrectTotp`, `IncorrectRecoveryKey`, `SessionExpired`,
`NotRegistered`, `SignupIncomplete`, network) keep their class, `Fence::commit` save failures are
`SaveFailed`, and everything else (including worker panic and deadline expiry) is
`Other`. The feature maps the class to its fixed-copy `AuthErrorKind`; `Other` is the
retryable `Transient`, `SaveFailed` is restart-only, and the raw backend text is never
carried or logged (reqwest errors include request URLs/emails; serde errors echo input).
`Unsupported` stays a separate terminal kind (`docs/design/auth.md` §2.2, §3.4).
Account-recovery protocol classification landed in #99; 2FA-recovery specifics
remain pending. This slice does not claim 2FA-recovery protocol parity.

Browser targets are parsed as absolute HTTP(S) URLs before being exposed. Their
session-bearing values live in a zeroizing, Debug-redacted `PasskeyUrl` wrapper.

Tests use an injected watch-based monotonic clock, explicit pre/post commit barriers,
and an offline account fixture through the real supervisor, durable vault, fence and
runner result emitter. No real service is involved. Deadline tests use the controlled clock; the
logout-during-commit probe polls logout to an explicit wait checkpoint and proves
cleanup has not started before releasing storage. Watchdog timeouts bound failure paths. The live-challenge test uses a small
in-process loopback mock of the accounts API, including the original poll session ID. The named race
stub has moved from the feature to this runnable headless integration suite.

## Shutdown and startup reconciliation

Shutdown ends the consumer/worker generation; it does not log out. `Engine::shutdown(self)`
consumes the Engine, and `Drop` abandons that consumer. A UI that restarts the engine must
retire its old auth attempt and enter Booting; it must not treat a missing old answer as
proof that no session was saved. Per-attempt terminal delivery is a live-generation
contract, not an exit acknowledgment, and it excludes retired attempts: a
successful `RetireAuth` discards that attempt's answer without publishing one,
even while the generation remains live, so callers must not wait for a terminal
answer from a retired attempt.

Before commit entry, teardown fences/aborts auth work and no session can be saved.
After entry, the save may finish while its tagged reply is discarded. This is deliberate:
the old consumer no longer exists. In `Engine::start`, the runtime goes out of scope
before `drop(owner)` releases profile locks; Tokio runtime drop waits for its blocking
workers. `Engine::shutdown` joins that thread. A replacement can therefore acquire the
profile only after the save has finished and reconciles through the ordinary untagged
startup `SignedIn { resumed: true }` or `SignedOut` result.

`shutdown_reconciles_entered_save_on_new_generation_startup` gates both sides of commit
entry and checks the replacement generation's exact startup state. The existing
`second_engine_on_the_same_data_or_cache_dir_is_refused_until_the_first_stops` test
covers the profile-lock ownership boundary. This handles process exit and explicit
restart without persisting an obsolete attempt acknowledgment or changing logout.
