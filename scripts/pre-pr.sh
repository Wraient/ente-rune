#!/bin/sh
# The pre-PR loop's mechanical half (AGENTS.md "Pre-PR loop").
#
# Default (fast, for agents): guardrails, script fixtures, fmt, then
# `cargo check` and the tests of only the crates touched vs BASE. Open a
# draft PR early and let CI run the full set (clippy + every test +
# release build + visual gate); only realistic Major findings block merge.
#
#   --full     also run scripts/clippy.sh, scripts/test.sh (all crates) and
#              the stress re-runs, i.e. the old behaviour. CI covers this.
#   STRESS=N   (--full only) re-run touched crates' tests N extra times (default 5)
#   BASE=ref   comparison base (default origin/main)
#   NO_CR=1    skip the local CodeRabbit review
#
# Compile/test invocations (clippy.sh, test.sh, cargo check/test) go through
# build-slot when it is on PATH, so local builds respect the machine's
# slot/RAM/disk limits. Guardrails and fmt need no build and run directly,
# so the fast loop never stalls waiting for a slot on those steps.
set -eu
cd "$(dirname "$0")/.."
base="${BASE:-origin/main}"
stress="${STRESS:-5}"
mode=fast
for arg in "$@"; do
  case "$arg" in
    --full) mode=full ;;
    -h|--help) echo "usage: scripts/pre-pr.sh [--full]  (BASE, STRESS, NO_CR env; see header)"; exit 0 ;;
    *) echo "pre-pr: unknown argument: $arg" >&2; exit 2 ;;
  esac
done

step() { printf '\n== %s\n' "$*"; }
slot() {
  if command -v build-slot >/dev/null 2>&1; then build-slot "$@"; else "$@"; fi
}

# Crates whose files changed since the base (first-party only). A bad BASE is an error, not "nothing changed".
changed=$(git diff --name-only --no-renames "$base"...HEAD -- apps crates features) \
  || { echo "pre-pr: cannot diff against BASE=$base (fetch it or set BASE)"; exit 1; }
crates=$(printf '%s\n' "$changed" | awk -F/ 'NF > 2 {print $1"/"$2}' | sort -u \
  | while read -r dir; do
      if [ -f "$dir/Cargo.toml" ]; then sed -n 's/^name *= *"\(.*\)"/\1/p' "$dir/Cargo.toml" | head -n1; fi
    done)
# A root manifest/lockfile change can affect every crate: treat it as "all".
root_manifests=$(git diff --name-only --no-renames "$base"...HEAD -- Cargo.toml Cargo.lock) \
  || { echo "pre-pr: cannot diff against BASE=$base (fetch it or set BASE)"; exit 1; }
if [ -n "$root_manifests" ]; then crates=ALL; fi

step guardrails
scripts/guardrails.sh
step "script fixtures"
python3 -I scripts/tests/test_mechanical.py
python3 -I scripts/tests/test_visual_compare.py
python3 -I scripts/tests/test_agent_drive.py
python3 -I scripts/tests/test_vips_manifest.py
step fmt
cargo fmt --all --check

if [ "$mode" = full ]; then
  step clippy
  slot scripts/clippy.sh
  step test
  slot scripts/test.sh
else
  if [ "$crates" = ALL ]; then
    step "check (all first-party crates; root manifest changed)"
    slot python3 scripts/packages.py check --all-features
    step "test (all first-party crates; root manifest changed)"
    slot python3 scripts/packages.py test --all-features
  elif [ -n "$crates" ]; then
    pkgs=$(printf -- '-p %s ' $crates)
    step "check touched crates: $(echo "$crates" | tr '\n' ' ')"
    # shellcheck disable=SC2086 # reason: word-split the -p list on purpose
    slot cargo check --locked $pkgs --all-features
    step "test touched crates: $(echo "$crates" | tr '\n' ' ')"
    # shellcheck disable=SC2086 # reason: word-split the -p list on purpose
    slot cargo test --locked $pkgs --all-features
  else
    step "check/test skipped (no Rust crates touched vs $base; CI runs the full set)"
  fi
fi

# Stress re-runs stay a --full-only flake detector; CI does not repeat tests.
if [ "$mode" = full ] && [ "$crates" != ALL ] && [ -n "$crates" ] && [ "$stress" -gt 0 ]; then
  step "stress x$stress: $(echo "$crates" | tr '\n' ' ')"
  pkgs=$(printf -- '-p %s ' $crates)
  i=1
  while [ "$i" -le "$stress" ]; do
    # shellcheck disable=SC2086 # reason: word-split the -p list on purpose
    slot cargo test -q $pkgs >/dev/null 2>&1 || { echo "flaky or failing on run $i:"; cargo test $pkgs 2>&1 | tail -40; exit 1; }
    i=$((i + 1))
  done
fi

if [ -z "${NO_CR:-}" ] && command -v coderabbit >/dev/null 2>&1 \
  && coderabbit auth status --agent 2>/dev/null | grep -q '"authenticated":true'; then
  step "coderabbit (gate: major) vs $base"
  coderabbit review --agent --base "$base" --gate major
else
  step "coderabbit skipped (not installed or not signed in; run 'coderabbit auth login')"
fi
if [ "$mode" = full ]; then
  step "pre-pr --full: mechanical checks passed — now answer docs/garden/review-checklist.md for this diff"
else
  step "pre-pr (fast): passed — open a draft PR early; CI runs the full set"
fi
