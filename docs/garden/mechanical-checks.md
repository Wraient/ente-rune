# Mechanical loop checks

`scripts/pre-pr.sh` runs guardrails, script fixtures, Rust checks/tests, stress
repeats, local CodeRabbit when signed in, and a build-cache **dry run**.
`scripts/xreview.sh 'task description'` is the separate cross-model step. Commit
first; both the size warning and review use the committed diff against the merge
base with `origin/main` (`BASE` overrides it).

## Size and exhaustive steps

Guardrails warns above 1,000 added/deleted lines, excluding docs, vendor, tests,
fixtures, benches and Cargo.lock. Binary files have no line count. Missing bases
are reported as skipped. `PR_SIZE_BUDGET` overrides the warning threshold.

Every first-party `fn step` uses this single rustfmt-compatible line immediately
before its declaration:

```rust
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
```

The guard checks this source convention; Clippy checks enum types. It is not a
Rust parser and does not prove a transition table total. In particular Clippy's
wildcard lints do not cover tuple scrutinees; review checklist #25 still applies.

## Build-cache cap

`scripts/prune-target.sh` resolves Cargo metadata's `build_directory` (falling
back to `target_directory`); `TARGET_DIR` overrides it. Cargo 1.100 stores build
artifacts under `<profile>/build/<crate>/<hash>/`, including cross-target profiles.
The script orders recognized hex hash directories by directory modification time
and removes oldest first until the size is at most `PRUNE_MAXSIZE` (default 8GB,
decimal units). Directory mtime is build recency, not a claim of access-time LRU.
Files outside these directories are retained; if they alone exceed the cap the
script warns. Rebuilds regenerate deleted artifacts.

Dry-run is the default (`DRY_RUN=1`); `DRY_RUN=0` explicitly enables deletion.
Stop builds before deleting: existing profile locks are held for the run (exit 3
on contention), but a concurrent Cargo process could create a new profile.
Directory symlinks are never followed. No cargo-sweep installation is needed.
Do not use deletion mode on the shared target during validation.

## Cross-model reviewer

Requires Python 3.11+, OpenCode 2.4+ and the
`opencode/deepseek-v4.1-flash-free` model. No fallback model is selected.
`XREVIEW_TIMEOUT` defaults to 900 seconds. CI, missing/bad refs, unsupported diff
paths, tool failures/timeouts, and missing completion markers fail the command.
Findings are printed; the script does not decide whether they are valid or gate
on their number. Review every finding before pushing.

Only committed Rust source under apps/crates/features, Python/shell source under
scripts, Markdown under docs, and AGENTS.md are allowed. Any other changed path
refuses the whole review instead of silently omitting part of the diff. The task,
AGENTS.md, checklist, decisions and committed diff form the attachment. Never put
credentials in source or task text. A short credential-marker tripwire is not a
proof that arbitrary source contains no secrets.

OpenCode runs from a temporary directory with tools denied, stdin closed, an
empty HOME/config and a private server.
`OPENCODE_DISABLE_PROJECT_CONFIG=1` disables ancestor discovery, while
`OPENCODE_CONFIG` selects only the temporary deny-all configuration. No ambient config, project instructions,
plugins or MCP settings are copied. Its normal data/cache locations remain
available for provider authentication; credential files are never attached.
Temporary directories inside the checkout are refused.
Temporary configuration/prompt/output are removed automatically; no persistent
configuration is changed. OpenCode's installed CLI help and upstream
[permissions](https://opencode.ai/docs/permissions/),
[config](https://opencode.ai/docs/config/) and
[instructions](https://opencode.ai/docs/instructions/) were checked 2026-12-02.

## Fixture verification

`python3 -I scripts/tests/test_mechanical.py` uses temporary Git repositories,
fake build trees and a fake OpenCode executable. It checks default dry-run,
oldest-first deletion, symlink containment, lock contention, invalid inputs,
review allowlisting/isolation, failed refs and incomplete model answers.
It does not contact the real review provider or build Cargo artifacts.

The installed OpenCode 2.4.3 `debug config --standalone` was also probed with a
harmless ancestor instruction config: it appeared with discovery enabled and
disappeared with discovery disabled; the explicit config still parsed to one
`action: *, resource: *, effect: deny` rule. This checked real config resolution
without contacting the model service. Fixture Git calls ignore ambient Git
environment/system/global config and disable commit signing and hooks.
