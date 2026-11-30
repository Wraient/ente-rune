# ente-rune plan (orchestrator-owned; 2026-12-01)

Goal: native Ente Photos desktop client on Rune with Electron-app UX/feature
parity and a fraction of its RAM/CPU/idle cost on Linux, macOS, Windows.
Research behind every decision: `docs/research/*.md`.

## Decisions

| # | Decision | Why (source) |
|---|---|---|
| D1 | Reuse upstream Ente Rust crates `ente-core`, `ente-accounts`, `ente-collections`, `ente-photos` (+`image`,`exif`,`live-photo` later). Never `ente-cli`, `ente-ml` for MVP. | Pure-Rust crypto, full LoginFlow, diff/sync, v3 download; proven by CLI (ente-rust-core.md) |
| D2 | **Vendor** those crates under `vendor/ente/` via `scripts/vendor-ente.sh <rev>` (records upstream rev + local patch list) instead of a git dep. | ente-io/ente is ~780MB; a git dep refetches it everywhere incl. CI; needed crates are ~2.5MB |
| D3 | One tokio runtime on one background thread inside `ente-sync`; UI talks to it via command channel + event queue + Rune waker. Everything else blocking/event-driven. CPU-bound decrypt/decode on a small bounded pool. | Upstream crates are async (tokio+reqwest); opencode-rune keeps UI idle with wake-on-result (opencode-rune-patterns.md §1, rune-fit.md) |
| D4 | Layered workspace: `apps/desktop` (thin) → `features/ente-feature-*` (no cross-feature deps) → `crates/ente-ui` (rune) → headless crates `ente-sync`, `ente-store`, `ente-media` (no rune). Checked by `scripts/guardrails.sh`. | opencode-rune ARCHITECTURE |
| D5 | Explicit state machines (`<Name>State/Event/Effect` + `step`) for auth, sync, viewer. | opencode-rune AGENTS.md:53-63 |
| D6 | Bounded caches: decoded-thumbnail GPU/CPU pixel budget (start 48 MiB active / 24 MiB idle), disk thumbnail cache (encrypted-at-rest not required for MVP? -> store decrypted thumbs in app cache dir with 0700, same as Electron OPFS cache). | rune-fit.md, opencode cache.rs, ux-inventory perf section |
| D7 | Tests on headless crates (crypto vectors, sync, store); UI via headless `--scene/--snap` PNGs incl. a synthetic `--fixture N` library so CI + benches need no network/credentials. | deliberate divergence from opencode-rune |
| D8 | Video: out of MVP. Rune has no Linux video + no byte-source API; decide later (decrypt-to-temp-file vs. upstream API). | rune-fit.md |
| D9 | License AGPL-3.0 (vendored Ente code). | ente-rust-core.md §5 |
| D10 | Theme tokens + layout numbers come from ux-inventory.md (Inter, accent #1db954, dark #000/#1b1b1b, 4px gap, ≤180px tiles, 48px date headers, 1170×710 window). | ux-inventory.md |

## MVP (P0) = login → timeline grid → full-size viewer → logout, persisted session

Slices (one compile-heavy agent at a time; target dir shared at ~/Projects/rune/target):

1. **S0 skeleton + garden** — workspace layout, AGENTS.md, ARCHITECTURE.md, guardrails, clippy, CI (Linux full, mac/win build), rune pin check, LICENSE.
2. **S1 ente-sync headless** — vendor crates, login (SRP + email OTP + TOTP), session persistence (OS keyring), collections + files diff into SQLite (`ente-store`), thumbnail fetch+decrypt+disk cache, `ente-sync-probe` CLI verified against the real test account.
3. **S2 gallery UI** — timeline grid with date headers (virtual rows, bounded thumbnail cache), `--fixture N` synthetic library, snapshots, bench (`bench/`), sidebar/top bar shell.
4. **S3 auth UI + wiring** — login screens bound to S1 state machine; real account end-to-end.
5. **S4 viewer** — full-size decrypt, zoom/pan, keyboard nav, info panel basics.
6. **S5 bench vs Electron v2.0.0** — cold start, idle RSS/CPU 60s, process count, installer size, same account. `bench/COMPARISON.md`.

Then parity (P1+): albums, upload, trash/archive/hidden, search, sharing, settings, export, watch folders, ML. Ledger: `docs/parity/ledger.md`.

## Resources

Disk ~10GB free: prefer `cargo check`; no parallel compiles; clean own artifacts. Colab overflow only if a build >20 min / OOM.
Electron reference build: `~/.local/share/ente-bench/ente-2.0.0-x86_64.AppImage` (sha512 verified).
Test account credentials: `~/.config/ente-rune/env` (0600) — source it, never print it.
