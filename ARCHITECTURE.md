# Architecture

Tiers follow PLAN D4. Dependencies only point down; `scripts/guardrails.sh` enforces every arrow
below from `cargo metadata --no-deps` (no compile).

```text
apps/desktop            ente-desktop: thin main, window shell, composition, --scene list
   │
features/ente-feature-*  one flow each (auth, gallery, viewer…); never another feature
   │
crates/ente-ui           Ente tokens + shared Rune widgets            ── Rune (pinned rev)
   │
crates/ente-sync, ente-store, ente-media, ente-upload   headless: no Rune, no ente-ui, even transitively
   │
vendor/ente/*            upstream Ente Rust crates (ente-core, accounts, collections, photos)
```

## Dependency rules

| Rule | Checked by |
|---|---|
| Nothing depends on an app | guardrails (layering) |
| Features never depend on features; crates and vendor never depend on features | guardrails (layering) |
| `ente-sync`, `ente-store`, `ente-media`, `ente-upload` never reach `rune*` or `ente-ui` through any local hop | guardrails (headless closure) |
| Vendored code depends only on vendored code | guardrails (layering) |
| First-party path dependencies are workspace members, so no hop escapes these checks | guardrails |
| Members live under `apps/`, `crates/`, `features/`, `vendor/`; names `ente-<dir>` (apps), `<dir>` = `ente-*` (crates), `ente-feature-*` (features) | guardrails (naming) |
| Every first-party crate root (including `build.rs`) has `#![forbid(unsafe_code)]` and `[lints] workspace = true` | guardrails |
| One Rune rev for the dependency and Rune's exact `[patch.crates-io]` list; one locked source | `scripts/check_rune_pins.py` (from Rune) |

## Who owns what

| Task | Owner | Boundary |
|---|---|---|
| Window, CLI flags, scene list, composition | `apps/desktop` | `main.rs` only calls `ente_desktop::run()` |
| Auth, gallery, viewer, settings flows | `features/ente-feature-*` | `State`/`Event`/`Effect` + `step`; effects run by the app |
| Colours, spacing, type, shared widgets | `crates/ente-ui` | Values cite the Electron source (`docs/research/ux-inventory.md`) |
| Login, session, diff sync, downloads | `crates/ente-sync` | One background tokio runtime; command channel in, events + Rune waker out |
| Persistent metadata | `crates/ente-store` | SQLite; headless |
| Decode, thumbnails, pixel caches | `crates/ente-media` | Two-thread decode pool with bounded queues, result budget (`ACTIVE_BYTES + 16 MiB`), and generation cancellation; active `48 MiB` / visible-area window cache in gallery ([thumbnails.md](docs/design/thumbnails.md)) |
| Upload protocol, streaming encryption and dedupe | `crates/ente-upload` | Pure per-file machine and bounded primitives; injected runner follows in slice 2 ([upload.md](docs/design/upload.md)) |
| Protocol and crypto | `vendor/ente/*` | Pinned upstream rev + recorded patches; upstream lints and tests |

## Runtime shape

- The UI thread runs Rune's frame loop only. Work that blocks (I/O, crypto, decode) runs on
  `ente-sync`'s runtime or a bounded pool, and results return as events that wake the window.
- Phased behaviour is a pure `step` → effects machine (AGENTS.md). An idle window draws no frames.
- Headless scenes (`--snap <png> --scene <name>`) render any state without network or credentials;
  CI uploads the shell scene on every run (PLAN D7).

## Workspace and builds

- One root workspace, resolver 3, edition 2024. Shared versions in `[workspace.dependencies]`
  (alphabetized); lints in `[workspace.lints]`, opted into by first-party crates only.
- Rune is a git dependency at one exact rev with defaults trimmed to what a photo client uses
  (reasons in `Cargo.toml`).
- Profiles: `dev` (dependencies at `opt-level` 1, renderer crates at 3), `release` (fat LTO, one
  codegen unit, stripped, unwinding panics), `release-quick` (no LTO; CI and smoke runs).
- Machine-local build settings go in the gitignored `.cargo/local.toml` (AGENTS.md).
