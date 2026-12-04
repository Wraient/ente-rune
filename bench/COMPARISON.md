# Electron v2.0.0 vs ente-rune: first-screen comparison

Attempt date: 2026-12-04. Harness and unchanged Rust app source at
`bff1eb7d3ea5fd4a3db9c2a004ab8fde30d88e79`.
AMD Ryzen 5 5500U with Radeon Graphics, 15,669,288 KiB RAM,
Arch Linux, kernel 6.18.64-1-lts, Hyprland/Wayland host; private Xvnc
1280×800×24 display, no compositor, X11/RFB TCP disabled.

**No complete paired result is available.** One invocation requested three
60-second samples per app. Free disk fell from 6.8 GiB before the build to
below 5 GiB (the minimum now enforced before each measure) while other worktrees were compiling
(1.2 GiB at the final resource check). The harness was terminated during
its first Electron sample. It exited nonzero and recorded zero valid rows;
there was no retry. App scope and Xvnc were torn down.

The old table is withdrawn: it used per-process CPU and mislabelled
page-cache-dependent window-map time as cold start. Do not quote those numbers.

## Results at bff1eb7 (Electron / ente-desktop ratio)

The size row was verified before sampling; runtime rows are unavailable,
not measured zero. No runtime ratio can be calculated from a rejected run.

| Metric | Electron v2.0.0 | ente-desktop release-quick | Ratio |
|---|---:|---:|---:|
| Launch request → mapped window | n/a | n/a | n/a |
| RSS at 60 s | n/a | n/a | n/a |
| PSS at 60 s | n/a | n/a | n/a |
| Scope CPU since launch | n/a | n/a | n/a |
| Scope CPU since post-map baseline | n/a | n/a | n/a |
| Processes at idle | n/a | n/a | n/a |
| AppImage (compressed) vs release-quick binary | 176.8 MiB | 45.3 MiB | 3.90× |

Official AppImage: 185427880 bytes; cached official v2.0.0 artifact, size and
SHA-512 verified without a download:
`db7d890ee3cdeacc8c0cf72d28b40149088ea05af7218244194363bb8edac0ab44378d5e3198a47fafdc8e4344c7005bfaab366e42a2b0cf682b641a2882f357`.
Release-quick binary: 47491016 bytes;
SHA-256 `2d060788cc05d59e2203a405f13c985ae48b27f89132b206c1959e0d872eec8d`.
Fat-LTO release was skipped because disk was below 10 GiB at build time.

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
work, real compositor/GPU presentation, shipping packaging and fat-LTO size.
The AppImage (compressed) and release-quick binary are different
packaging stages. Their first screens also differ (Electron login card versus
Rune signed-out gallery shell), so future measurements must retain that caveat.
