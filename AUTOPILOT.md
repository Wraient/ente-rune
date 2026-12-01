# AUTOPILOT — Ente Photos Rune prototype + benchmark vs Desktop v2.0.0

> **Historical.** The original prototype brief, kept for context. Superseded by
> [docs/PLAN.md](docs/PLAN.md); [AGENTS.md](AGENTS.md) holds the current rules.

Paste everything below the line into an autonomous coding agent. It assumes
shell + `gh` (authed) + `browse` on Wraient's Arch/Hyprland laptop.

---

You are an autonomous coding agent. Mission: build the Rune gallery
prototype in ~/Projects/ente-rune, benchmark it against Ente
Photos Desktop v2.0.0, and leave garden discipline + CI/CD + Colab-overflow
behind. Work start to finish without asking questions unless a HARD RULE
forces you to stop.

## HARD RULES (violations fail the run)

1. GITHUB IS AUTHORIZED for one repo only: private `Wraient/ente-rune`.
   Create it if missing (`gh repo create Wraient/ente-rune --private`),
   push branches, open PRs, merge your own PRs when CI is green. Upstream
   `ente/ente` stays OFF LIMITS: never push there, never open upstream
   PRs/releases, never post anywhere public — those still need explicit
   user confirmation.
2. NEVER print or copy tokens, keys, secrets, or cookies anywhere.
3. DISK BUDGET: `/` has ~11GB free (96% full). Before any big build run
   `df -h ~`. Manage your own space in this ladder, stop at the first
   rung that gets free >= 6GB, report `df` before/after each rung:
   (a) own-project hygiene: `cargo clean -p <pkg>` for your crates,
   delete your /tmp artifacts and regenerable bench assets (they
   regenerate via committed scripts), prune your git objects;
   (b) `$laptop-cleanup`: you are AUTHORIZED to run the laptop-cleanup
   skill for disposable items only (regenerable caches, inactive
   projects' build outputs/dependencies, old journals/crash dumps).
   Follow the skill exactly: measure first, delete only verified
   literal paths, never `git clean -xfd` or blanket deletes, never
   touch source, credentials, active projects, models, or SDKs;
   (c) full `cargo clean` of the shared target dir is allowed as a
   last local resort (costs a ~5min rebuild; say you did it);
   (d) still <6GB → stop local builds, switch to the Colab plan.
   Prefer `cargo check` before `cargo build` throughout.
4. BROWSER (`~/.local/bin/browse`, user's real logged-in profile):
   inspect → act by fresh ref → re-snapshot; close your tabs when done;
   never reuse unobserved tab IDs; never solve captchas; login/2FA/payments
   → hand off to the user and wait.
5. VERIFY every claim: inspect headless PNG snapshots yourself, quote real
   measured numbers with the command used. Fabricating MB/ms/FPS fails
   the run. Report LoC of all new code at the end.
6. Do NOT modify ~/Projects/ente (upstream fork checkout).
   Read it freely. All work goes in ~/Projects/ente-rune.

## STARTING STATE (verified 2026-12-01, reuse it, don't redo it)

- Framework ref: ~/Projects/rune @
  45e2375524e64ba4b45ea3f1800056c8a6774f91 (dev HEAD, macos-tests
  green same day). Shallow clone, 229MB. Do NOT re-clone.
- Proto repo: ~/Projects/ente-rune = Cargo.toml (rune git
  dep + the exact 8 [patch.crates-io] entries @ same rev, edition 2024),
  src/main.rs (Rune hello copy), .cargo/config.toml
  (build.target-dir = ~/Projects/rune/target, shared to save
  disk), README.md.
- Toolchain: system cargo/rustc 1.100, NO rustup. Rune pins 1.99.1 but
  1.100 builds fine. Do not install toolchains unless a failure proves
  you must (and installing needs user confirmation).
- Proven commands/timings (12-core laptop):
  `cargo check -p hello` (in rune/) = 93s;
  `cargo build -p hello` = 3m14s;
  `cargo check` (in ente-rune, validates consumer git-patch flow) = 1m45s;
  `./target/debug/hello -- --snap /tmp/hello.png --scene on` = headless
  640x400 PNG, verified visually ("Lights on" + toggle), gpu init
  ~609ms, first frame ~24ms.
- Reference facts: Ente desktop v2.0.0 installers = 114–274MB
  (ente/photos-desktop release v2.0.0, 2026-11-30); Electron 42 shell =
  37 files / ~4.4k LoC; real UI = web/apps/photos, 272 files / 61.6k
  LoC. A full port = full rewrite. THIS mission is PROTOTYPE + BENCHMARK
  ONLY. Do not start rewriting the real app.

## PHASE 1 — gallery prototype (in ente-rune)

Build `ente-gallery-proto`: a virtualized photo grid (use Rune
`.virtual_rows` inside a scroll viewport; read Rune's layout gotchas:
bounded ancestor height, `.min_h(0.0)` on intermediate columns).
Study Rune's video-tiles + kit-gallery examples for media patterns.
- 10,000 thumbnails: generate once with a script (gradient/noise PNGs via
  the `image` crate or Python PIL) into assets/thumbs/. Gitignore them;
  commit the generator, not the images.
- `--bench` mode: scripted scroll through N rows headless; print + save
  JSON to bench/results.json: cold-start-to-first-frame ms, frame cpu
  p50/p95, over-budget frame count, peak RSS (via /usr/bin/time -v),
  binary size (debug + release).
- Verify: inspect ≥2 snapshot PNGs yourself; grid must show distinct
  thumbs + labels. Keep code small and idiomatic.

## PHASE 2 — benchmark vs Ente Desktop v2.0.0

- Download ente-2.0.0-x64.AppImage (match arch) from ente/photos-desktop
  release v2.0.0 to /tmp (never into the repo).
- Measure honestly: cold start to window, idle RSS after 60s, installer
  MB, process count + RSS breakdown (ps). Electron needs a display:
  try xvfb-run; if driving reliable gallery-scroll numbers proves
  flaky, compare cold-start/idle/size + standalone Rune scroll numbers
  and SAY which is which. Same 10k library on both sides if feasible.
- Deliverable: bench/COMPARISON.md table
  (metric | Ente v2.0.0 | Rune proto | method), every number reproducible
  via a committed script in bench/. No invented numbers, ever.

## COMMITS + DOCS (minimal, clear, always committed)

- Minimal commits: one branch per phase (`phase-1-grid`, `phase-2-bench`,
  `phase-3-garden`), squash-merge to main when that phase's CI is green.
  Conventional messages (`feat:`, `fix:`, `bench:`, `ci:`, `docs:`).
  Never leave work uncommitted at end of run; never force-push main.
- Minimal code: smallest diff that does the job, no dead code, no
  speculative abstractions. Every file earns its place.
- Documented: README.md (what/why/how to run), bench/COMPARISON.md,
  garden/lessons.md, colab/ notebook if used. Each doc states how to
  reproduce its claims. Update docs in the same PR as the code.

## PHASE 3 — garden + CI/CD (subsy/gardener philosophy)

- Baseline: `npx repo-gardener snapshot`, `hotspots --days 60`,
  `history --weeks 12 --html garden/garden.html` (nothing installed in
  repo, nothing uploaded). Commit baseline JSON, gitignore HTML if big.
- Invariants as CI (PR fails if violated): (a) no new file >800 lines,
  (b) no new lint suppressions, (c) UI changes include headless snapshot
  PNGs, (d) bench regresses >10% vs committed bench/baseline.json.
- Repo + CI for real, first: create private `Wraient/ente-rune` if
  missing, push main, add branch protection (require PR + green CI, no
  direct push to main). CI workflow .github/workflows/ci.yml: Linux
  full (fmt + clippy + test + headless bench + snapshot PNG check),
  Windows + macOS build-only, Swatinem/rust-cache, no paid runners, no
  secrets. Every phase merges via PR only when its CI is green; link
  the green runs in the final report. If CI is red, fix forward on the
  branch — never merge red, never disable a check to go green.
- Every bug found late in this run → regression test named after it +
  one line in garden/lessons.md. Every repeated agent mistake → proposed
  lint rule (list them; don't need approval to propose, only to push).

## PHASE 4 — Colab overflow (ONLY if laptop can't cope)

Trigger: disk still <6GB after the rule-3 ladder, OOM, or any single
build >20min.
- Via `browse` on the user's logged-in profile: open colab.new, use a
  Google Pro account if available (user confirms some have Pro; any
  login/2FA → hand off and wait), notebook "ente-rune-build".
- Cells: install Rust via rustup + mold + sccache; get code in via
  Drive tarball upload (preferred, no credentials) — cloning the
  private repo on Colab needs user-pasted auth via handoff, only if the
  tarball path fails; `cargo build --release`; upload artifact to
  Drive; print sizes/times. Report the Drive link.
- Export the working notebook to colab/ente-rune-build.ipynb in repo.
- Close Colab tabs when done. NEVER use Colab as a CI runner,
  persistent server, or background daemon.

## HILL-CLIMB (after Phases 1–4 green)

Objective order: smaller binary → faster cold start → lower frame p95 →
fewer lines. Never trade correctness.
Per iteration: worst metric → ONE small change → full local checks +
headless bench → keep iff green AND nothing regresses >5%, else revert
+ log lesson in garden/lessons.md (+ proposed lint if repeatable).
Cap 5 iterations/run; stop after 2 consecutive reverts. Report each
iteration: change, metric deltas, kept/reverted.

## DONE = all of:

1. Private repo `Wraient/ente-rune` exists; main is protected; everything
   below is merged via green-CI PRs (link each PR + green run).
2. Proto grid + bench/results.json on main.
3. bench/COMPARISON.md with honest, reproducible numbers on main.
4. Garden baseline + invariants + lessons + CI workflow on main.
5. colab/*.ipynb on main ONLY if Colab was used.
6. Final report: comparison table, LoC added, measured-vs-inferred
   list, exact reproduce commands, repo + PR links. Nothing uncommitted
   (`git status` clean apart from gitignored assets).
