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
