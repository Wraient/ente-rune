# ente-rune

Native Ente Photos desktop client (Linux, macOS, Windows) on the Rune UI framework. Decisions D1–D10
live in [docs/PLAN.md](docs/PLAN.md); tiers and dependency rules in [ARCHITECTURE.md](ARCHITECTURE.md).

## Where code goes

| Tier | Path | Holds | May depend on |
|---|---|---|---|
| App | `apps/desktop` (`ente-desktop`) | Thin `main.rs`; `lib.rs` composes the window shell, features and `--scene` list | everything below |
| Feature | `features/ente-feature-<id>` | One user flow (auth, gallery, viewer…): its state machine, view, keys | `crates/*`, never another feature |
| UI | `crates/ente-ui` | Ente tokens (colour, spacing, radius, type) and shared Rune widgets | Rune |
| Headless | `crates/ente-sync`, `ente-store`, `ente-media` | Network, sync, login, SQLite, decode, caches | `vendor/ente/*`; never Rune or `ente-ui`, even transitively |
| Vendor | `vendor/ente/*` | Upstream Ente Rust crates, vendored by script with a recorded rev and patch list | vendored code only |

Shared behaviour moves down a tier; it never travels sideways between features. No Ente logic in
the app shell. Names: `ente-<thing>` crates, `ente-feature-<id>` features, kebab-case dirs.

## Rune pin

Every Rune git line (the `rune` dependency and all eight `[patch.crates-io]` entries) uses one
exact `rev`. To bump: change every rev together, refresh `scripts/reference/rune-Cargo.toml` with
`git -C <rune-clone> show <rev>:Cargo.toml` (keep its first comment line), and run
`scripts/guardrails.sh`, which runs Rune's `check_rune_pins.py`. Framework bugs are fixed in Rune
first; don't work around them here.

## Parity with the Electron app

The official app ([ente/ente](https://github.com/ente/ente): `web/apps/photos`, `web/packages`,
`desktop/`) is the reference for behaviour and look.

- **Parity or better:** every user-visible domain must match Electron or improve on it. Resource
  savings must never cost supported media or features. An intentional difference needs evidence
  that it is no worse for the user; otherwise record a parity gap and track the work.
- **Match it:** before changing what a user sees or does, read the official source, match it, and
  cite the file (`web/apps/photos/src/...`) in a comment at the site.
- **Local source:** `scripts/ref-src.sh` prints this machine's clone of the official repo from any
  worktree (set `ENTE_REF_SRC` under `[env]` in the main checkout's `.cargo/local.toml`). Read it;
  never modify it. Behaviour claims cite `path:line` at a recorded rev, not second-hand notes.
- **Ledger:** record each implemented area, or an intentional difference with its evidence, in
  [docs/parity/ledger.md](docs/parity/ledger.md).
- **Don't copy bugs:** when improving plainly buggy official behaviour, cite the evidence in a
  comment and in the ledger.

## Explicit state machines

No implicit state machines. Any behaviour with modes or phases is an explicit state machine:
login and session, sync and retry, thumbnail loading, viewer, dialogs, focus, quit, animation.

- **No encoded state:** don't encode state in combinations of `bool`s, `Option`s, timestamps,
  counters, `loading`/`pending`/`dismissed` flags or high-water marks.
- **Shape:** one `enum <Name>State` whose variants carry only the data valid in that state, so
  illegal states can't be represented; one transition `step(&mut <Name>State, <Name>Event) ->
  Vec<<Name>Effect>`. Effects (I/O, timers, redraws, focus moves) are returned for the caller to
  run, never performed inside `step`.
- **Async:** timers and async completions arrive as events carrying the attempt they answer; an
  answer for an attempt the state no longer holds changes nothing.
- **Upstream machines:** where the official app or a vendored crate (e.g. `LoginFlow`) already has a
  machine for the same behaviour, match its states and transitions.
- **Touched code:** if you touch code containing an implicit state machine, convert it in the same
  change.
- **Designs are code:** a new machine is specified as Rust, not prose: the first PR ships the
  `State`/`Event`/`Effect` enums, a `step` whose `match` names every state × event pair (no wildcard
  arms over these enums; unhandled pairs are written out and return no effects), and named test
  stubs, with a short prose doc beside it. Secrets use a redacting, zeroizing type from that first
  commit, never a `String` in a `Debug`/`Clone` event.

## Performance

- **Idle is zero frames:** `poll` returns true only when visible state changed; a loop stops asking
  for frames when its work ends. Background results wake the UI through Rune's waker.
- **Never block the UI thread:** no filesystem, network, crypto or decode work in view, input or frame
  callbacks. Start slow work after the first frame. One tokio runtime, on a background thread owned
  by `ente-sync` (PLAN D3); none on the UI thread.
- **Bound every cache** in entries and in decoded bytes (thumbnail pixels start at 48 MiB active /
  24 MiB idle, PLAN D6). Build only mounted rows (`virtual_rows`).
- **No idle churn:** no periodic log or state writes while idle.
- Perf claims come from measured, paired runs; say what a headless number leaves out.

## Tests

- Headless crates (sync, store, media, vendored crypto) get focused unit and integration tests;
  label fixtures/mocks versus the real service, and never put credentials in tests or fixtures.
- UI is verified with named headless scenes: `cargo run -p ente-desktop -- --snap out.png --scene
  shell` (`--theme light|dark`). Look at the PNG. Add a `--scene` for every new screen state.
- End-to-end journeys run through `ente-desktop --agent` with `scripts/agent-drive`
  (`docs/garden/agent-driver.md`); never drive the real window with OS automation.
- CI compares rendered scenes against the golden baselines in `tests/visual/baselines/`; when the UI
  intentionally changes, regenerate them with the `visual-baselines` workflow and commit the update in
  the same PR (procedure in `docs/garden/mechanical-checks.md`).
- Test behaviour, not wiring: no tests that restate a view's builder calls.
- Vendored crates keep their upstream tests and lint policy; `scripts/clippy.sh` and
  `scripts/test.sh` select first-party packages only.

## Before pushing

1. `scripts/guardrails.sh` — seconds, no compile: layering, crate names, `#![forbid(unsafe_code)]` on
   every crate root, `[lints] workspace = true`, 800-line `.rs` cap (ratchet:
   `scripts/file-size-exceptions.json` ceilings only go down), `// reason:` on every
   `#[allow(`/`#[expect(`, no machine home paths, Rune pins, and the PR size budget (warn-only
   locally; CI gates it).
2. `scripts/pre-pr.sh` (fast): guardrails, script fixtures, fmt, and `cargo check` plus the tests
   of only the crates touched vs `origin/main`, compile/test work through `build-slot`
   (guardrails and fmt run direct). `--full`
   adds the whole-workspace clippy (`-D warnings`), all tests and the stress re-runs.
3. Open a draft PR early and let CI do the heavy work: the full clippy/test set, a release-quick
   build, headless snapshots (artifact `snapshots`) against the golden baselines, and macOS/Windows
   builds.

## Pre-PR loop (every agent, every push)

Locally, run only the fast `scripts/pre-pr.sh`; CI does the heavy work. Open a draft PR early:
CI, CodeRabbit and the cross-model review start together on it, and the implementer fixes every
realistic Major finding in one batch. Implementers and reviewers also follow
[docs/garden/agent-protocols.md](docs/garden/agent-protocols.md): prove every fix, scan for
regressions, mutation-verify claimed test pins.

1. `scripts/pre-pr.sh` (fast): guardrails, fmt, `cargo check` plus the tests of only the crates
   touched vs `origin/main`, through `build-slot`; a local CodeRabbit review runs only when the
   CLI is signed in. `--full` adds clippy, all tests and the stress re-runs (CI runs the full
   clippy/test set).
2. **Cross-model review.** A reviewer that is a *different model* from the author reviews the whole
   diff against [docs/garden/review-checklist.md](docs/garden/review-checklist.md) and
   [docs/garden/decisions.md](docs/garden/decisions.md), given the diff, the checklist and the task,
   with no access to the author's reasoning, and returns file:line findings. It starts with the
   draft PR, in parallel with CI and CodeRabbit. Spawn it yourself if your harness can; otherwise
   the orchestrator runs it. When your harness can do neither, an optional tool is
   `scripts/xreview.sh` (hosted free-model route via OpenCode, run on the commit you are about to
   push -- no push needed). This sends private source to an external provider: it is opt-in, never
   a silent default. Read the data-handling terms in `docs/garden/mechanical-checks.md` and set
   `XREVIEW_AUTHOR_MODEL` before choosing it. Same-model self-review missed every gap in #19.
3. Fix every realistic **Major** finding in one batch, with a test that fails without the fix.
   Minor, nitpick and hypothetical findings never block merge and get no fix rounds: reply briefly
   (a rebuttal, or a deferral to the per-PR `review-followup` issue), then resolve the thread.
   Decisions that overturn a finding go in [docs/garden/decisions.md](docs/garden/decisions.md).
4. Agents never end a turn while a build or CI run they started is pending: wait for it in the
   foreground, e.g. `gh run watch <id> --exit-status`.
5. In the PR body, list what the loop caught and fixed, plus anything deliberately left (with
   evidence) under **Pre-PR loop**.

`.githooks/pre-push` runs the no-compile half (guardrails, fmt) on every push; enable it once per
clone with `git config core.hooksPath .githooks`, and never bypass it with `--no-verify`.

**Gardening:** every bot or reviewer finding that this loop missed adds a checklist line, or a
`scripts/guardrails.py` check if it is mechanical, in the PR that fixes it.

## Hygiene

- Never commit machine paths (`/home/<user>`, `/Users/<user>`), hostnames, session IDs, credentials
  or tokens; write repo-relative paths. Never print secrets in output or logs. Test-account
  credentials live outside the repo; source them, never echo them.
- Lint suppressions are a last resort, each with `// reason:` explaining the specific exception.

## Pull requests and the merge gate

- **Size budget:** 1,000 changed lines per PR, excluding tests, fixtures, docs, `vendor/`, benches and
  `Cargo.lock`; CI fails a PR over budget (local guardrails only warns). Split larger work by
  capability, or add the `size-exception` label **and** a matching
  [decisions](docs/garden/decisions.md) entry explaining why it cannot split. (#4 at +7.5k lines took
  20 commits, 44 threads and 16 hours.)
- **No stacking:** branch from `main`, never from another open PR. Dependent work lands a small
  interface PR first (types and state-machine enums), then parallel slices on main; never stack
  slices on an unmerged PR.
- Small PRs, one concern each; [Conventional Commits](https://www.conventionalcommits.org/) titles
  (`feat:`, `fix:`, `chore:`, `docs:`, `refactor:`, `test:`, `perf:`, `ci:`). No AI attribution or
  co-author lines in commits or PR bodies.
- **Merge gate:** squash-merge only when every CI check is green **and** every realistic Major
  review finding is fixed or rebutted with evidence, and its thread is resolved (finding rules in
  [docs/garden/review-checklist.md](docs/garden/review-checklist.md)). Minor, nitpick and
  hypothetical findings never block (next bullet). Never force-push `main`.
- **Sub-Major findings:** Realistic Critical and Major findings still block until fixed or rebutted. Every
  finding below Major from CodeRabbit, Greptile or Codex-bot (Minor, Trivial/nitpick,
  "architecture" notes) is not fixed in that PR and gets no fix rounds: put all of them in one
  follow-up issue per PR titled `Follow-ups from PR #N review`, label it `review-followup`,
  checklist with thread links, reply to each thread with the issue link (or a brief rebuttal when
  it is simply wrong), then resolve it.
- **WIP limit:** up to about 8 open feature PRs and concurrent agents, prioritised along the MVP
  path (login → gallery → viewer → wiring → logout). Concurrent PRs must own disjoint file areas: one
  agent per crate, module or feature area, named in its brief, so branches never edit the same files.
  A feature PR changes product behaviour (`feat`/`fix`/`perf`); docs, CI and bench PRs don't count.
  Review gates are unchanged by concurrency. This is orchestrator-enforced, not a CI check: open a PR
  only for work the orchestrator assigned.
- `main` is branch-protected, admins included: changes land by PR with the `guardrails`, `linux`,
  `build (macos-latest)`, `build (windows-latest)` and `CodeRabbit` checks green (Greptile reviews
  when it has credits but is not a required check), every conversation resolved, linear history, no
  force pushes or deletion. Branches no longer need to be up to date with `main` to merge
  (protection must not require up-to-date branches): main CI on push is the backstop, and a red
  `main` is fixed first. Realistic Major bot findings still need a human-checked fix or evidence-backed
  rebuttal; protection can't judge that.

## Disk and machine etiquette

- Prefer `cargo check`. Check free disk (`df -h ~`) and memory before a build: at most two cargo
  builds at once on this class of machine (about 14 GB RAM), only while at least 10 GB of disk and
  6 GB of RAM are free; otherwise one at a time, waiting for the cargo lock. Stop below 5 GB of disk.
  Agents in separate worktrees may use their own target dir when sharing one serialises them. Never
  `cargo clean` a shared target directory.
- A shared target can serve another worktree's build of a crate whose source differs: phantom
  "missing item" errors, or a test run executing another branch's binary (a stress rerun counted
  121 tests in a tree with 124). A branch that changes vendored crates or a first-party crate's
  public API builds, tests and mutation-checks with its own target (`CARGO_TARGET_DIR=$PWD/target`)
  and deletes it after pushing. So does any mutation run (a reviewer reverting a fix in a scratch
  worktree rebuilt `ente-sync` into artifacts the author's run then linked). Never work around it by
  touching sources or reusing partial results.
- Machine-local overrides go in the gitignored `.cargo/local.toml`, which `.cargo/config.toml`
  includes when present. A low-disk example that shares Rune's build artifacts:

  ```toml
  [build]
  target-dir = "/path/to/rune/target"  # shared with a Rune checkout at the same rev
  jobs = 6

  [profile.dev]
  debug = "line-tables-only"
  incremental = false                  # trades rebuild speed for disk; drop it if disk allows
  ```

- Release builds use fat LTO, one codegen unit and `strip`; `--profile release-quick` (no LTO) is
  for CI and local smoke runs. Panics unwind so a crashed worker can be isolated from the window.
