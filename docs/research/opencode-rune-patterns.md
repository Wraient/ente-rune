# opencode-rune patterns for ente-rune

Researched 2026-12-01 (read-only) against `anomalyco/opencode-rune` @ `495fbb7` (shallow clone at `~/Projects/opencode-rune`) and Rune @ `45e2375` (`~/Projects/rune`, the same rev opencode-rune pins). All paths below are relative to opencode-rune unless they start with `rune/`. Nothing was compiled.

**In short:** copy their layering (apps → features → crates, enforced by script), the threads-plus-`Waker` model for async work, the explicit state machine rule, the cheap-guardrails-first CI, and the strobe launch bench. Do **not** copy their "no tests" rule, the Luau plugin tier, or their 2.8k-line release workflow.

---

## 1. Workspace and crate architecture

### Tiers ("progressive disclosure")

| Tier | Dir | Rule | Evidence |
|---|---|---|---|
| 1 | `plugins/` | Luau plugins, hot-reloaded, no Rust compile (opencode only) | `ARCHITECTURE.md:9-13` |
| 2 | `features/<id>` → crate `opencode-feature-<id>` | Flat layer. **Zero cross-feature deps.** Entry points are `&mut dyn <Name>Host` (not generic) so `apps/desktop` doesn't re-monomorphize leaf code | `ARCHITECTURE.md:15-17`, `docs/fast-builds.md:102-111` |
| 3 | `crates/` | Kernel, UI foundation, headless runtime, storage, platform, embeddable views | `ARCHITECTURE.md:51-84` |
| 4 | `apps/` | `desktop` (lib `opencode_desktop` + thin `main.rs`), `web` (wasm), `installer`, Windows thin-exe/dll split | `ARCHITECTURE.md:86-97` |

Dependencies only point **downward**, the graph has no cycles, and `crates/*` never depend on `features/*`. All three are computed from `cargo metadata` (`ARCHITECTURE.md:282-289`). For the per-core-crate isolation lists (for example, `opencode-search` must not reach `rune` even transitively), see `ARCHITECTURE.md:284-289`.

### Where UI state, domain logic, networking and persistence live

| Concern | Where | Notes |
|---|---|---|
| Headless domain plus state machines | `crates/opencode-runtime` (no UI/storage deps, `forbid(unsafe)`), `crates/opencode-servers` | `ARCHITECTURE.md:71,73` |
| Protocol client (HTTP/SSE/WS) and the data model | `crates/opencode-kit` ("free of app-specific concepts") | `ARCHITECTURE.md:67` |
| Persistence | `crates/opencode-storage`: one SQLite database per process. Reads are hydrated into memory for the first frame. Writes go behind (state is coalesced for 250 ms, documents for 500 ms). Tier-0 rows are written with `synchronous=FULL`, and flush hooks run on hide, close and quit | `crates/opencode-storage/src/lib.rs:1-12` |
| Platform I/O | `crates/opencode-platform` (`PlatformPaths`, `wall_ms`, `StoragePort`). `clippy.toml` bans `std::env::var` and `SystemTime::now` everywhere else | `clippy.toml:1-6` |
| UI foundation and design system | `crates/opencode-ui` (palette, themes, dialog sizes, scroller, popover, toast, keymap). It must not depend on runtime or storage | `ARCHITECTURE.md:75,286` |
| Kernel registries | `crates/opencode-kernel`: `StateSlots` (typed `Slot<T>` with O(1) index), `OverlayDispatcher`, `LifecycleScheduler`, `CommandRegistry`, `Feature<S>::register` | `ARCHITECTURE.md:66,156` |
| App shell | `apps/desktop/src/{shell,session,workspace,surfaces,dialogs,stories}/`, with at most 10 root `.rs` files and `struct App` at most 94 fields (ratchet) | `ARCHITECTURE.md:99-118,291-292` |

New feature state goes into `StateSlots`, registered in `Feature::register`, never as a new field on `App` (`AGENTS.md:13`, `ARCHITECTURE.md:123`).

### Async work and an idle UI thread

- **No tokio, no async runtime.** No `Cargo.toml` in the repo mentions tokio. HTTP goes through blocking `ureq` 3 (`Cargo.toml:97`) on worker threads. About 80 files spawn threads.
- Pattern: a long-lived worker pool (`crates/opencode-plugin-runtime/src/tasks.rs:1-66`, 4 workers). They are long-lived because thread start and exit on Windows takes the loader lock and stalled the UI for 100 ms or more (`:4-7`). Workers write results into shared state and call the Rune `Waker`. On wasm the same code runs on `rune::task::spawn` fibers (`:59-66`).
- Image fetches use the same shape. `MediaStore` keeps a fetch queue thread plus a `Condvar`, and calls `wake()` when a fetch lands (`crates/session-view/src/images/cache.rs:280-320`).
- Frame loop: `AppSpec { setup, poll, on_key, scenes, fonts }` (`apps/desktop/src/lib.rs:205-218`). `setup` hands the `Waker` to every subsystem (`apps/desktop/src/tick.rs:165-185`). `poll` runs a 4-phase scheduler (Ingest → Derive → React → Persist, with named stages ordered by Kahn's algorithm and validated at startup) and **returns `bool` meaning "visible state changed"** (`tick.rs:17-75,146-162`, `ARCHITECTURE.md:158-171`). Timers use `tx.wake_at(t)` (`tick.rs:131-134`).
- Rune's own rules (`rune/AGENTS.md:52-66`) say the same:
  - Start slow work in `on_ready`, after the first frame.
  - `poll` returns `true` only when visible state changed. An idle window draws nothing.
  - Use `virtual_rows` and build only mounted rows.
  - Bound every cache in entries **and decoded bytes**.
  - No file I/O on the UI thread.
  - No periodic log rewrites while idle.
- Deferred work: `opencode-runtime::idle::AFTER = 1s` of no input before put-off work starts (`crates/opencode-runtime/src/idle.rs:1-15`). Memory reclaim is an explicit state machine (`Rested | Scheduled{due}`) that sweeps every 30 s only while active (`apps/desktop/src/shell/memory_reclaim.rs:1-30`).
- Image memory budgets are constants: `PIXEL_BUDGET 48 MiB` (24 MiB at rest), `REF_BYTES_BUDGET 24 MiB`, thumbnails at most 480 pt (`crates/session-view/src/images/cache.rs:15-40`). **Copy this exactly for the Ente grid.**

### Explicit state machines (a hard rule)

`AGENTS.md:53-63`: any behaviour with modes or phases is one `enum State` plus `step(&mut State, Event) -> Effects`. Effects are returned, not performed, and timers and async results arrive as events. Rune ships the same rule and helper (`rune::machine`, `rune/AGENTS.md:47-50`). Their feature scaffold generates `<Name>Phase/Event/Effect + step` (`ARCHITECTURE.md:143`).

### Screens and routing, theming, icons, fonts

- **Routing:** `Route` enum on `App` (`tick.rs:13`, `s.route == Route::here(..)` at `:122`). Overlays and dialogs register on declared layers and key bands (`ARCHITECTURE.md:173-189`). Dialogs **must** use `DialogSize` presets (Normal 480×368 / Large 680×600 / XLarge 880×680), enforced by `scripts/dialog-size.sh` (`AGENTS.md:36`).
- **Theme tokens are generated from the upstream web app.** `apps/desktop/assets/theme.json` is generated from `@opencode/ui` by `apps/desktop/tools/theme.py`, and `themes.json` comes from `tools/themes.ts` (`crates/opencode-ui/src/palette.rs:1-2`, `themes.rs:1-4`). The palette is a `Pal` struct of semantic colours. `rune-kit` components read only semantic tokens (`Kit`), and a theme crate supplies them (`rune/crates/rune-kit/Cargo.toml` description). → For Ente: generate a `rune-theme-ente` / `ente-ui` token file from Ente web's theme.
- **Fonts:** registered by the app (Inter variable, CommitMono, OpenMono). Rune's `embedded-fonts` feature is turned off to save 1.25 MB (`Cargo.toml:73-75`, `apps/desktop/src/lib.rs:196-218`).
- **Parity with upstream:** "read the official source, match it, cite the file in a comment"; "don't copy bugs" (`AGENTS.md:46-51`). The cursor allowlist must cite the official line for every non-default cursor (`AGENTS.md:38`).

## 2. Performance practice

| Item | What they do | Evidence |
|---|---|---|
| Launch bench | `perf/launch.bench.ts`, run with **strobe** (`@hona/strobe` 0.44.1 pinned in `perf/package.json`). Cases: `first`, `cold`, `warm`, `first-new-build`, …. Targets: `none`, `small`, `big` | `perf/README.md:1-38,72-74` |
| App launch marks | `--launch-marks` prints `launch.main/window/first_frame/input_ready/content_live` in µs. The primary metric is `frame.first.presented` | `perf/README.md:38`, `strobe.json:36` |
| `strobe.json` | One app profile: release exe per OS, a throwaway home (every XDG/APPDATA variable redirected via `RUNE_DIRS_ROOT`), and `unset` of `RUNE_*`, `WGPU_*`, `XDG_*` | `strobe.json:1-40` |
| Comparison discipline | Paired A/B runs on **prebuilt exes** (the bench never builds). Results are given as a verdict, which can be "unclear" | `perf/README.md:7-21,42,84-89` |
| Linux and macOS | `perf/linux-launch.ts` (first/cold/warm, drops page cache with `posix_fadvise`), `perf/macos-open.ts` (Launch Services path) | `perf/README.md:95-126` |
| Content bench | `perf/content.bench.ts`: window → real content against a real server | `perf/README.md:52-71` |
| Idle CPU / RSS budgets in CI | **None found.** No CI job measures perf. Memory is handled through constants (pixel budgets), `procwatch` (in-process footprint and per-thread CPU, counting allocator, `rune/crates/procwatch`), and an `alloc-sites` build feature (`apps/desktop/Cargo.toml:30-32`) | `apps/desktop/src/main.rs:7-12` |
| Allocator | mimalloc, wrapped by `procwatch::alloc::Counting` and an OOM guard. Vendored `libmimalloc-sys` patch: about 11 MB less on Windows and about 46 MB less anon RSS on THP=always distros | `apps/desktop/src/main.rs:7-12`, `Cargo.toml:105-109` |
| glibc arenas | `shell::memory_reclaim::bound_glibc_arenas()` on Linux GNU | `apps/desktop/src/lib.rs:333-334` |
| Headless | Rune tooling flags in release builds (`--snap`, `--tree`, `--script`, `--html`, `--scene`, `--fixture`, `--pointer`, `--video`) (`apps/desktop/Cargo.toml:100-115`). Scripted input lives in JSON (`apps/desktop/scripts/scroll.json`), and capture scripts produce PNG/MP4 (`apps/desktop/scripts/capture-scrollbar.sh`) | |
| CI smoke | `smoke-app.sh`: `--scene no-server --snap x.png` must produce a non-empty PNG. Also `--unwind-check` (panics unwind as required) and a 10 s live launch | `apps/desktop/scripts/smoke-app.sh:1-40` |
| Startup tricks | Linux link order from a PGO-derived startup function list (`.cargo/config.toml` linker = `link-order-linux.sh`). PGO `.profdata`. macOS `MACOSX_DEPLOYMENT_TARGET=13.0` for chained fixups (19M fewer instructions before `main`). Windows static CRT and thin-exe + dll split (Defender scans the exe at 30–36 ms/MiB). Plugins start only for the first screen | `.cargo/config.toml`, `ARCHITECTURE.md:95-96`, `tick.rs:174-176` |
| Binary size | Rune `default-features=false`, keeping only the needed features (`Cargo.toml:73-76`). SQLite built without FTS3/RTREE/… via `LIBSQLITE3_FLAGS` (`.cargo/config.toml [env]`). Optional heavy features (`office`, `stories`) | `apps/desktop/Cargo.toml:19-36` |
| Profiles | `dev` (deps at opt 1, hot crates such as `rune`, `image`, `parley_engine` at opt 3), `dev-fast` (debug 0, cgu 64), `release-quick` (no LTO, cgu 16 — **Linux packages ship this**), `release-thin`, `perf` (debug 1), `release` (fat LTO, cgu 1, about 10 GB RAM, 25–60 min) | `Cargo.toml:131-196`, `docs/fast-builds.md:42-53` |

## 3. Gardening and repo discipline

| Item | What | Evidence |
|---|---|---|
| `CLAUDE.md` | Contains only `@AGENTS.md` | `CLAUDE.md` |
| `AGENTS.md` (63 lines) | Layout, **"No tests"**, Working here (guardrails before push, slow checks), Official-app parity, Explicit state machines | `AGENTS.md:1-63` |
| `ARCHITECTURE.md` (323 lines) | Crate inventory tables, a "Which file do I touch?" table, a mermaid layer graph, and every guardrail rule numbered | `ARCHITECTURE.md` |
| **No tests** | Bans `#[test]`, `tests/`, mocks, snapshot/golden files and CI test steps, enforced by arch-check Rule 7. **Ente-rune should not copy this** (Wraient's rules require focused tests; Rune itself has `*_tests.rs`, e.g. `rune-kit/src/tree/tests.rs`) | `AGENTS.md:22-28`, `ARCHITECTURE.md:294` |
| Workspace lints | rust: `unsafe_op_in_unsafe_fn=deny`, `unused_must_use=deny`, `unsafe_code=warn`. clippy: deny `await_holding_lock`, `dbg_macro`, `disallowed_types`; warn `unwrap_used`, `expect_used`, `todo`, `disallowed_methods`, `undocumented_unsafe_blocks`. Shared between `# shared-lints begin/end` markers with Rune | `Cargo.toml:198-218` |
| `clippy.toml` | `disallowed-methods`: `std::env::var`, `SystemTime::now`, raw `open_url` and reveal (sent through mockable or recordable wrappers) | `clippy.toml` |
| `#![forbid(unsafe_code)]` | Required in core crates and every feature, with an FFI allowlist validated against disk | `ARCHITECTURE.md:290,296` |
| File size | Hard cap of 800 lines per `.rs` file (no exceptions in core dirs). Repo-wide: warn above 800, error above 1500. Ratchet file `scripts/file-size-exceptions.txt` (ceilings only go down; currently empty) | `ARCHITECTURE.md:295,302` |
| Folder shape | Prefix families (`x.rs` plus 2 or more `x_*.rs`) must move into `x/`. More than 40 files warns, more than 60 errors | `ARCHITECTURE.md:303` |
| Tables check | Order tables, i18n key coverage vs `en.json`, generated-contract drift | `ARCHITECTURE.md:305-309` |
| Guardrail implementation | `scripts/guardrails.sh` → `scripts/guardrails/run.mjs` (Bun or Node 18+, no deps, about 2.4k LoC of `.mjs`). A few seconds, no compile except one opt-out step | `scripts/guardrails.sh`, `ARCHITECTURE.md:269-278` |
| Slow checks | `scripts/clippy.sh` runs `-D warnings` over the workspace **and every non-default feature set** | `scripts/clippy.sh:1-13` |
| Scaffolding | `scripts/new-feature.sh feature <id>` generates the crate, state machine skeleton, Host trait, Slot and wiring | `ARCHITECTURE.md:133-143` |
| `skills/` | Only `skills/rune-ui/SKILL.md`, which is a **product** skill (the in-app LLM's `ui` fences), not a dev-agent skill | `skills/rune-ui/SKILL.md:1-5` |
| `docs/` | `fast-builds.md`, `releasing.md`, `trying-opencode-rune.md`, `upstream-sync/ledger.{md,json}` (every upstream commit triaged as have it / N/A / differs / missing) | `docs/upstream-sync/ledger.md:1-30` |
| Toolchain | Exact pin `1.99.1` + clippy + rustfmt (the comment explains why) | `rust-toolchain.toml` |
| `vendor/` | Only `libmimalloc-sys` plus `.patch` (an RSS win). All other forks (wgpu-hal, naga, winit, sctk-adwaita, parley_engine, accesskit_*) come **from the Rune repo by git rev** | `Cargo.toml:103-130` |
| Hygiene | Keep personal paths, `*.ts.net`, session ids and credentials out of commits (`AGENTS.md:44`). Rune adds a pre-commit `rg` command for this (`rune/AGENTS.md:67-70`) | |

### `.github/workflows`

| Workflow | Trigger | Jobs and OS | Notes |
|---|---|---|---|
| `opencode-rune-pr-build.yml` (231 lines) | PR → `dev`, path-filtered | `guardrails` (ubuntu 2 vCPU, 10 min); office-engine `cargo check`; side-by-side badged **macOS app** (ad-hoc signed, smoke incl. headless snap); **Windows x64/arm64** unsigned setups; **Linux x64** via `workflow_call` | `concurrency: cancel-in-progress`; `permissions: contents: read`; actions **SHA-pinned**; `Swatinem/rust-cache` keyed per OS/arch, **`save-if: false` on PRs** (only dev saves); artifacts kept 7 days; timeouts 120 min. **No clippy and no tests in CI** (`:44-200`) |
| `opencode-rune-linux-build.yml` (174) | dispatch / call | `cargo build --locked -p opencode-desktop --profile release-quick` then `package-linux.sh` (AppImage, deb, rpm) | `:1-40,162` |
| `opencode-rune-web.yml` (107) | — | wasm build | |
| `release.yml` (2,822) | cron every 6 h plus dispatch | plan → build (mac/linux x64+arm64/win x64+arm64) → **separate sign jobs in the `release` environment** with OIDC → AWS Secrets → verify → publish. SHA256SUMS digest is carried between jobs. `.github/` is owned via CODEOWNERS | `release.yml:1-60,228-322`, `.github/CODEOWNERS` |

Build jobs never see secrets; sign and publish jobs check out only `.github/release/` and treat artifacts as hash-verified data (`release.yml:3-22`). That split is worth copying when we add signing.

## 4. How they depend on Rune

- `rune` and its sibling crates come by **git + exact rev**, with `default-features = false` and an explicit feature list (`Cargo.toml:73-87`).
- `[patch.crates-io]` points `wgpu-hal`, `winit`, `sctk-adwaita`, `accesskit_{windows,macos,atspi_common}`, `parley_engine` and `naga` at **the same Rune git rev** ("Keep the rev equal to the `rune` rev") (`Cargo.toml:103-130`). Rune itself patches them by path to `vendor/` (`rune/Cargo.toml:115+`).
- The single-rev invariant is enforced by arch-check Rule 11 (`ARCHITECTURE.md:298`, `AGENTS.md:20`). Pin only revs on Rune's `dev` branch, and land fixes upstream first (`ARCHITECTURE.md:322`).
- Rune ships `rune/scripts/check_rune_pins.py` for apps to **copy**: it checks one URL and rev, that the app patches exactly Rune's patch list, and that `Cargo.lock` resolves a single source (`rune/scripts/check_rune_pins.py:1-18`). → Ente-rune should vendor this script and run it in CI and on every bump.
- `scripts/rune-path NAME` resolves Rune's own scripts (for example `mac-app`) at the pinned rev via `cargo metadata`, or uses `RUNE=/path` for a local checkout (`scripts/rune-path:1-20`).
- `.cargo/config.toml`: `git-fetch-with-cli = true`.
- **Ente-rune today** (`Cargo.toml`) already pins the same rev `45e2375` and patches the same 8 crates as opencode-rune. Its Rune dependency uses `default-features = true`; trim that the way `Cargo.toml:73` does once we know which features we need. Run `check_rune_pins.py` to confirm the patch list against Rune's own.

## 5. Reusable pieces vs OpenCode-specific

### Use directly from Rune (already a dependency)

| Need | Crate / API | Evidence |
|---|---|---|
| Virtual photo grid | `El::virtual_rows`, `virtualize(est_h)`, `virtual_overscan`, `virtual_rows_version`, `virtual_items(Rc<dyn VirtualItems>)` with `mount_budget` | `rune/crates/rune/src/el/virtual_rows.rs:38-181`, `el/items.rs:95-115` |
| Image decode, mips, atlas, AVIF/SVG | `rune-image` (content-addressed decode, linear-light mips, shelf atlas), `rune::ImageCache::load_scaled` | `rune/crates/rune-image/Cargo.toml` |
| Lightbox zoom and pan | `rune-kit` `image_zoom/`, `zoom_pan/` | `rune/crates/rune-kit/src/` |
| Tray | `rune::tray` (SNI + dbusmenu / NSStatusItem / Shell_NotifyIcon, own thread) | `rune/crates/rune/src/tray.rs:1-12` |
| Notifications | `rune-notify` | |
| Background tasks | `rune::task::{spawn, serve}` | `crates/opencode-code-view/src/prepared.rs:242-252` |
| Self-memory and CPU telemetry | `procwatch`, `rune-perf` (bounded local perf recording) | |
| Components and tokens | `rune-kit` + a theme crate (`rune-theme-opencode` is the model to follow) | |
| i18n | `rune-i18n` | |
| Storybook and scenes | `AppSpec.scenes`, `.playground`, `rune-register` (self-registering stories) | `apps/desktop/src/lib.rs:211`, `rune-register` description |
| Tuning panel | `rune-knobs` | |

### Candidates from opencode-rune (git dependency or copy with attribution, MIT)

| Crate | LoC | Fit for Ente | Coupling |
|---|---|---|---|
| `tar-zst` | 566 | Updater unpack | zstd only, `forbid(unsafe)` ✅ |
| `update-delta` | 1,840 | Delta updates | Pure Rust ✅ |
| `net-trust` | 120 | webpki + OS roots for ureq (TLS-intercepting corporate networks) | ✅ copy |
| `authenticode` | 150 | Windows updater verification | ✅ |
| `win-install` | 996 | Per-user install, URL scheme | ✅ (Windows) |
| `otlp-lite` | 223 | Optional tracing | ✅ |
| `opencode-kernel` | 2,946 | StateSlots, overlay dispatcher, scheduler, commands | ⚠ depends on `opencode-i18n`; generic in shape, but would need a fork or rename |
| `opencode-storage` | 11,458 | Write-behind SQLite pattern | ❌ OpenCode schema; **copy the design**, not the crate |
| `features/updater` | — | Mac/Win/Linux updater state machine | ❌ tied to the anoma.ly feed and opencode-kernel/storage; use as a reference |
| `plugin-runtime/secrets.rs` | — | Keychain / CredRead / libsecret, fail-closed | ⚠ copy the backend module (it is the only keychain code found; no `keyring` crate is used) |
| `session-view/images/cache.rs` | — | Bounded thumbnail cache plus fetch state machine | ⚠ copy the design and budgets |
| `opencode-search` | 2,349 | Fuzzy, full-text and tokenizer | ✅ headless (for local search over albums and people) |

The rest is OpenCode-specific: `opencode-kit`, `servers`, `session-view`, `code-view`, `terminal`, `browser-*`, `office-*`, `plugin-*`, `hex-client`, `rune-parts`.

## 6. Recommended skeleton for ente-rune

These are kept deliberately smaller than opencode-rune: no plugin tier, no wasm target at first, and tests are allowed.

```
Cargo.toml              # workspace: resolver 3, edition 2024, [workspace.dependencies] rune* at ONE rev,
                        # [patch.crates-io] = exactly Rune's list (check_rune_pins.py), lints, profiles
rust-toolchain.toml     # exact channel + clippy, rustfmt
clippy.toml             # disallowed-methods: env::var, SystemTime::now, std::fs in ente-ui/features
.cargo/config.toml      # git-fetch-with-cli; MACOSX_DEPLOYMENT_TARGET; Windows crt-static; LIBSQLITE3_FLAGS
AGENTS.md  CLAUDE.md(@AGENTS.md)  ARCHITECTURE.md
apps/
  desktop/              # ente-desktop: lib (ente_desktop) + thin main.rs (mimalloc + procwatch Counting)
    src/{lib,main,app,tick,kernel}.rs  shell/ screens/ stories/
crates/
  ente-crypto/          # libsodium-compatible E2EE (pure, forbid unsafe, heavily TESTED vs Ente vectors)
  ente-api/             # museum HTTP client on ureq + net-trust; no rune dep
  ente-model/           # files, collections, magic metadata types; no rune dep
  ente-sync/            # headless sync engine + state machines (diff/pull, upload queue); no rune dep
  ente-store/           # SQLite write-behind + blob/thumbnail disk cache (pattern from opencode-storage)
  ente-media/           # decode/thumbnail/video poster pipeline, bounded caches (pixel budgets)
  ente-platform/        # paths, clock, keychain (from plugin-runtime/secrets.rs), open-url
  ente-ui/              # tokens generated from Ente web theme, widgets, DialogSize presets
features/               # ente-feature-<id>: gallery, viewer, albums, upload, people, search, settings, auth
perf/                   # strobe.json + launch.bench.ts + idle.ts (RSS/CPU sampler), README with targets
scripts/
  guardrails.sh         # one cheap entry point (seconds, no compile)
  guardrails/*.mjs      # arch (layers, no cross-feature, forbid-unsafe), file-size, folder-shape
  check_rune_pins.py    # copied from Rune
  clippy.sh             # -D warnings across feature sets
docs/ research/ releasing.md parity/ledger.md   # Electron-parity ledger like upstream-sync
.github/workflows/ci.yml  release.yml
```

### `AGENTS.md` sections

1. **Layout:** the tiers above and where new code goes.
2. **Rune pin:** one rev; run `check_rune_pins.py` on every bump; fixes land upstream first.
3. **Parity:** the Electron app (`ente-io/ente` `web/apps/photos` + `desktop/`) is the reference; cite source files; don't copy bugs.
4. **Explicit state machines:** copy `AGENTS.md:53-63` verbatim.
5. **Performance rules:** copy `rune/AGENTS.md:52-66`, plus Ente budgets.
6. **Tests:** pure crates (crypto, sync, model, store) have unit and integration tests, plus crypto golden vectors from Ente; UI is verified with `--scene/--snap` scenes. *This is a deliberate difference from opencode-rune.*
7. **Guardrails:** run before pushing.
8. **Hygiene:** no personal paths or credentials.

### CI outline (`ci.yml`, PRs and main)

| Job | Runner | Steps | Budget |
|---|---|---|---|
| guardrails | ubuntu | `rustup toolchain install`; `scripts/guardrails.sh`; `check_rune_pins.py` | ≤ 2 min |
| check | ubuntu, macos, windows | rust-cache (save only on main); `cargo fmt --check`; `scripts/clippy.sh`; `cargo test --locked -p ente-crypto -p ente-sync -p ente-model -p ente-store` | ≤ 20 min |
| smoke | ubuntu (and macos) | `cargo build --profile release-quick`; `ente-desktop --scene <name> --snap out.png` for key scenes; non-empty PNG; `--unwind-check` equivalent | ≤ 25 min |
| perf (main / nightly) | ubuntu | launch marks plus a 60 s idle RSS/CPU sample via procwatch; fail above budget | later |

Copy their workflow hygiene: `permissions: contents: read`, SHA-pinned actions, `concurrency: cancel-in-progress`, `timeout-minutes` on every job, path filters. `release.yml` comes later: build jobs without secrets, separate sign jobs in a protected environment, and SHA256SUMS passed between jobs.

### Naming

- Crates: `ente-<thing>`, and features `ente-feature-<id>` (checked by a guardrail, like `ARCHITECTURE.md:298`).
- Binary: `ente-desktop`.
- Kebab-case dirs; state machine types `<Name>State/Event/Effect` + `step`.

### Perf targets to write down

opencode-rune enforces no perf budgets, so these are ours to set:

- Idle CPU about 0% (no frames while idle).
- RSS budget at idle on the gallery.
- First frame ms.
- Thumbnail pixel budget (start from 48 / 24 MiB).

Measure with strobe and procwatch; enforce in CI once the numbers are stable.
