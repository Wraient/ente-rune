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

Run `bench/compare.sh --runs 3 --idle 60 --warmup 60 --keep` for official Ente Photos
Desktop v2.0.0 versus `ente-desktop --profile release-quick`. The AppImage
is reused from `${XDG_CACHE_HOME:-$HOME/.cache}/ente-bench` after size and
SHA-512 verification; a missing or invalid cache triggers a download from
the pinned official release. Requires Xvnc, xauth, mcookie, X11 tools, ImageMagick, Python 3.9+, Linux 5.3+ with pidfd support,
cgroup v2 (unified), and a working systemd user manager whose systemd-run supports
`--expand-environment=no` (otherwise setup fails closed). `build-slot` is used from PATH when
available; otherwise Cargo runs directly. Each worktree uses its own target.

CPU is exclusively the scope's `cpu.stat`. `cpu_total_s` is lifetime CPU
through launch + `--idle` seconds (default 60), including startup.
`cpu_post_map_s` subtracts the baseline after first-window validation and
reports its actual `post_map_interval_s`; this includes startup tail, not just
steady idle. Memory, process count and `observed_s` retain this first endpoint.
At least one second of post-map sampling is required; a late baseline rejects
the row. The persistent window probe opens before launch and records its own
mapping timestamp independently of scope discovery.

A separate warmup ends `--warmup` seconds after that same post-map baseline
(defaults to `--idle`, normally 60). It is deterministic, not selected by low CPU.
The next **60 seconds** produce `cpu_steady_s`, `steady_interval_s`, and
launch-relative `steady_start_s`. `warmup_elapsed_s` records actual warmup.
All clocks are monotonic and intervals outside the deadline tolerance reject
the row. Both the first process and XID must survive both windows. Rune's native
trace (no `--frames`) provides `steady_frames`; Electron reports `NA` because
it is not instrumented. Missing or invalid Rune trace data rejects the row.
The count is of completed asynchronous native submission records, not proof
of compositor presentation. Trace instrumentation changes Rune's startup cost.
The first 13 TSV columns retain their order; five steady/warmup fields follow.

Use `--fixture-only N --runs 1 --idle 3 --warmup 3` for an unpaired sanity run:
it builds only release-quick, skips Electron and the fat-LTO size build, and
labels the case `rune-fixture-N` (synthetic signed-in). Optional `--rune-bin PATH`
reuses an executable only in this sanity mode, logging its hash without
claiming its source/profile provenance. It records build contention instead of waiting
for quiet; other resource/isolation guards still apply. The steady interval is
always 60 s. Normal paired cases are labelled `electron-signed-out` and
`rune-signed-out`. Historical measurements are preserved in COMPARISON.md as
post-map CPU; no paired steady-idle values are invented for that run.

The main PID and the first XID must survive through both windows; a missing window,
map at/after the first deadline, or elapsed time outside the tolerance rejects the row.
The persistent window probe opens before the launch clock starts and records
its own timestamp concurrently with scope discovery.
Any failed probe/read rejects the row and exits nonzero; unavailable memory
is unknown (`NA` in diagnostics, `n/a` in reports), never measured zero.
There are no sample retries or separate cold-cache probes. Window-map time
uses the host's existing page cache; it is not cold start or first paint.

HOME/XDG redirection provides profile separation for cooperating apps, **not
filesystem confinement**. After stopping the app's scope, the guard checks all
descendants of the real Ente profile roots against the run marker. Those roots
are only direct children of the original config, data, state and cache
directories whose names (case-insensitive) are in a fixed allowlist: `ente`
(Electron `name`/`productName`), plus `io.ente.rune` (the keyring service) and
`ente-desktop`/`ente-rune` (future data directory names). Nothing else under those
bases is walked or compared. Symlink bases or matching profile roots fail
closed because they cannot prove separation. An unreadable directory or
incomplete inspection fails the row. Matching roots are captured before launch
so removed or renamed roots also reject the row; previously absent bases remain
acceptable.
It also requires writes inside the redirected run
directories. This observes modifications through shutdown; it does not prevent
writes or detect changes subsequently restored with original metadata.
Xvnc has TCP disabled for X11 and RFB, using a private RFB Unix socket and
per-run X11 cookie authorization (`-auth`, with the same client XAUTHORITY).
The workdir must not overlap any real XDG profile tree, including through symlinks.

Apps launch through `env -i` with only HOME, redirected XDG directories,
DISPLAY, XAUTHORITY, PATH and LANG; XDG_SESSION_TYPE is x11 and the session bus
address is `disabled:` (no desktop session bus). The manager still uses the
original bus. Each measure requires ≥5 GiB free disk on the checkout and sample filesystems and ≥6 GiB MemAvailable;
a failed resource query aborts. Builds use this checkout's explicit manifest.
Cleanup verifies recorded starttime through a pidfd before signalling helpers,
allows two seconds for TERM, then two seconds for KILL, and rejects an
unconfirmed exit without waiting indefinitely. Pidfd support is checked before setup.
Only `--keep` retains the workdir and intentionally prints its diagnostic paths.
Cache/build paths and external-tool errors may still appear without it; helper
inspection errors omit filesystem paths or are captured in workdir diagnostics.
Size comparisons are **AppImage (compressed) vs release-quick binary**.

Native trace readers and both endpoint X probes have external deadlines: TERM after one
second, then KILL after one more second. A timeout rejects the row and reaches normal scope
cleanup. Observer checks must bound the process itself, not just elapsed time after it returns;
fixtures cover a FIFO that never reaches EOF and an observer that ignores TERM.

Fast shell/FS and bounded observer-process fixtures (also in Linux CI): `python3 -I bench/tests/test_compare_stubs.py`.
Real helper checks: `python3 -I bench/tests/test_helpers.py` (real local cgroup/X11
fixtures plus synthetic filesystem/error fixtures; no account or service login).

Observer deadlines bound wall time, not bytes or allocation; the trace producer is Rune's own writer. Timeout exits (124/137) are logged separately from malformed data; either rejects the row.
