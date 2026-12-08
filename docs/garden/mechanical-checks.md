# Mechanical loop checks

`scripts/pre-pr.sh` (fast default, for agents) runs guardrails, script fixtures, fmt, and
`cargo check` plus the tests of only the crates touched vs the base, through `build-slot`; CI
runs the full clippy/test set. `--full` adds the whole-workspace clippy/tests and stress
repeats locally. Local CodeRabbit runs only when signed in. Cache pruning is a separate
opt-in command.
`XREVIEW_AUTHOR_MODEL=provider/model scripts/xreview.sh 'task description'` is the separate cross-model step. Commit
first; both the size check and review use the committed diff against the merge
base with `origin/main` (`BASE` overrides it).

## Size and exhaustive steps

Guardrails measures 1,000 changed lines (added + deleted) against the merge base, excluding docs,
vendor, tests, fixtures, `bench/`, `benches/` and Cargo.lock; binary files have no line count. It
warns locally, fails in CI: CI sets `PR_SIZE_STRICT=1` on pull requests, where over budget fails the
`guardrails` job, as does an unresolvable base or a failed diff. The escape hatch is the
`size-exception` PR label: the workflow reads `github.event.pull_request.labels` into
`PR_SIZE_EXCEPTION=1`, and the diff must also change `docs/garden/decisions.md` with the reason it
cannot split. The workflow also passes the trusted PR number; the grandfathered set (#43, #46, #51,
#54, #55, #56) in `scripts/guardrails.py` skips the decisions-diff requirement. Adding or removing
the label reruns CI so the gate sees the current label set.
`--no-renames` means a pure move counts as a full delete plus add: split moves into their own PR, or
use the size-exception path. `PR_SIZE_BUDGET` overrides the threshold and `BASE` the comparison base.

## Follow-up issues (sub-Major findings)

Sub-Major findings from CodeRabbit, Greptile or Codex-bot do not go into that PR and get no fix
rounds, in any review round. Open one issue per PR titled `Follow-ups from PR #N review`, label
it `review-followup`, and list every finding as a checklist item with a link to its review thread.
Reply to each thread with the issue link, then resolve the thread. Realistic Critical and Major findings still
block the PR until fixed or rebutted with evidence.

Every first-party `fn step` or `fn *_step` (including const/unsafe qualifiers) uses this single rustfmt-compatible line immediately
before its declaration:

```rust
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
```

The guard checks this source convention; Clippy checks enum types. It is not a
Rust parser and does not prove a transition table total. In particular Clippy's
wildcard lints do not cover tuple scrutinees such as engine.rs and scrubber.rs; review checklist #25 still applies.

## Build-cache cap

`scripts/prune-target.sh` resolves Cargo metadata's `build_directory` (falling
back to `target_directory`); `TARGET_DIR` overrides it. A relative override is
resolved from the caller directory; an empty override is refused. The target
must contain a valid Cargo `CACHEDIR.TAG`. Cargo 1.100 stores build
artifacts under `<profile>/build/<crate>/<hash>/`, including cross-target profiles.
The script orders recognized hex hash directories by directory modification time
and removes oldest first until the size is at most `PRUNE_MAXSIZE` (default 8GB,
decimal units). Usage counts allocated blocks once per device/inode, including
hardlinked outputs; deleting one link does not release the surviving link's charge. Directory mtime is build recency, not a claim of access-time LRU.
Files outside these directories are retained; if they alone exceed the cap the
script warns. Rebuilds regenerate deleted artifacts.

Dry-run is the default (`DRY_RUN=1`); `DRY_RUN=0` explicitly enables deletion.
Dry runs create no lock files and profiles without existing Cargo locks are
skipped. These scripts support Linux/macOS only (`fcntl` locks).
Stop builds before deleting: existing profile locks are held for the run (exit 3
on contention), but a concurrent Cargo process could create a new profile.
Directory symlinks are never followed. No cargo-sweep installation is needed.
Do not use deletion mode on the shared target during validation.

## Cross-model reviewer

The standalone helpers require Python 3.9+ and OpenCode 2.4+. The full pre-PR
loop and fixture tests require Python 3.11+ (guardrails uses `tomllib`).
The default reviewer is `opencode/deepseek-v4.1-flash-free`; `XREVIEW_MODEL`
explicitly selects another reviewer. `XREVIEW_AUTHOR_MODEL` is required and
matching author/reviewer identities are refused (provider and `-free` aliases
are normalized). There is no automatic fallback or limit bypass.
`XREVIEW_TIMEOUT` defaults to 900 seconds. CI, missing/bad refs, tool
failures/timeouts, and missing completion markers fail the command. `-h`/`--help`
show usage without Git/model calls; other leading options are rejected. Failure
diagnostics expose only usage-limit, auth, network or other categories.
Findings are printed; the script does not decide whether they are valid or gate
on their number. Review every finding before pushing.

This command is opt-in: it sends **private tracked source** to a hosted model.
OpenCode free-model terms may permit retaining prompts/completions or using them
to improve models during the free period; check the selected model's current
[data terms](https://opencode.ai/docs/console/models/) before choosing this route.
The command is never part of pre-pr.sh or CI by default.

Committed text source, manifests/lockfiles, workflows, hooks and script JSON are
eligible. `.cargo/local.toml`, env/credential-looking paths and unsupported types
are omitted; only their names are listed in the prompt for manual review. No
untracked files are attached. The task, AGENTS.md, checklist, decisions and the
eligible diff form the attachment. Never put credentials in source or task text.
A short credential-marker tripwire cannot prove arbitrary source contains no secrets.

OpenCode runs from a temporary directory with tools denied, stdin closed, an
empty HOME/config and a private server.
`OPENCODE_DISABLE_PROJECT_CONFIG=1` disables ancestor discovery, while
`OPENCODE_CONFIG` selects only the temporary deny-all configuration. No ambient config, project instructions,
plugins or MCP settings are copied. Before the model call, OpenCode's actual
configuration-source report is checked; any source outside the temporary root
(including system config/MDM) refuses the review. Its normal data/cache locations remain
available for provider authentication; credential files are never attached.
Temporary directories inside the checkout are refused.
Only temporary configuration/prompt/output files are removed automatically.
OpenCode retains archived session history, including the prompt and response,
in its normal data directory: `--archived` hides the session, it does not delete
its database records. No persistent configuration is changed. OpenCode's installed CLI help and upstream
[permissions](https://opencode.ai/docs/permissions/),
[config](https://opencode.ai/docs/config/) and
[instructions](https://opencode.ai/docs/instructions/) were checked 2026-12-02.

## Visual-regression gate

The `linux-release` job renders every scene in `scripts/render_snapshots.sh` (that script is the
scene list's single source of truth; the baselines workflow shares it) and compares each
PNG against its golden baseline in `tests/visual/baselines/` with
`scripts/visual_compare.py` (stdlib only): each render is box-downscaled by `--downscale`
(10, exact integer averages; every scene size is a multiple of 10) and compared against
its stored baseline. A pixel differs when any channel is more than `--tolerance` (2)
out, and a scene fails past `--max-ratio` (0.0002) differing pixels or on a scaled size
change. The gate is this tight because CI's lavapipe renderer is bit-identical run to
run (0 differing pixels at tolerance 0, measured against real CI snapshots): tolerance 2
absorbs only the measured ±2 local-GPU variance, while a +8 global colour-token shift
(100% of pixels), a full-width 1-px hairline at +40 (averages to +4 per downscaled
pixel, 0.46% of gallery-1920x1080) and an 80x80 full-size erasure (8x8 downscaled
pixels, 0.077%) all fail — each passes under the old tolerance 8 / ratio 0.001 gate.
Failures write red-highlight diffs, upload them with the renders as the
`visual-diffs` artifact, and fail the job. The comparator's own fixtures live in
`scripts/tests/test_visual_compare.py` (identical → pass at CI thresholds, the three
regressions above → fail under both the explicit CI flags and the shipped defaults
while passing under the old flags, sub-tolerance noise → pass, moved block → fail
with an exact red-pixel count, greyscale baseline → decodes, missing-IEND and
zero-dimension inputs → fail closed, plus corrupt/missing inputs, empty
baselines and non-divisible renders → fail closed); the `guardrails` job and
`scripts/pre-pr.sh` run them.

Baselines come from CI's lavapipe renderer, never from a local GPU: `gh workflow run
visual-baselines.yml --ref <branch>`, clear the download dir and fetch the
`visual-baselines` artifact (`vb=$(mktemp -d) && gh run download <run-id> --name
visual-baselines --dir "$vb"`: a fresh directory per refresh, so a stale or concurrent
download cannot sneak in), sync it exactly over `tests/visual/baselines/` (delete the directory's PNGs
first, then copy: a renamed or removed scene must leave no stale baseline behind, since
a baseline with no render fails the gate; chain it with `&&` after the download and a
`ls "$vb"/*.png` check, so a failed or empty download deletes nothing), and commit it in the same PR as the
intentional UI change. The workflow's prepare step (`visual_compare.py --prepare`, same downscale)
keeps each baseline under 300 KB; if a new scene outgrows that, raise the downscale
instead of committing a bigger file. Lavapipe renders are bit-identical run to run,
and a local GPU differs only within ±2 levels (measured 2026-12-03), inside the
tolerance — but GPUs still vary by vendor, so CI stays the source of truth.

## Fixture verification

`python3 -I scripts/tests/test_mechanical.py` uses temporary Git repositories,
fake build trees and a fake OpenCode executable. It checks default dry-run,
oldest-first deletion, symlink containment, lock contention, invalid inputs,
review allowlisting/isolation, failed refs and incomplete model answers, and the
PR size gate's warn-only, strict, fail-closed, binary-row and
decisions-entry modes.
It does not contact the real review provider or build Cargo artifacts.

The installed OpenCode 2.4.3 `debug config --standalone` was also probed with a
harmless ancestor instruction config: it appeared with discovery enabled and
disappeared with discovery disabled; the explicit config still parsed to one
`action: *, resource: *, effect: deny` rule. This checked real config resolution
without contacting the model service. Fixture Git calls ignore ambient Git
environment/system/global config and disable commit signing and hooks.
