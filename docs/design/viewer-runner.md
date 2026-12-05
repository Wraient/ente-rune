# Viewer engine runner (S4 PR-2b)

`Command::Viewer` runs on the engine runtime. The feature adapter and Rune view
are subsequent slices: this PR does not yet make the viewer visible. Tickets use
`Engine::worker_generation()` and monotonically increasing, nonzero attempts.
Drain replies before new work; rejected `Engine::send` has admitted nothing.
`ViewerReply::take` consumes the sole terminal handoff. Fence notifiers hold weak
queue/waker references so undrained replies cannot retain an ended engine. Progress is coalesced per
ticket; wake events are coalesced per timer id, so a superseded timer's wake can
coexist with the armed timer's wake and the adapter must match each wake's
`timer` id (and its time against the armed deadline) before acting on it.
The existing 32-command transit queue plus four-undrained-reply and
eight-undrained-wake admission thresholds bound live-generation terminal traffic.

The dependency graph is engine -> viewer supervisor -> execution fence / fetch
backend -> media full lane. The media lane landed first (#42); this independent
slice supplies the runner; the feature adapter and view can land after it.

## Ownership and exits

`viewer_execution::step` arbitrates completion, deadline, retirement, delivery,
worker admission and progress. Worker admission and delivery recheck the absolute
engine clock under the fence lock. A deadline includes blocking-pool queueing,
lane saturation and undrained handoff, and progress never extends it. Every
external completion/progress/clock/cancel enters its owning machine. File, network,
crypto and decode work runs outside the fence/lane locks; the store's own mutex
serializes SQLite operations. A wake timer has its own total Arm/Cancel/Fire/Close
machine, using the same clock and checking timer identity before delivery.

| Operation exit | Terminal ownership |
|---|---|
| Fetch success / backend error / worker panic | One tagged fetched lease / typed failure / transient failure |
| Decode success / codec or I/O error / worker panic | One tagged full-image lease / distinct `FullError` / worker failure |
| Deadline (including queued work and handoff) | One deadline answer; replace an undelivered answer, fence later work |
| Explicit cancel, supersede, close, logout | Retired fence, silent; queued notifications consume to `None` |
| Shutdown / dropped engine | Old consumer ends; retire supervisors, discard old replies; no exit acknowledgment |

The `Option<Job>` fields own task handles, not phases: each job's fence owns its
execution state. Timer task handles likewise carry no independent phase.
Cancellation does not count as a failure. A noncancelable decoder retains its
permit and file lease through worker exit; a retired running lane is Wedged and
refuses replacements immediately. A busy handoff waits under the original
deadline. The process-wide lane survives engine restarts, so no second allocation
appears beside a hung worker. A permanent codec hang disables full decoding in
all engines in this process; thumbnails and dispatch stay independent. Process
restart is the recovery. Pixel/codec limits remain the native-size ente-media caps, not the replacement display-resolution
budgets in [viewer.md](viewer.md); no new RSS guarantee is claimed.

## Migration status

This document describes the landed legacy runner, including its plaintext staging and native
caps. PR #68 specifies the [encrypted source migration](viewer.md#runner-spool-migration),
not an implemented storage replacement. Keep the legacy `.viewer` startup sweep after migration;
move registry reservations/orphan accounting to encrypted source bundles, preserve the removal
of `sync_all`, and apply the expected-owner/no-symlink directory checks carried under #80.
The 128/129 MiB encoded-input refusal and plaintext-at-rest path remain tracked gaps in #57.

## Plaintext lifetime and restart

Fetch creates a private, exclusive, generation/attempt/file-specific `.viewer`
file. Encrypted transfer and plaintext disk storage are capped at 129 MiB per
file (128 MiB codec input plus framing headroom); oversized declared or streamed
responses fail permanently. At most four live, queued-for-deletion or
admitted-but-not-yet-installed `.viewer` files may exist at once. Fetch admission
reserves an owned plaintext slot in the same process-wide registry that holds the
leases, so the count and the reservation are one atomic step; installing the
created file converts that reservation into the live lease under the same lock,
never double-counted, while a fetch that retires or fails before creating a file
(including panic/unwind of the blocking closure) releases it. A retired closure
keeps its slot charged until it exits, so it cannot create a fifth file beside
its replacement. `Engine::send` refuses excess fetches with the retryable
`SendRefusal::ViewerPlaintextBound` until a lease is released and its deletion is
processed. A lease is installed only after successful creation, and its declaration
precedes the writer so unwind/cancel closes the writer before dropping the lease.
The registry is process-wide, like the decode lane and cleanup worker; the shipped
app starts exactly one profile engine per process (one `Gallery`, one
`Engine::start` from `Config::standard()`), so the four-slot bound belongs to that
profile. A second independently locked engine in the same process would share it;
that scope is not reachable from the app today.
The callback retains the lease through decode exit, including retirement. Refused
media submissions return unused callback captures to this supervisor; these
captures contain only a sender, a fence Arc and a lease whose destructor enqueues
cleanup. They execute no filesystem I/O or foreign callback on the submitting
runtime thread. Existing `submit` callers keep their panic-isolated disposal API.

Last-drop cleanup uses a process-owned thread, independent of Tokio runtime
lifetimes. The queue holds at most 64 paths. The process-local registry keeps
live leases out of the startup staging sweep; a path whose deletion is merely
queued still counts toward admission but is not protected, so the sweep may
reclaim it. Fetch and sweep
file identities are canonicalized so alternate path spellings cannot bypass
lease protection; an unknown sweep identity is preserved. If cleanup wins
between inspection and removal, NotFound is treated as already removed; other
removal errors still fail startup. It includes a
retired decoder still running after the old engine runtime has gone away. On
Windows the decoder's real input handle closes before its callback capture drops,
so deletion is not attempted while that handle is open. This is reasoned from
`full_decode.rs`'s lexical input ownership and exercised with a gated decoder
holding a real file handle across runtime destruction; it is not a Windows run.

Deletion is best effort: a failed delete (other than NotFound) or a saturated
cleanup queue leaves an orphan for the next engine startup sweep, and the orphan
stays charged in the pending set for this process, so admission still counts it
even though the sweep may reclaim it. A creation rollback that cannot unlink its
just-opened staging file transfers its reservation to the same pending set. When
the startup sweep removes such a path (or finds it absent), it releases the
pending charge; a cache wipe (logout or account switch) does the same for every
pending path under the wiped root whose file is gone. A pending path whose file
still exists, or whose metadata fails with anything but NotFound, stays charged.
No cleanup retry timer churns while
idle. Process termination can similarly leave files for startup; this is not a
secure-erasure guarantee. External filesystem stalls can delay cleanup without
bound, while at most 64 queued paths remain in memory. Fetch filesystem/crypto
steps are synchronous and cannot be interrupted mid-call: runtime shutdown waits
for blocking workers, so a permanently stalled filesystem can stall shutdown and
profile-lock release. A stalled fetch holds the runner's only fetch permit, so
repeated cancellations cannot occupy the second engine blocking worker with viewer
work: replacements wait asynchronously instead of queueing another blocking
closure. One stalled fetch still leaves one fewer worker available to auth
crypto, thumbnail work and other blocking jobs for that engine; command dispatch
and timer arbitration remain live. Deadlines fence publication, not OS I/O completion.

Logout's existing whole-cache wipe is separate from the startup staging sweep.
On Unix it may unlink an open retired decode input; the open handle remains
valid. On Windows it can fail while that input is open. Sign-out closes the
viewer but does not await a fetch closure already running on the blocking pool,
so an in-flight `.viewer` writer can also be open during the wipe. The profile
then reports cleanup failure with its sign-out tombstone retained; retry after
worker exit (or the startup sweep after a crash) completes cleanup. A permanent
decode hang can therefore
block logout cleanup and subsequent login for that cache profile on Windows.
This does not block other cache profiles' auth, but their full decoding shares
the same wedged lane. The lease registry protects same-process engine restarts;
a second process started against this cache while the old process retains an
open decoder input can likewise fail its Windows startup sweep until that old
worker/process exits. No claim of immediate plaintext deletion on close/logout
or hard shutdown latency is made.

## Evidence

Official reference: Ente rev `82415edd33928745d9b0ac1b2eccbe6755d7ee7d`,
`web/packages/gallery/components/viewer/download-progress.ts:4-52` (preparing,
byte progress, decrypting), `data-source-core.ts:278-284` (original content).
The native fetch streams decryption during download; Decrypting is its final
verification/sync phase. This intentional scheduling difference retains the
same observable progress phases without buffering the entire original.

Pinned implementation dependencies: vendored `ente-core` at the revision in
`vendor/ente/VENDOR.md`, `crypto/stream.rs:225-269` uses one fixed-size buffer,
returns/owns its writer and rejects missing final/trailing data; `ente-media`
#42's `full_decode.rs:9-25` owns its input until decode returns. `Cargo.lock`
pins Tokio 1.54.1 and reqwest 0.12.28. Their inspected sources are
`tokio/src/task/blocking.rs:106-119` (started blocking work survives abort and
runtime drop waits) and `reqwest/src/async_impl/response.rs:356-357` (body data
stream ownership). OS I/O remains uninterruptible;
these sources do not promise hard cancellation of a synchronous write/decode.

Offline tests drive production supervisors, fences, media lane and result queue.
The engine-command integration test uses a gated loopback HTTP server, real
stream decryption, SQLite envelope lookup, plaintext lease and native PNG decode.
Other probes gate a blocking-pool queue and an open decoder file during runtime
shutdown. They do not contact Ente, exercise UI, or prove Windows OS behavior.

## Review hardening

The viewer machine's attempt counter **never resets while its Engine lives**, even
on Close, sign-out or replacement of the feature model. Persist the counter across
those UI lifetimes, or start a new Engine (new worker generation) before resetting
it. Fetch and decode admission retain their seen identities and DecodeGeneration
floor; Close only retires work. An exact duplicate of a still-live ticket is silent,
so it cannot publish a refusal under the original operation's ticket. A delivered
or retired replay is refused. Invalid worker generations do not advance admission.

One runner-owned fetch permit is acquired before `spawn_blocking` and moves into
the blocking closure. It bounds queued **plus running** viewer fetch closures to
one, including retired work. Replacement supervisors wait asynchronously under
their own absolute deadlines; cancelling a waiter drops its acquisition, and a
panic releases the worker's permit by RAII. Existing filesystem-stall caveats
still apply: a stuck closure holds its permit, but cannot grow the blocking queue.
An early clock completion keeps waiting for the same wake deadline and timer id.

A cleanup/decoder initialization failure makes this runner's viewer explicitly
Unavailable: fetch/decode requests receive one tagged unavailable answer. The first
refusal's fence stays in its fetch/decode job slot until delivery or retirement,
so an exact replay of the still-live ticket is silent instead of queueing a
second terminal answer; a delivered replay is refused. Session
resume, pending sign-out cleanup, timeline and gallery work still initialize.
A new Engine may retry initialization; no replacement lane is created beside an
existing process-wide lane. Isolated child tests pin that shared ownership through
two real ViewerRunner constructors and a wedged decoder with an open file lease.

The permit's cancellation/ownership behavior is pinned to Tokio 1.54.1:
`tokio/src/sync/semaphore.rs:844-850` documents cancellation of acquisition,
and `:1407-1411` releases an owned permit on Drop. No semaphore lock crosses I/O.
Rollback to a version without `.viewer` staging support does not run this new
orphan sweep; a leftover plaintext file may survive until a whole-cache wipe.
The current version's close/startup cleanup should finish before downgrading;
best-effort deletion and filesystem errors prevent a secure-erasure promise.

Two live processes sharing one profile are a separate open problem from the
downgrade above (tracked in
[#49](https://github.com/Wraient/ente-rune/issues/49)): fetch paths are
`{generation}-{attempt}-{file_id}.viewer`, so a second process fetching the
same ticket targets the same name while the lease registry that protects it
is process-local. `engine.lock` is released when the engine thread ends
(`lib.rs`: the `owner` files drop after `runner::run` returns), but the
process-wide decode lane can still hold a lease after that — so a new
process's sweep or fetch creation can collide with the old process's
plaintext. Single-process operation is the supported scope until #49 lands.
