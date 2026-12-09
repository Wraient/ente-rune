# Agent driver (`ente-desktop --agent`)

A deterministic, verifiable way to prove the software works: an interactive headless
session of the real app (real `Engine`, real network, real keyring, real data dirs)
driven over stdin/stdout JSON lines. No window and no OS focus, so it runs beside the
user's work and in CI. This replaces the old xdotool/guessed-coordinates/Hyprland
workspace end-to-end approach, which failed on notifications, other windows, timing
and DPI.

## Running it

```sh
# Deterministic mock run (no network, no real profile):
ENTE_TEST_PASSWORD=hunter2... ENTE_TEST_EMAIL=fixture@example.com \
    ENTE_TEST_CODE=123456 scripts/agent-drive --mock --mock-items 600 \
    --clock virtual tests/agent/login-gallery-logout.jsonl

# Real-account smoke run (`--clock real` paces wall time at 60 Hz):
set -a; . ~/.config/ente-rune/env; set +a
scripts/agent-drive --clock real tests/agent/real-mvp.jsonl
```

Options: `--agent [--size WxH] [--scale S] [--theme light|dark] [--profile-dir DIR]
[--mock [--mock-items N]] [--run-dir DIR] [--clock virtual|real]` (`--clock virtual`
is the default and explicit; `--clock real` paces frames by wall time for real runs).

- `--mock` serves the accounts API from the in-process loopback mock (the same fixture
  `wiring_tests` uses: email-OTT login, no SRP, sync routes 404). It reads the mock
  account password from `ENTE_TEST_PASSWORD` once at startup. `--mock-items N` seeds
  the gallery with the deterministic `N`-item fixture library (~10 years) for
  timeline/scrubber scenarios, and serves an empty successful sync (collections, diffs
  and trash all answer `[]`) so the engine stays quiet after login. The startup
  resume's `SignedOut` clears the initial fixture, so the driver reseeds it on the
  first `SignedIn` frame; the reseeded feed is `Live`, on which sync events are
  no-ops, so the grid stays put. The real OS keyring is never touched: the no-keyring
  builder forces the durable plaintext fallback inside the scratch profile.
- `--profile-dir DIR` points the engine's data, cache and keyring-fallback at a scratch
  dir. Without it the driver uses the real profile (what a real smoke test needs). The
  OS keyring itself cannot be redirected, so a real-account run may still resume the
  real session; use a test account for isolation.
- `--clock virtual` pumps frames back-to-back and awaits engine work by condition,
  never wall time. `--clock real` paces the same loop to the 60 Hz wall grid and
  advances each frame by the elapsed wall time (clamped to 0.25 s after a pause),
  for real-account smoke runs against the live service.
- `--run-dir DIR` (default: a fresh temp dir, printed on stderr) collects the evidence:
  `transcript.jsonl` (every scrubbed command and reply), `snap-*.png`,
  `expect-fail-*.png` and `final.json` (last state/tree/focus). The dir must be
  symlinks-free and owned by the operator; evidence files are owner-only (0600).

Only tooling or debug builds contain the driver; release builds without `tooling`
reject `--agent`. The driver never blocks the UI thread of the real app path: driver
code runs only in `--agent` mode.

## Protocol

One JSON object per line in, one per line out; every reply carries `ok` and `frame`
(the driver's frame counter). Script lines may carry `expect` (below); the first
failed `expect` fails the run (exit 1, including for direct stdin clients).

| Command | Effect |
|---|---|
| `tree` | Elements (key, role, label, text, rect, focused) plus `focus`. Secure fields carry no text. |
| `a11y` | `accessibility_json()`. |
| `find` | `{"key"\|"key_prefix"\|"text"\|"label"}` (exact key, key family — real tiles are `tile-<id>` — substring text/label) → coords, valid for one frame only. |
| `tap` | Same target, plus `{"x","y"}`; goes through normal hit-testing and fails when the point hits nothing or a covering element. |
| `move` | Same target; pointer move. |
| `drag` | `{"from": target, "dy", "dx"?, "steps"?}` center-based drag. |
| `wheel` | `{"dy", "dx"?, "x"?, "y"?}` at the viewport centre by default. |
| `key` | `{"name", "mods"?}`: `Enter`, `Backspace`, arrows, `F1`–`F24`, single chars → `Key::Text`. |
| `type` | Paste literal text into the focused field (visible in the transcript as `***`). |
| `type_env` | Paste `$VAR` without echoing it. Only `^ENTE_TEST_[A-Z_]+$` names resolve; every name except `ENTE_TEST_EMAIL` and `ENTE_TEST_HOST` is a secret and pastes only into secure fields and code boxes. |
| `resize` | `{"w","h"}`: headless viewport resize on the virtual clock. |
| `wait` | `{"for": target\|"idle", "timeout_ms"?}`: pumps frames (60 Hz virtual time, engine wakes, `poll` drains, with scheduler yields) until the condition holds on a presented frame. `idle` requires frame quiet, an unchanged presented tree across the quiet run (a blinking caret still settles; a late font load, engine answer or relayout restarts the verdict), *and* the showing section settled (no gallery tiles loading, no decodes in flight; `wiring::ready`'s section rule), because quiet plus a stable tree cannot see in-flight thumbnail fetches (#148). The loop ends only when the frame budget *and* the wall-clock deadline both expire, so a slow engine under load cannot false-timeout. A timeout fails with a state/tree diagnostic dump. There is no `sleep` command. |
| `snap` | `{"path"?}`: current frame PNG at session size × scale. The offscreen path bypasses the app compositor, so the viewer's Fit photo renders as its placeholder in agent snaps (a Rune API gap: compositors run only on the windowed path). |
| `drop_files` | `{"paths": [...]}` (1–64 non-empty strings): injects a window file drop through Rune's real drop route (`on_drop_files` → `upload_shell::dropped` → `FilesDropped`), the same path a user drag takes. Paths resolve against the driver process's working directory. |
| `state` | Redacted auth/gallery/viewer/upload summary (variant names and counts only). The `upload` section carries the session state name, session/collection ids, the pre-session source count, and per-file `{job, state, ...}` outcomes (stage/done/total while uploading, outcome/reason names when settled) — never paths. |
| `quit` | Final dump, engine shutdown, exit 0 — or 1 when any reply in the run failed. EOF behaves the same. |

`expect` (any command but `quit`): `{"state": {"auth": "SignedIn", "gallery": {...},
"upload": {...}}, "tree_contains": "...", "a11y_contains": "...", "focus": "key"|null}`.
`gallery` and `upload` compare field-wise (each named field must equal the
summary's); other top-level state keys compare exactly. On mismatch the
reply is `ok: false` with `expected`/`actual` JSON and an auto-`snap` of the failure.

## Secrets

`type_env` values come from the `ENTE_TEST_*` snapshot taken once at startup, so a
recorded script replays against the same secrets. Classification fails closed:
only `ENTE_TEST_EMAIL` and `ENTE_TEST_HOST` are plain and paste anywhere; every
other `ENTE_TEST_*` name is a secret and only pastes into a secure field or a
code box — anywhere else (for example the plain email field) the command is
refused before anything is typed, so the value can never surface in the tree,
the a11y dump or a snapshot. Replies, the tree, `a11y`, the transcript and logs
never carry secret values: secure fields have no text in the first place, OTP
code-box digits are redacted from every textual evidence dump, and `type`/`key` text is
scrubbed to `***` before the transcript line is written. The sample journey
uses `type_env` for email and password alike (email shows as typed text afterwards,
exactly as with a real user typing it — that is app behaviour, not an echo: the
command, reply and transcript never contain the value). Snaps render pixels as-is,
like `--snap`: do not snap a screen showing secrets, including the automatic
failure snap written for a failed `expect` (a failed `expect` while a code box is
presented skips its snap and reports `null` instead). `type_env` hands Rune an
owned `String`, and Rune keeps a plain copy in its input state; treating that
copy as out of scope is a recorded Rune API gap, not a claim that no copy exists.

## Determinism

Same script + same mock ⇒ same transcript, except the `frame` counter (engine-thread
scheduling). The `same_script_twice_gives_the_same_transcript` test pins this: it
strips `frame` and compares the rest byte for byte. Intermediate timers are virtual
(`wake_after` deadlines run on the driver's clock), so countdowns and cooldowns are
frame-deterministic once armed.

Deviations from the original brief, with reasons:

- No per-engine-event counter. Engine answers arrive through `app_poll`'s
  drain, which the driver cannot observe without touching the wiring; the
  frame-level quiet streak plus `mock_requests` (visible in the timeout diagnostic)
  are the idleness/activity signals. PR2 adds the `metrics` command (RSS, CPU, frames).
- `--clock real` paces wall time for real-account runs. No CI loop runs
  `tests/agent/*.jsonl` yet (only the `agent-drive` wrapper tests); mock journeys
  run locally with `--mock --clock virtual`, and the real journey
  (`real-mvp.jsonl`) runs locally against the test account only.
- `--mock` without `--mock-items` shows the post-login gallery failure screen (the sync
  routes 404, as in `wiring_tests`); gallery-content scenarios use `--mock-items N`.
  A static encrypted sync mock (collections/files/thumbnails) is tracked future work.
- Real keyring entries are endpoint-scoped, so `--profile-dir` alone does not isolate a
  real-account run from the stored session; `--mock` never touches the keyring.

## CI

No workflow runs `tests/agent/*.jsonl` yet (the linux job runs only the
`agent-drive` wrapper tests). When a journey loop lands, it must list the mock
scenarios explicitly and exclude `real-mvp.jsonl`: that script needs the live
test account and the real password flow, so it can never pass under `--mock`.
Scenarios are regression tests: add a script for every new user journey, with `expect`
on the states that matter.
