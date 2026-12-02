# Auth execution (S3 PR-2a, part of #28)

Scope: every **auth** request uses `Command::Auth { ticket, deadline, command }`;
media and sync retain their existing scheduler API. The caller supplies an absolute
Tokio `Instant`, a nonzero monotonically increasing attempt, and the generation
returned by `Engine::worker_generation()`. Queue time counts toward the deadline.
`RetireAuth` carries the same ticket. A rejected `Engine::send` requires caller
handling; it has not admitted work. Drain results before admitting more requests.

`auth_execution::step` is the total `ExecutionState × ExecutionEvent` transition
matrix. Each request owns a separate fence, timer, snapshot and supervisor. Phase
lives in the fence; the runner's registry retains the last issued identity to reject
replays, including after retirement. A clock completion closes over that fence,
so an old clock cannot answer a later request or worker generation.

The dispatcher spawns auth work without awaiting its network/crypto operation.
The existing two-worker blocking pool runs vendored `LoginFlow` operations, including
manual passkey polling and resend. Retirement changes the fence before aborting
its supervisor. Dropping that supervisor cancels the network future; already-running
synchronous crypto can finish but cannot publish or save. Owned flow snapshots are
adopted only by winning completions, so an expired poll cannot consume the surviving
challenge before a queued deep-link check. Deep-link input never authorizes a session:
the worker rechecks the active server challenge through `poll_passkey`.

The commit critical section holds one async mutex across the blocking durable save
and the `Committed` transition. The expiry and retirement paths await that mutex
without blocking the runtime. A save admitted before the deadline linearizes with
the deadline event under this lock; once durable it owns success, even if publication
is delayed. A deadline/retirement winner prevents the save closure from running.
There is no independent UI timer and no periodic work when idle. This does not make
synchronous keyring/filesystem operations interruptible: an already-entered commit
critical section must finish before its arbitration can be observed.

`Finished` suppresses duplicate outcomes; retirement can discard an uncommitted
answer still waiting for publication. `Committed` preserves its success until
`Published` acknowledges delivery. The runner will reject a new request as retryable
while a durable winner still owes publication. Startup resume occurs before command
dispatch; shutdown fences work before releasing the profile lock. A replacement
engine owns a fresh generation, and result draining filters any other generation.

Admission caps undrained protected auth results at 16 before queueing (plus the
32-command transit queue and two supervisor slots). Media keeps its own independent
budget. Protected terminal answers are never evicted by timeline/progress events.

The vendored `LoginFlow::snapshot` patch exists because the upstream type has neither
Clone nor a public-state reconstruction/serialization API. Its explicit KEK copy
stays in zeroizing `SecretVec`; the snapshot has no Debug implementation. The vendor
script reapplies the recorded patch. This is a transactional ownership addition, not
a second implementation of Ente's login protocol.

Deferred: tagged logout/tombstone-side reporting and feature logout-attempt changes
need the next independent PR; legacy `Command::Logout` remains. Recovery and tagged
logout variants currently return typed `Unsupported` under the same request bound.
Structured backend error classification and UI/app wiring belong to PR-2b. This slice
uses redacted retryable errors and does not claim recovery protocol parity.

Tests use an injected watch-based monotonic clock, explicit pre/post commit barriers,
and an offline account fixture through the real supervisor, durable vault, fence and
runner result emitter. No real service or timing sleeps are involved. The named race
stub has moved from the feature to this runnable headless integration suite.
