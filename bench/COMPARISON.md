# Electron v2.0.0 vs ente-rune: first-screen comparison

Date: 2026-12-04. Machine: AMD Ryzen 5 5500U with Radeon Graphics,
15669288 KiB RAM, kernel 6.18.64-1-lts (Arch, Hyprland/Wayland host).

Official app: `ente-2.0.0-x86_64.AppImage`, 185427880 bytes,
`https://github.com/ente/photos-desktop/releases/download/v2.0.0/ente-2.0.0-x86_64.AppImage`,
SHA-512 `db7d890ee3cdeacc8c0cf72d28b40149088ea05af7218244194363bb8edac0ab44378d5e3198a47fafdc8e4344c7005bfaab366e42a2b0cf682b641a2882f357`
(verified against `latest-linux.yml` in the same release before measuring).

ente-rune: `ente-desktop` at worktree commit `af0e54f` (`feat(auth):
password screen (#48)` era), `--profile release-quick`, 47491016 bytes.
The fat-LTO `release` build was skipped: only ~7 GiB was free at build
time, under the 10 GiB threshold, so no shipping-profile size exists yet.

## Results (median of 3 runs; range in parentheses)

| Metric | Ente Photos Desktop v2.0.0 | ente-rune (release-quick) | Method |
|---|---|---|---|
| Cold start to first window | 2.2 s (1.7–2.2) | 0.1 s (0.1–2.4) | Fork+exec → first viewable top-level X window, polled every 0.2 s (`bench/xprobe.py`); i.e. window mapping, not first painted content |
| RSS after ~60 s idle, whole tree | 800.5 MiB (794.7–800.9) | 114.4 MiB (113.8–115.3) | Sum of VmRSS over the app's process tree at the end of the 60 s window (`bench/proctree.py`) |
| PSS after ~60 s idle, whole tree | 348.5 MiB (344.1–349.3) | 69.0 MiB (65.9–69.6) | Sum of `/proc/PID/smaps_rollup` Pss over the tree |
| CPU consumed in the 60 s after launch | 3.9 s (3.4–4.0) | 0.7 s (0.6–0.7) | Δ(utime+stime) over the tree, `USER_HZ` = 100; includes startup |
| Processes at idle | 7 | 1 | Children of the launched PID (Electron: main + 3 zygotes + gpu + renderer + network/utility — see breakdown) |
| On-disk / installer size | 176.8 MiB (AppImage) | 45.3 MiB (release-quick binary) | `stat -c%s`; the AppImage is the download, the binary is the built output — not the same packaging stage |

First screens (screenshots taken at the end of each 60 s window, kept out
of the repo): Electron shows the "Welcome back" login card (email field +
Login button); ente-rune shows the gallery shell with the "Sign in to see
your photos" empty state, navigation rail and Upload button. Neither app
was logged in; no credentials were used anywhere.

Electron process breakdown, run 1 (pid, rss_kib, pss_kib, jiffies, cmd):

```text
3461252 256404 117066 146 /tmp/.mount_ente-2OuJUX2/ente
3461277 58536 13221 3   .../ente --type=zygote --no-zygote-sandbox
3461278 58368 11343 3   .../ente --type=zygote
3461282 13724 4227 0    .../ente --type=zygote
3461343 181812 75883 133 .../ente --type=gpu-process ...
3461346 86884 29305 12  .../ente --type=utility --utility-sub-type=network.mojom.NetworkService ...
3461366 158020 101300 157 .../ente --type=renderer ...
TOTAL 813748 352345 454 7
```

ente-rune is a single process (run 1: `116572 KiB RSS, 67496 KiB PSS, 88 jiffies`).

## Raw output (`bench/compare.sh`, 3 runs per app)

```text
--- run 1: electron ---
run 1 electron: cold_s=1.7 rss_mib=794.7 pss_mib=344.1 cpu_s=3.4 procs=7 windows=1 first='2097155 '
--- run 2: electron ---
run 2 electron: cold_s=2.2 rss_mib=800.9 pss_mib=348.5 cpu_s=4.0 procs=7 windows=1 first='2097155 '
--- run 3: electron ---
run 3 electron: cold_s=2.2 rss_mib=800.5 pss_mib=349.3 cpu_s=3.9 procs=7 windows=1 first='2097155 '
--- run 1: rune ---
run 1 rune: cold_s=2.4 rss_mib=113.8 pss_mib=65.9 cpu_s=0.7 procs=1 windows=1 first='2097154 Ente Photos'
--- run 2: rune ---
run 2 rune: cold_s=0.1 rss_mib=114.4 pss_mib=69.6 cpu_s=0.7 procs=1 windows=1 first='2097154 Ente Photos'
--- run 3: rune ---
run 3 rune: cold_s=0.1 rss_mib=115.3 pss_mib=69.0 cpu_s=0.6 procs=1 windows=1 first='2097154 Ente Photos'
=== summary (median, range) ===
[electron] cold_s: n=3 median=2.2 range=1.7..2.2 | rss_mib: n=3 median=800.5 range=794.7..800.9 | pss_mib: n=3 median=348.5 range=344.1..349.3 | cpu_s: n=3 median=3.9 range=3.4..4.0 | procs: n=3 median=7 range=7..7 | windows: n=3 median=1 range=1..1
[rune] cold_s: n=3 median=0.1 range=0.1..2.4 | rss_mib: n=3 median=114.4 range=113.8..115.3 | pss_mib: n=3 median=69.0 range=65.9..69.6 | cpu_s: n=3 median=0.7 range=0.6..0.7 | procs: n=3 median=1 range=1..1 | windows: n=3 median=1 range=1..1
sizes_mib: electron_installer=176.8 rune_release_quick=45.3
```

## How to reproduce

```sh
bench/compare.sh [--runs N] [--idle S]
```

The script downloads the AppImage to a temp dir outside the repo, verifies
size + SHA-512, builds `ente-desktop --profile release-quick` (and the
fat-LTO `release` binary for size only when ≥ 10 GiB is free), then per run
starts a private `Xvnc :N` (1280x800x24, never the user's screen) with an
isolated `HOME`, launches the app, polls `bench/xprobe.py` for the first
mapped window, sleeps out the 60 s window, samples `bench/proctree.py`,
screenshots the root window, and kills the whole tree plus Xvnc.

## Contention notice (read before quoting cold-start)

Other agents' `cargo test` / `rustc` builds overlapped all six runs (a
clear machine never materialised over several hours; per-run `pgrep`
output is in the harness log). RSS/PSS medians are stable across runs
despite this (ranges < 1%), and CPU seconds count consumed jiffies, so
neither is inflated by contention — but cold-start seconds are wall clock
under CPU/IO load and should be read as upper bounds. ente-rune run 1
(2.4 s, cold page cache for the 47 MiB binary) vs runs 2–3 (0.1 s, hot
cache) shows the page-cache effect directly; the median (0.1 s) is the
hot-cache window-mapping time.

## What this leaves out

- Logged-in behaviour entirely: no gallery scroll, no real photo library,
  no sync/upload/download, no video or thumbnail decode pressure. The
  headless `bench/` numbers (`bench/README.md`) cover synthetic scroll;
  nothing here covers a signed-in session.
- Window-system realism: Xvnc with Mesa Radeon direct rendering, no
  compositor, no vsync, software-presented screenshots. GPU presentation
  cost on a real composited desktop is unmeasured on both sides.
- Size asymmetry: the Electron number is a compressed installer
  (installed/unpacked footprint is larger and unmeasured); the ente-rune
  number is an un-stripped-shipping-profile dev binary (`release-quick`,
  not fat-LTO `release`), so neither is a final shipping size.
- Update/phone-home traffic: both apps had network access (Electron may
  check for updates; ente-rune starts its account engine unauthenticated).
  No login, no account, no credentials were used.
- One machine, three runs each: treat small deltas as noise; the
  order-of-magnitude gaps (processes 7 vs 1, idle PSS ~5x) are the robust
  signal.
