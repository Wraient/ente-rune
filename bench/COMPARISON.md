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
| Scope CPU after first map (≈58–60 s idle) | 3.50 s [3.49–3.58] | 0.28 s [0.24–0.43] | 12.6× |
| Processes at idle | 8 | 1 | 8× |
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

**Open lead:** ente-rune's idle scope CPU is 0.24–0.43 s per minute, not zero.
The repo rule is "idle is zero frames"; where that CPU goes (frames, X11 event
handling, timers or the GPU driver) is not yet measured.

The earlier 2026-12-04 attempt at `bff1eb7` recorded no valid rows (disk fell
below the 5 GiB floor mid-run); its numbers stay withdrawn.

## Reproduction and limits

`bench/compare.sh --runs 3 --idle 60 --keep` after restoring disk headroom
and stopping competing builds. See [README.md](README.md#linux-app-comparison)
for prerequisites and the complete current method. No account, login or
credentials were used in this attempt.

CPU comes only from the fresh systemd scope's lifetime `cpu.stat`. Window
mapping is detected every 0.02 s on a persistent X connection, with the
detection timestamp retained independently of scope discovery. Mapping is
neither first paint nor cold start. The post-map CPU baseline follows scope
validation; its interval ends 60 seconds after launch, not after mapping, and its actual
duration is reported as idle_interval_s. The probe opens before launch timing;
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
