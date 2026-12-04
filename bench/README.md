# Gallery bench

`ente-desktop --bench [OUT.json]` scrolls a synthetic `--fixture` library (10 000 items by
default; `--fixture N` changes it) headless at 1170×710, scale 2, dark theme, paced at 60 Hz on
the wall clock so the two decode workers run as they would in a window. No network, no
credentials, no window.

```sh
cargo build --locked -p ente-desktop --profile release-quick --features tooling
target/release-quick/ente-desktop --bench bench/out/results.json   # prints the same JSON
```

Phases: `initial-load` (until the first screen's thumbnails are decoded, ≤600 frames), `read`
(30 pt/frame for 600 frames), `fling-down` (the whole library in 600 frames), `fling-up` (back to
the top in 120 frames), `final-load`.

| Field | Meaning |
|---|---|
| `cold_start_to_first_frame_ms` | Process start → first `Runtime::frame` returned (fixture built, first layout) |
| `frame_ms_p50/p95/max` | UI-thread wall time of `Runtime::frame`: poll, view, layout, scene build |
| `frames_over_16_6ms` | Frames whose UI-thread work alone missed a 60 Hz frame |
| `peak_rss_mib` | `VmHWM` from `/proc/self/status` (Linux only; 0 elsewhere) |
| `decoded_cache_peak_mib` | Most decoded thumbnail bytes held at once (budget 48 MiB active, 24 MiB idle; tiles on screen are never evicted) |
| `cancel_generations` | How many times a fast scroll cancelled stale fetch/decode work |

**Left out:** GPU upload, rasterization, presentation and vsync (headless has no surface), and
window-system cost. RSS is therefore lower than a windowed run. Numbers are for one machine; use
paired runs of the same build when comparing.

`bench/baseline.json` is committed only when three consecutive runs agree; see the PR that
added it for the runs.

## Linux app comparison

Run `bench/compare.sh --runs 3 --idle 60 --keep` for official Ente Photos
Desktop v2.0.0 versus `ente-desktop --profile release-quick`. The AppImage
is reused from `${XDG_CACHE_HOME:-$HOME/.cache}/ente-bench` after size and
SHA-512 verification; a missing or invalid cache triggers a download from
the pinned official release. Requires Xvnc, X11 tools, ImageMagick, Python 3.9+, Linux 5.3+ with pidfd support,
and a working systemd user manager. `build-slot` is used from PATH when
available; otherwise Cargo runs directly. Each worktree uses its own target.

CPU is exclusively the scope's `cpu.stat`: lifetime CPU includes startup;
the second metric subtracts the baseline after the first-window observation.
The idle interval ends 60 seconds after launch, not 60 seconds after mapping;
`idle_interval_s` reports its actual duration for comparing CPU totals.
The main PID and the first XID must survive through the end; a missing window,
map at/after the deadline, or elapsed time outside ±1 second rejects the row.
The persistent window probe opens before the launch clock starts and records
its own timestamp concurrently with scope discovery.
Any failed probe/read rejects the row and exits nonzero; unavailable memory
is unknown (`NA` in diagnostics, `n/a` in reports), never measured zero.
There are no sample retries or separate cold-cache probes. Window-map time
uses the host's existing page cache; it is not cold start or first paint.

HOME/XDG redirection provides profile separation for cooperating apps, **not
filesystem confinement**. After stopping the app's scope, the guard checks
all descendants of real `*ente*` profile roots under the original config and
data, state and cache directories against the run marker. Symlink bases or
matching profile roots fail closed because they cannot prove separation. An unreadable directory or incomplete
inspection fails the row. Matching roots are captured before launch so removed
or renamed roots also reject the row; previously absent bases remain acceptable.
It also requires writes inside the redirected run
directories. This observes modifications through shutdown; it does not prevent
writes or detect changes subsequently restored with original metadata.
Xvnc has TCP disabled for X11 and RFB, using only a private Unix socket.

Apps launch through `env -i` with only HOME, redirected XDG directories,
DISPLAY, XAUTHORITY, PATH and LANG; XDG_SESSION_TYPE is x11 and the session bus
address is `disabled:` (no desktop session bus). The manager still uses the
original bus. Each measure requires ≥5 GiB free disk on the checkout and sample filesystems and ≥6 GiB MemAvailable;
a failed resource query aborts. Builds use this checkout's explicit manifest.
Cleanup verifies recorded starttime through a pidfd before signalling helpers,
allows two seconds for TERM, then two seconds for KILL, and rejects an
unconfirmed exit without waiting indefinitely. Pidfd support is checked before setup.
Only `--keep` retains the workdir and prints diagnostic paths.
Size comparisons are **AppImage (compressed) vs release-quick binary**.

Tests: `python3 -I bench/tests/test_helpers.py` (real local cgroup/X11
fixtures plus synthetic filesystem/error fixtures; no account or service login).
