# Pre-PR review checklist

Every line here is a failure class that a review bot (CodeRabbit, Greptile, Codex) or the orchestrator's
verifier caught on an earlier PR. The author answers each question for its own diff **before**
pushing (AGENTS.md "Pre-PR loop"). When a bot finds something this list would not have caught, add a
line in the same PR that fixes it: the list only grows from real escapes.

## Finding rules

1. Every finding states in one sentence what goes wrong for a real person and how often. A finding that needs a rare setup is low priority: list it, don't fix it.
2. Stop when nothing new is above low priority.
3. If the same area is flagged two rounds in a row, stop patching it: cut it, simplify it once, or ask the owner.

## Fail closed

1. **Error = unknown, never zero.** Does any `unwrap_or(0)`, `unwrap_or_default()`, `.ok()` or
   `Err(_) => default` turn an I/O, parse or decode error into a value that unlocks something
   (resume a session, skip a check, pass a floor)? Treat only `NotFound` as "absent". *(#9 counter floor)*
2. **Recovery can't resurrect the past.** After a repair, reset or migration, can any record from
   before it still win? Prefer a fresh epoch/nonce over number tuning. *(#9 epoch)*
3. **Report success only after the side effect is durable.** Write → fsync file → rename → fsync
   parent dir (Unix). Don't emit `SignedOut`/`Saved` until local state is actually gone/persisted. *(#1 logout)*
4. **Two failures in one operation.** If step B fails and the rollback of A also fails, what state
   is left, and does restart do the right thing? *(#6)*
5. **Identity keys are lossless and scoped.** Paths → canonicalize, non-UTF-8 → lossless encoding;
   per-endpoint/per-account scoping is applied to *every* related record (keyring entry, fallback
   file, counters, cache dir). *(#1 CWE-176, endpoint scoping)*
6. **No secrets in logs or error text**, including serde error messages that echo input. *(#1)*

## State and concurrency

7. **Explicit state machine.** Any new mode/phase expressed as a combination of `bool`/`Option`/sets/
   "absent from map" is an implicit state machine — convert it (AGENTS.md). One meaning per state;
   "absent" means exactly one thing. *(#4 thumbnails)*
8. **Stale answers.** Every async completion carries the attempt/generation it answers; is it checked
   before *publishing*, not just before starting? Re-check visibility/ownership at publish time. *(#1 media, #4)*
9. **Cancel ≠ failure.** A cancellation caused by our own window change/supersede must not consume a
   retry or mark something Failed. Only real rejections count. *(#4 tiles)*
10. **Retry is per item, bounded, single path.** No global retry timer, no reset of one item's
    backoff by another item's success, no second code path that re-requests. *(#4)*
11. **Overlapping work on one resource.** Two requests for the same id/path at once: unique staging
    names, atomic rename, ownership of delivered files explicit. *(#1 full-file path, thumbnail writes)*
12. **Lock lifetimes.** `let _ = lock()` drops immediately; bind guards by name. Locks held across
    `.await` or blocking I/O? *(#9)*
13. **The transition table is total.** For every state × event pair the design or `step` says what
    happens (transition, effect, or explicitly ignored); a Back/Cancel restores the exact prior
    state, so the waiting state carries what it needs to restore. Secrets in events use a redacting,
    zeroizing type, never `String` in a `Debug` enum. *(#19 auth spec)*

## Bounds and performance

14. **Every queue/cache/list has a hard bound in entries *and* bytes**, enforced at admission
    (reserve before work), not after the work is done. What happens at the bound — drop silently?
    (never) evict what? (never the latest/terminal answer) *(#1 event queue, #4 pool)*
15. **No blocking I/O on the async runtime thread or the UI thread** (`fs::*`, SQLite `VACUUM`,
    directory walks) — use `spawn_blocking`/the worker pool. *(#1 TrimCache, cache I/O)*
16. **Idle is zero work.** After all answers arrive, is any timer still armed, any loop still
    re-requesting (evict → re-request ping-pong), any frame still requested? *(#4 prefetch loop)*
17. **Sizes match across layers.** Does the consumer's budget exceed the producer's limit (e.g.
    gallery 48 MiB vs decode pool 24 MiB) so backpressure becomes "failure"? *(#4)*

## Tests

18. **Fails without the fix.** Revert the fix locally; the new test must fail. Name it after the bug.
19. **No tautological oracle.** The test must not compute its expectation with the implementation's
    own helper; use literals or an independent model. *(#4 followup tests)*
20. **Deterministic.** No wall-clock sleeps, no "wait until settled" on real threads, no `HashMap`
    iteration order feeding a seeded RNG. Fake clock, synchronous executor, bounded step-until-quiescent.
    Time-budgeted best-effort paths assert bounds and eventual progress, never exact one-shot counts.
    `scripts/pre-pr.sh --full` stress-runs changed crates' tests to catch flakes. *(#5 scrubber test)*
21. **Reaches the edge paths.** Property/scenario inputs large enough to hit caps
    (`MAX_PENDING`, budgets, queue limits) and the `break`/`continue` branches. Property generators
    produce every event variant, especially the ones this PR adds or changes; the oracle models each
    independently. *(#4, #4 reload/prune)*

## Scope and hygiene

22. **Scope matches the PR.** Don't fix another PR's crate inside this one; when a stacked PR's bot
    reviews flag base-PR code, route it to the base PR (or a tracking issue).
23. **Docs and code agree** (design docs, README "Verification", ledger). *(#4 thumbnails.md)*
24. **Scripts fail loudly.** Under `set -e`, a failing command inside `$(…)`/pipes is easy to lose,
    and `test && cmd` as a loop's last statement returns failure on a normal skip, and `f || x` turns `set -e` off inside `f`. Check every external
    command's status and test the failure path (bad ref, missing dir, signed-out tool). *(#12 pre-pr.sh, #15 pre-push)*
25. **The loop ran on the commit you push.** The fast `scripts/pre-pr.sh` exited 0 on exactly this
    HEAD, with a clean tree; a fix after the last pass means another pass. *(#4 pushed an 830-line file past guardrails)*
26. **Scripts don't trust the checkout.** Interpreters run isolated (`python3 -I`) so a module planted
    in the working tree can't be imported; untrusted paths are arguments, never code. *(#20 ref-src.sh)*

27. **Follow the upstream caller, not just a similar component.** Empty Home, empty album and
    first-load skeleton can use different screens. Trace the actual render condition and verify
    loading versus loaded-empty, including the xs breakpoint. *(#5 empty Home)*

28. **Feature policy stays in the feature.** Calendar-label midnight transitions and their unit
    tests belong to gallery; the shell only forwards clocks/power and executes effects. *(#5)*

29. **Hosted review data handling is explicit.** Temporary-file cleanup does not
    delete archived model sessions; discover system config/MDM as well as project
    config before claiming isolated context. *(#25)*

30. **Every event producer owns ordering tests.** When login and resume publish the same events, does each path verify order through the pure helper or real fixture path it actually executes? Revert each ordering fix and require its own test to fail. *(#26)*

## Auth review escapes (#26)

31. **Secret ownership across effects.** Does every secret-consuming command precede
    the first `ClearSecrets`, verified by exact sequences and the independent oracle?
    Do ignored OS handoffs drop only their payload without wiping typed credentials,
    and browser navigation clear unused input? *(#26)*
32. **Terminal and logout exits.** Are terminal states terminal even for late untagged
    lifecycle answers? Does logout progress exit only on engine completion/failure or
    fatal exit? *(#26)*
33. **Recovery restores idle phase.** Does recovery preserve the actual prior idle
    phase after pending work, on Back and retry, without reviving an in-flight operation? *(#26)*
34. **Property edge fixtures.** Do generators cover recovery-purpose second factors
    and untagged resume during outstanding work, with forward assertions requiring
    its successful completion? Do generated delayed replies replay an actually issued
    older attempt, and do oracle tests use an older issued
    attempt, distinct challenge URLs, and Restart with an armed cooldown? *(#26)*
35. **Shared tests and secret copies.** Are helper modules outside implicit Cargo
    targets, compiled once, with no unused helper suppressions? Are secret buffers
    move-only and copy provenance explicit? *(#26)*
36. **Property expectations own policy.** Does the oracle rederive retryability from
    error kinds instead of calling the production helper, and require terminal/Restart
    outcomes rather than merely accepting them when they happen? *(#26)*

37. **Completion checks require the precise destination.** Test the engine failure before
    Retry; require both logout results to end progress; compare every restored snapshot
    field and idle phase; require a completed poll to release its attempt before opening
    a fresh challenge. Accepting a transition when it happens is insufficient. *(#26)*
38. **Generator and ownership coverage includes idle states.** Sample every classified
    error kind and replay issued replies after the command slot is released. Check live
    command ownership in the post-state after every event, including resend Sending. *(#26)*

39. **Runner deadlines and commit arbitration.** Does the wiring runner give EVERY
    engine command an absolute, attempt-tagged deadline and turn expiry into a tagged
    retryable error, so Busy/Sending receive terminal answers? Does the worker atomically
    resolve poll completion versus deadline and publish exactly one outcome, with
    retirement and attempt/generation fencing before follow-up work? *(#26, #28)*

40. **Reserve the issued decode cap.** Before either engine or fixture decode effects
    are emitted, does the budget include the entire permitted allocation plus every
    retained reservation? Test navigation onto a fetching neighbour before completion.
41. **Eviction preserves useful history.** Do in-window Ready evictions retain measured
    bytes and clear their pixel handles, and preempted requests retain prior failures?
    Cancellation retires ownership without erasing the bounded retry history.
42. **Assertions cover the triggering effect batch.** Check refusal effects themselves
    and fullscreen-exit ordering before restore; replay actually issued older fetch
    and decode attempts against live replacements and require live answers to advance.

43. **Transition preconditions are reached.** Before asserting that removal resets
    zoom, require the current image to be Ready and Zoomed. At decode issuance,
    independently compare each effect cap with its slot reservation and remaining
    total budget, before completion replaces it with measured bytes.

44. **Reserve the estimate, cap the unknown.** Does a current-slide decode
    reserve the worst case even when dimensions are known, evicting cached
    neighbours for headroom it will not use? Issue the estimate, retry a stale
    underestimate at the full cap through the capped-refusal path, and test a
    swipe onto a still-fetching slide with a full window. *(#29)*
45. **Every failure input counts or is deleted.** Does any failure variant
    retry without consuming an attempt, re-fetching and rebuilding forever
    without ever failing? Saturation is a counted failure, never a retry-free
    input; a deleted variant stays deleted. *(#29)*
46. **Eviction releases the view's handle.** Does every transition that drops
    painted pixels emit the rebuild that tells the view to drop its clone, or
    does the budget claim freed memory the view still holds? Document the
    view's drop obligation beside the machine's emission. *(#29)*
47. **Retry counts survive every transition.** Does every counter live through
    demotion, promotion, and slot removal/re-admission, so a failure loop
    always terminates at the cap? Probe with a drive-to-silence test that
    fails transiently at the worst cap. *(#29)*
48. **Auth admission and blocking ownership.** Do all auth commands enter through the
    protocol machine, refuse stale/invalid inputs terminally, and preserve a durable
    winner through supervisor failure? Does logout detach an owed login before deleting
    its session, and can retirement/deadlines run during storage I/O without consuming
    both blocking workers? *(#28 runner review)*

49. **Deadline and refusal oracles.** Recheck time when a queued blocking operation
    actually starts; consume identities even for Busy refusals. Do tests distinguish
    executed backend results from timeout results, and attempt wrong-generation
    retirement against a genuinely active job? *(#28 local review)*

50. **Browser targets and retained challenges.** Are passkey targets absolute HTTP(S)
    URLs with zeroizing, redacted Debug ownership? Does expiry/deep-link acceptance
    prove the original live challenge survives, rather than installing a replacement
    state or accepting an error that an empty flow would also produce? *(#28 final local review)*

51. **Retirement releases ownership.** Clear retained auth snapshots after delivery
    or retirement; logout must settle displaced tagged work and wait for an entered
    durable save before clearing credentials. Bound retained command allocation bytes,
    stage vendor patches before replacement, and watchdog mock EOF/storage waits.
    *(#32 review)*

52. **Fixtures survive merge.** Fixed upstream patch input must not come from a
    moving branch such as origin/main; after merge it may already contain the patch.
    Keep reproduction fixtures self-contained and independent of fetch depth. *(#32)*

53. **Lifecycle race checkpoints.** Establish the wait and cleanup boundaries with
    explicit notifications, not a delayed release. An ended consumer generation may
    discard replies only with documented startup reconciliation and tests on both
    sides of durable commit entry. *(#32)*

54. **Preflight sizes are not live bounds.** Does an input-size check only inspect
    metadata while a codec can read a growing file afterward? Bound actual reads
    and seeks, detect overflow without silently truncating, and gate a test during
    the real codec read. *(S4 full-image lane local review)*

55. **Codec pixels are pixels.** Audit the exact codec version for simultaneous
    full-image buffers, padded YUV, alpha extraction and animation canvases before
    reserving output. Pin format-specific peaks with real files; preflight tests
    must observe zero codec reads, and growth gates must fire after format
    detection. *(#42 external review)*

56. **Caller closures are failure boundaries.** Admission, delivery and wake
    panics (including unused captures' destructors) must not kill a decode lane or
    strand its permit. Dispose each unused foreign owner in its own boundary before
    advertising capacity. If delivery retained
    an image before panicking, keep that lease reserved until actual drop; test
    the post-callback checkpoint as well as ordinary unwind cleanup. *(#42)*

57. **Watchdogs are not terminal answers.** Retired/closed receivers must
    disconnect, not merely time out. Signal a race checkpoint only after the
    participant observes the intended contention/phase, not before its call.
    *(#42 local follow-up review)*

58. **Disconnect is not worker release.** If callback disposal disconnects a
    receiver before releasing capacity, await the post-release wake before
    asserting terminal lane state. Pin shutdown ordering with the real worker,
    not the answer channel alone. *(#42 Linux CI race)*

59. **One parser owns admission.** Derive codec reservations from its parsed
    state, not a parallel scanner. Reject hidden frame chunks, share the exact
    RIFF boundary, and use conservative API-visible bounds when codec details
    are private. Pin decoys, mismatched canvas/frame sizes and upstream rejection
    reasons independently; do not let another error satisfy a guard test. *(#42)*

60. **Profile guards cover the whole run.** Inspect descendants of matching profile
    roots after scope teardown; incomplete traversal fails instead of proving
    untouched state; metadata predicates must not hide traversal errors.
    Identify a root by an exact allowlisted app data-directory name as a direct
    child of the base, never by substring: `ente-wt-gc.timer` or `Center.qml`
    must not reject a row. Environment redirection is separation, not
    confinement. *(#53)*

61. **A final walk cannot see deleted roots.** Snapshot matching profile roots
    before launch; reject their removal or rename after teardown, while accepting
    bases already absent before launch. *(#53)*

62. **Symlink roots are not inspection evidence.** Reject symlink real XDG bases
    and matching profile roots when the guard does not follow them; scan config,
    data, state and cache. *(#53)*
63. **A live scope is not a live app.** Require the launched root and original
    window at sample end, enforce the full interval, report actual idle duration,
    and separate probe startup/discovery from detection timing. *(#53)*
64. **Probe status precedes its output.** Failed df/ss calls must reject samples;
    check resource floors before each run and verify process identity before
    signalling a saved PID. Use explicit manifests and clean app environments. *(#53)*

65. **Endpoint probes share a deadline.** Take memory/window observations before
    diagnostics and validate their completion time as well as CPU time. Reject
    an idle baseline at/after the deadline even if mapping was timely. Bound
    helper retirement and check pidfd prerequisites before any spawn. *(#53 local review)*
66. **Artifact publication follows verification.** Verify staged downloads before
    publishing the cache; verify a private launch copy too. Reject zero sample
    counts, preserve small CPU deltas, and never print process arguments. *(#53 local review)*
67. **Fixture isolation is transitive.** Isolate child interpreters, inject access
    failures independently of runner privileges, and pass shell paths as arguments.
    Exec background launchers explicitly across Bash versions. *(#53 local review)*

68. **Staging cleanup covers transfer failure and interruption.** Remove partial
    downloads on EXIT as well as checksum failure, and mock readiness events
    for synthetic pidfds instead of polling arbitrary real descriptors. *(#53 final local review)*

69. **Measurement setup fails closed too.** Install cleanup before tool checks, reject
    work/profile overlap and non-directory bases, authenticate local X11 clients,
    disable launcher argument expansion, and reject infeasible arguments before
    setup. Use one monotonic clock, preserve CPU
    and observation endpoints separately, require a minimum idle interval, and count
    only positive-size windows with one output record per XID. *(#53 polish review)*

70. **Cancellation bounds queued blocking captures.** Acquire the runner's permit
    before spawn_blocking and retain it inside the closure. Saturate workers, cancel
    and refetch repeatedly, then measure retained captures, not only running tasks.
71. **Refusal cannot poison a live identity.** Duplicate live commands must not emit
    a terminal failure under the ticket whose original operation still owns an answer.
72. **Pin shared lifecycle ownership through constructors.** A per-runner override
    does not prove process-wide reuse. Replace an engine with a wedged shared lane,
    preserve its file lease through startup sweep, and test unavailable initialization.

73. **Decoder choices use current upstream evidence.** Compare the locked backend with current
    upstream before proposing missing APIs. Does the selected row/region path actually scale, and
    does progressive coefficient storage stay within the claimed bound? *(viewer design review)*
74. **Viewport bounds include transitions.** Count panned edge tiles, old/new zoom levels and
    shrinking-window retained leases. Name the owner of uploaded GPU leases and the CPU drop point;
    reservation identities alone do not own textures. *(viewer design review)*
75. **Audit the difference inside Matches.** A matching label cannot hide a suppressed zoom preset,
    lost submit/correction intent or incomplete platform handoff. Track any worse behavior as a gap
    unless representative evidence establishes no worse. *(viewer parity audit)*

76. **Ignored acceptance stubs still compile and lint.** Check the workspace lint policy before
    choosing a stub body; `#[ignore]` does not exempt `todo!` or `expect` from `-D warnings`.
    Keep explicit slice reasons, and use no lint suppression to hide unfinished behavior. *(#68 CI)*

77. **New intent and resource recovery are distinct.** Replan changed viewport/region extents while
    retaining backend history; sufficient visible coverage stays mounted. Test floor/refinement,
    stale replies including plan/view ownership, device-loss lease identities and attempt exhaustion.
    A content diagnosis exhausts converters before terminal failure. *(#68 round 2)*
78. **Resize admission counts the retiring preview.** Four new Fits plus one retained old Fit is
    five. Gate the fourth on actual retirement or reserve five; state bytes/pixel and HDR separately.
    Progressive region decoding must preserve refinement history, not merely crop output. *(#68 review)*

79. **Executable designs reach success.** Drive the new machine from its initial state through
    real success to its presented state. Assert old/new lease ownership and density; a live upload
    cannot be handled by stale-payload disposal. *(#68 Opus verification)*
80. **Floor recovery changes the plan.** A newer capacity epoch must replan the requested extent,
    not reserve the exhausted one-pixel plan. Bound refusal probes and mutation-check release
    identity guards. Keep extent/epoch facts in one owner. *(#68 Opus verification)*

81. **Refinement survives result handoff.** Carry the operation's capacity epoch through upload;
    a newer epoch must refine a provisional preview. Serialize broker answers with current-capacity
    snapshots, including uploads, so an early notification cannot be lost. *(#68 final verification)*
82. **Device loss invalidates every retained owner.** Test all working, retiring, recoverable and
    diagnosed states, not only Visible. Pin checkpoint generation guards and upload-stage error
    classification with mutations. *(#68 final verification)*

83. **Scrubber geometry survives phase changes.** Probe the rendered centres at End
    before Down, during Move and after Up; test pill/thumbnail positions and focus,
    not only mounted presence. Named focus scenes must exercise their own focus request.
    Keep marker, pointer and focused previews in one coordinate space. Read the pill's
    own text against fixture-derived row/month expectations; exercise inactive presses
    while ticks fade, rather than checking only absent markers. *(#43)*

84. **Refinement never downgrades a sharper preview.** Texture leases carry actual coverage; a reduced upload releases itself when an existing preview is sharper. Pin full-size recovery, capacity epochs at admission and wake, and stale index failure/retry identities. Public delivery must enforce broker ordering. *(#82 wiring prerequisites)*

85. **Epoch stamping answers the live phase.** Decode progress must not consume a capacity increase before upload replay. Only a matching capacity diagnosis stamps its evaluated epoch; stale replies release payloads and still replay capacity to wake recovery. *(#82 follow-up local review)*

86. **Recovery rejects late success from a failed index attempt.** Failed then Indexed must release the payload and stay Recoverable; retry requires a fresh attempt in the same source generation. Pin actual uploaded coverage independently of the requested plan. *(#82 independent verification)*

87. **Diagnosis and publication are different epochs.** Only capacity diagnoses consume their own recorded epoch; decoder/content failures preserve refusal history. A released Complete payload cannot certify a retained provisional view. Keep every state-machine summary in sync with added recovery variants. *(#87 round 1)*

88. **Benchmark observers are exercised by dispatch.** Assert actual trace arguments and labelled
    paths in fixture and paired modes, pin fixed window defaults, and test a positive frame delta.
    Place counter observations at the intended CPU endpoints, reject late lifecycle probes and
    directories as binaries, and prove failure fixtures reached the mocked operation.
    *(#79 bench cross-model review)*
89. **Every observer has an external deadline.** Bound every observer process, including endpoint probes; test a source that never reaches EOF and a process that ignores TERM. Reject reader failures rather than substituting a zero delta. *(#90 follow-up)*

90. **Docs diff is owned by this PR.** `git diff origin/main -- docs/` shows only edits this PR
    owns; no section of `decisions.md` or `ledger.md` is deleted or reverted by a stale copy.
    *(#88 stale decisions overwrite)*

91. **Broker cancellation is preemption, not failure.** Resize-cancelled current/prefetch work must resume without Retry UI. Full-plan complete output must settle at source coverage. Drop a GPU completion callback without invoking it: retain its charge until confirmed device teardown, and ensure a late old acknowledgement cannot refund a newer lease. Pin pure-release capacity wakes. *(viewer slice 3a review)*

92. **A publisher must not wake itself forever.** A provisional upload and its own retirement/mount epochs cannot restart the same image without an earlier external change. Preserve external wakes. After shrinking, old preview bytes must not lend their envelope to new Fit allocations. Reconcile queued physical completion before returning retirement effects, and validate resize identities after polling without losing prior effects. *(viewer broker local review)*

93. **Mount and retirement acknowledge exact ownership.** A failed replacement cannot open resize admission with an insufficient old preview; sufficient shrink reuse remains valid. Invalidate an image when its broker retires its texture. Close reconciles queued completions without presenting uploads, and raw owner Drop uses the same abandonment notice as callback Drop. *(viewer broker second local review)*

94. **Progress is shared explicitly, settlement survives unwinding.** Drive two provisional/reduced-plan neighbours to idle without new demands; carry non-progress through mount and retirement while preserving genuine external wakes. Assert mounted identities and triggering retire effects, not just quiet queues. Closing duplicate tickets cannot poison owned work. Panic in raw/callback/complete GPU destruction must publish abandonment, and a real consumer must be scheduled before a fallible observer. *(viewer broker third local review)*

95. **Bound channels from all producers, and distinguish Fit from regions.** Enumerate each move-only owner's maximum notices and slot-reuse point; test the full aggregate through the production channel constructor. A source-limited Complete Fit may settle below its box, but Complete region output must cover the requested rect and level. *(viewer broker final local review)*

96. **Classify publications at dispatch, and unwind across the whole transfer.** Pair release/upload notices in both orders in one poll and assert the neighbour's actual wake. Test cross-kind completion both ways. Block texture disposal during CPU destructor unwinding and poll at that barrier: no capacity refund may precede disposal, and the image must receive its terminal failure afterward. *(viewer broker bounded local loop)*
- Drop CPU and GPU owners during an existing outer unwind in isolated subprocess tests; a panicking payload destructor must not abort the window or publish an early GPU refund.

97. **Teardown is a scoped capability, not an integer release.** Bind abandonment acknowledgements to their runner; only consumed Abandoned slots accept them. Test colliding IDs across controllers and reject premature worker/texture teardown. Isolate CPU and GPU destructor panics separately, preserve previews for uploads completed in the same batch, and settle estimator panics. Visible source-limited Fits must reopen resize gates; empty-preview shrink must retain the new intent. Pin short region output in both dimensions and share settlement policy. Incompatible coverage must preserve the old usable preview and fence only the rejected incoming texture. *(#105 hosted round 1 and independent re-check)*

98. **Input bounds precede output bounds.** Does a list read copy whole records out of SQLite
    before an answer byte cap applies? Bound input bytes per read and per record, keep progress
    for an oversized row, bind pagination without wrapping, and count unjoined completions in
    admission limits. A summary read across two locks must apply the *listed* section's privacy
    rule, and page selection and delivery must use one order. *(#108 hosted round 2)*
99. **Upload retries bind to source content.** A replaced or missing source must restart Read/hash and invalidate old ciphertext, never resume a stale PUT. Pin chunk finality, separate headers and the exact dedupe hash parameters with independent fixtures. Reject early Created in every stage, including Put and Cancelling. A failed committing worker does not certify non-commit: cancel must reconcile before discard, and a failed query must remain recoverable. A committing failure with no recorded evidence is known pre-commit: restart or settle it without querying. Abort/query acknowledgements must be distinct from ordinary worker failures. Retain the original commit evidence across every retry and cancel until absence is confirmed; assert the entire cleanup/result batch. *(#114 cross-model and hosted rounds 1–2; #135 hosted round 3)*
