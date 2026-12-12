# Electron v2.0.0 vs ente-rune: first-screen comparison

Measured 2026-12-05 03:02–03:33 IST. Harness at `dd95d9b` (merged as
`789b736`, #76); ente-desktop source unchanged from `e29f15c`.
AMD Ryzen 5 5500U with Radeon Graphics, 15,669,288 KiB RAM,
Arch Linux, kernel 6.18.64-1-lts, Hyprland/Wayland host; private Xvnc
1280×800×24 display, no compositor, X11/RFB TCP disabled.

`bench/compare.sh --runs 3 --idle 60 --keep`, exit 0: 3 valid runs per app,
no rejected rows. Both machine-wide build slots were held and no `cargo`/`rustc`
ran during sampling, but other agents' non-compile work kept the 1-minute load
average between 1.6 and 11.6 on 12 threads. Window-map times are the most
load-sensitive rows; treat their ranges as noise.

## Results (median of 3, range in brackets)

| Metric | Electron v2.0.0 | ente-desktop release-quick | Electron ÷ ente-rune |
|---|---:|---:|---:|
| Launch request → mapped window | 1.50 s [1.37–2.52] | 0.57 s [0.14–1.74] | 2.6× |
| RSS at 60 s (whole scope) | 802.4 MiB [800.1–805.5] | 116.1 MiB [82.9–117.5] | 6.9× |
| PSS at 60 s (whole scope) | 347.8 MiB [346.8–353.9] | 65.4 MiB [32.1–67.0] | 5.3× |
| Scope memory cgroup at 60 s | 388.8 MiB [379.7–393.7] | 68.1 MiB [28.9–74.4] | 5.7× |
| Scope CPU since launch | 5.11 s [5.01–5.17] | 0.35 s [0.33–0.49] | 14.4× |
| Post-map scope CPU (≈58–60 s; includes startup tail) | 3.50 s [3.49–3.58] | 0.28 s [0.24–0.43] | 12.6× |
| Processes at 60 s | 8 | 1 | 8× |
| AppImage (compressed) vs release-quick binary | 176.8 MiB | 45.3 MiB | 3.9× |
| AppImage (compressed) vs fat-LTO release binary | 176.8 MiB | 36.8 MiB | 4.8× |

Official AppImage: 185427880 bytes, SHA-512 verified from cache
(`db7d890ee3cdeacc8c0cf72d28b40149088ea05af7218244194363bb8edac0ab44378d5e3198a47fafdc8e4344c7005bfaab366e42a2b0cf682b641a2882f357`).
Release-quick binary: 47491016 bytes, SHA-256
`2d060788cc05d59e2203a405f13c985ae48b27f89132b206c1959e0d872eec8d`.
Fat-LTO release binary: 38631240 bytes, SHA-256
`17b27940b07a03484df9ba34cbee13bf2d6815e33faa5ca57759af8032dddbc2`.

**Not like-for-like.** Electron shows its login card (email field with a blinking
caret, illustration); ente-rune shows its signed-out gallery shell ("Sign in to
see your photos"). Quote these numbers only with that caveat.

**Interpretation corrected; original measurements retained.** The 0.24–0.43 s
is CPU after mapping, including asynchronous startup work, not a steady-idle
measurement. The [#79 investigation](https://github.com/Wraient/ente-rune/issues/79#issuecomment-7434821390)
found GPU warmup dominating an empty fixture's post-map CPU; its subsequent
60 s window had zero native submissions and about 0.0022 s CPU in a transitive
blocking-pool worker. The upstream follow-up is
[anomalyco/rune#3829](https://github.com/anomalyco/rune/issues/3829).
Those unpaired fixture diagnostics do not replace any number in the table.
No historical steady-idle CPU or frame delta was recorded, so both remain
**unavailable** for this paired run.

The earlier 2026-12-04 attempt at `bff1eb7` recorded no valid rows (disk fell
below the 5 GiB floor mid-run); its numbers stay withdrawn.

## Reproduction and limits

The original run used `bench/compare.sh --runs 3 --idle 60 --keep` after restoring disk headroom
and stopping competing builds. See [README.md](README.md#linux-app-comparison)
for prerequisites and the complete current method. No account, login or
credentials were used in this attempt.

CPU comes only from the fresh systemd scope's lifetime `cpu.stat`. Window
mapping is detected every 0.02 s on a persistent X connection, with the
detection timestamp retained independently of scope discovery. Mapping is
neither first paint nor cold start. The post-map CPU baseline follows scope
validation; its interval ends 60 seconds after launch, not after mapping, and its actual
duration was reported as `idle_interval_s` (now named `post_map_interval_s`). The probe opens before launch timing;
the main PID and first window must survive to the end, with elapsed time
within ±1 second and first map strictly before the deadline.
Failed reads/probes reject the row. The real-profile guard runs only after
scope teardown, inspects the allowlisted direct Ente data-directory children of
each real base, and rejects incomplete inspection. A pre-launch root baseline
also detects whole-profile removal or rename. HOME/XDG
redirection is profile separation for cooperating apps, not filesystem
confinement. Symlink XDG bases or allowlisted profile roots reject the row;
config, data, state and cache bases are inspected. Apps receive an environment
allowlist and a disabled session bus. Failed resource queries reject the run;
every measure requires ≥5 GiB on both the checkout and sample filesystems
and ≥6 GiB MemAvailable. Endpoint probes finish before screenshots and must
complete within the tolerance; raw CPU seconds retain microsecond precision.

This leaves out authenticated gallery/library/sync/upload/video/thumbnail
work, real compositor/GPU presentation and shipping packaging (an installer or AppImage of ente-rune).
The AppImage (compressed) and release-quick binary are different
packaging stages. Their first screens also differ (Electron login card versus
Rune signed-out gallery shell), so future measurements must retain that caveat.

## Next run: separate startup tail and steady idle

```sh
bench/compare.sh --runs 3 --idle 60 --warmup 60 --keep
```

This runs labelled `electron-signed-out` (login card) and `rune-signed-out`
cases. Each repetition runs both, reversing their order on even repetitions;
raw TSV row order records execution order. Inspect the next run's screenshots before claiming equivalent screens;
the historical UI has since changed. It does not authenticate or use real
library data. No new paired Electron run was made for this harness change.

| Window | Start / end | Output |
|---|---|---|
| Post-map / startup tail | CPU baseline after map validation → launch + `--idle` (default 60 s), preserving the original endpoint | `cpu_post_map_s`, `post_map_interval_s`; lifetime `cpu_total_s`, RSS/PSS/processes/memcg at this endpoint |
| Deterministic warmup | Same post-map baseline → baseline + `--warmup` (defaults to `--idle`, normally 60 s) | `warmup_elapsed_s`; independent of measured CPU, no waiting for a “quiet” counter |
| Steady idle | After warmup → 60 s later | `cpu_steady_s`, `steady_interval_s`, launch-relative `steady_start_s`, `steady_frames` |

Deadlines use CLOCK_MONOTONIC. Actual intervals are retained; a missed deadline
or invalid counter rejects the entire row. The first XID and main process must
survive both windows, and final lifecycle probes must complete within the
steady deadline tolerance independently of the CPU endpoint. Memory retains its historical post-map endpoint; it is
not relabelled as memory at the end of the steady interval. The raw TSV keeps
the first 13 columns in their original order with truthful post-map field names,
then appends the five steady/warmup fields shown in `bench/compare.sh`.

Rune uses `--native --trace` without `--frames`: its native submission trace
observes frames without forcing continuous redraws. The baseline is read before the CPU baseline/start clock and the final count
before the CPU endpoint, avoiding a frame interval shifted after the CPU window.
The delta counts completed trace records at these endpoints; the asynchronous trace writer may
lag a live submission. Electron has no equivalent counter in this harness and
reports `NA`, never zero. Missing/malformed Rune counters reject the row. Each native trace reader and both endpoint X probes have a one-second
external deadline, followed by forced termination after one more second if needed; timeout
rejects the row and enters normal scope cleanup rather than waiting indefinitely for EOF.
Native trace instrumentation adds a writer thread/startup work; do not treat
new post-map results as an exact repeat of the uninstrumented historical run.
Neither mapping nor this trace proves panel presentation under a real compositor.
A deterministic warmup is a measurement contract, not proof that an arbitrary
account has completed loading; fixture and signed-out cases must stay labelled.

For a fixture-only sanity check (no Electron download/run or fat-LTO build):

```sh
bench/compare.sh --fixture-only 300 --runs 1 --idle 3 --warmup 3 --keep
# To reuse an already-built binary for the sanity check:
bench/compare.sh --fixture-only 300 --rune-bin target/release-quick/ente-desktop \
  --runs 1 --idle 3 --warmup 3 --keep
```

The steady interval is still 60 s. `rune-fixture-300` is a synthetic signed-in
gallery, not the signed-out case. Sanity mode records compiler contention
rather than waiting for a quiet machine, so it is not paired performance
evidence. A supplied binary is hashed but its source/profile provenance is not inferred
from this checkout. All profile, scope, resource and process-lifetime guards
still apply.

Observer deadlines bound wall time, not bytes or allocation; the trace producer is Rune's own writer. Timeout exits (124/137) are logged separately from malformed data; either rejects the row.

## 2026-12-12 run

Measured 2026-12-12 03:56–05:01 IST at ente-desktop source `69b47f2`; same
machine and kernel as above. The 3-run sets did not finish: run 3 completed one
paired repetition before a resource gate stopped it, and run 4 completed only
its Electron repetition. Earlier attempts failed before any row — Xvnc never
ready under a long `TMPDIR` inside the worktree (socket path too long), and the
5 GiB disk gate under a tmpfs `TMPDIR`. These segments ran with a temporary
3.5 GiB `MemAvailable` gate (the shipped harness requires 6 GiB); that patch
was reverted and is not committed. Raw rows, not medians of 3:

| Metric | Electron run 3 | Electron run 4 | ente-rune run 3 |
|---|---:|---:|---:|
| Launch → mapped window | 1.31 s | 1.36 s | 1.30 s |
| RSS (scope, post-map endpoint) | 754.1 MiB | 756.5 MiB | 91.9 MiB |
| PSS (scope) | 347.1 MiB | 359.0 MiB | 66.7 MiB |
| Memcg (scope) | 385.0 MiB | 373.7 MiB | 68.8 MiB |
| CPU since launch | 5.05 s | 4.86 s | 0.59 s |
| Post-map CPU (≈59 s) | 3.47 s | 3.30 s | 0.54 s |
| Steady-idle CPU (60 s, after warmup) | 0.634 s | 0.649 s | 0.0018 s |
| Steady frames | NA | NA | 0 |
| Processes | 8 | 8 | 1 |

Sizes: Electron AppImage 185,427,880 B (SHA-512 verified from cache, digest as
above); ente-rune release-quick 54,498,904 B, SHA-256
`fab6e69690c19e0da6154f692e65fe09bae48ec48ded99a7b1c33093ad8109ac`; fat-LTO
release 44,472,008 B, SHA-256
`0c5d687f889b0956f76ccbc427d58b7c5e168d6084d24d343369f05f6dc5d9d6`.

Machine state: run 3 start load 2.64/2.42/2.98, MemAvailable 3.6 GiB; end
6.34/5.30/4.06, 3.4 GiB. Run 4 start 2.78/2.24/3.13, 3819 MiB; end
5.79/3.55/3.43 (MemAvailable not recorded).

**Signed-in, ente-rune only (Electron signed-in not measured).** The fat-LTO
binary refuses `--agent` (the agent gate needs `debug_assertions` or the
`tooling` feature), so this used a `release-quick --features tooling` build
(56,880,088 B) through the agent driver, resuming the keyring session (no
password login). 3 launches, 05:33–05:35 IST, start load 2.09, MemAvailable
5.5 GiB; account has 408 items. Launches are warm: the thumbnail disk cache
and local database were already populated by earlier runs, so this is a warm
start, not a first sign-in.

| Metric | Launch 1 | Launch 2 | Launch 3 | Median |
|---|---|---|---|---|
| Signed in (s) | 0.165 | 0.158 | 0.158 | 0.158 |
| First tiles ready (s) | 0.165 (24 tiles) | 0.158 (24) | 0.158 (30) | 0.158 |
| Settled, 290 tiles ready (s) | 2.82 | 2.44 | 2.41 | 2.44 |
| RSS after 60 s (MiB) | 99.1 | – | – | – |
| Idle CPU over 60 s (s) | 0.00 | – | – | – |

Times are sampled in 150 ms driver bursts, so sub-burst values are upper
bounds. RSS and idle CPU were sampled on launch 1 only.

- **Small, incomplete n.** Electron has 2 raw runs and ente-rune 1; run 4 has
  no ente-rune row. Do not quote these as paired medians.
- **Shared, busy machine.** The 1-minute load reached 9.44 during sampling
  with other agents active; window-map times are the most load-sensitive rows.
  Treat the table as indicative only.
- **Relaxed gates.** These segments used the temporary 3.5 GiB MemAvailable
  gate above (reverted); the 5 GiB disk floor still tripped mid-set twice.
  A short `TMPDIR` on a disk-backed filesystem is required — tmpfs fails the
  disk gate and a long path fails the Xvnc socket limit (fixed separately).
- **Not like-for-like.** Signed-out rows compare Electron's login card with
  ente-rune's signed-out gallery shell. Signed-in rows are ente-rune only, on
  a tooling build and a warm cache; no signed-in comparison is claimed.
