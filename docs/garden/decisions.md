# Settled decisions

Review bots (CodeRabbit, Greptile, Codex) and reviewers read this file. Each entry was decided with
evidence on a PR; don't re-raise it as a finding. To challenge one, show new evidence; otherwise a
finding that repeats an entry here is answered with a link to it. Authors add an entry whenever they
rebut a finding with evidence, so the next push doesn't get the same finding again.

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

## Product rules

- **Visible thumbnails are always sharp.** The decoded-pixel target (48 MiB active, PLAN D6) bounds
  the prefetch ring, not the visible set: the visible set is bounded by window pixel area and an entry
  cap and may exceed 48 MiB on large, high-density windows. At rest, only visible tiles are held.
  Not a defect. *(docs/design/thumbnails.md; #4)* Capping the visible set on 5K screens is tracked in
  #10.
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

## Intentional differences from the official app

Recorded with evidence in [docs/parity/ledger.md](../parity/ledger.md). Current auth-flow ones
(docs/design/auth.md §8):

- No sign-up in S3: link out to the web app.
- No custom-server field in S3 (the official app hides it behind a developer dialog); deferred to the
  settings slice.
- Resend code and code submission are mutually exclusive (the official app allows Verify during a
  resend); simpler machine, no user-visible loss.
- Post-recovery key re-encryption deferred.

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
design choice, not a behavior bug, and the parity rules only diverge for plain
bugs. Revisit if upstream changes the token.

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
