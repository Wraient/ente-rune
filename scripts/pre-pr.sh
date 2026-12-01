#!/bin/sh
# The pre-PR loop's mechanical half (AGENTS.md "Pre-PR loop"). Run until it passes, then answer
# docs/garden/review-checklist.md for the diff and push.
#   STRESS=N   re-run the tests of crates touched since BASE N extra times (default 5) to catch flakes
#   BASE=ref   comparison base (default origin/main)
#   NO_CR=1    skip the local CodeRabbit review
set -eu
cd "$(dirname "$0")/.."
base="${BASE:-origin/main}"
stress="${STRESS:-5}"

step() { printf '\n== %s\n' "$*"; }

step guardrails
scripts/guardrails.sh
step fmt
cargo fmt --all --check
step clippy
scripts/clippy.sh
step test
scripts/test.sh

# Crates whose files changed since the base (first-party only).
crates=$(git diff --name-only "$base"...HEAD -- apps crates features 2>/dev/null \
  | awk -F/ '{print $1"/"$2}' | sort -u \
  | while read -r dir; do
      [ -f "$dir/Cargo.toml" ] && sed -n 's/^name *= *"\(.*\)"/\1/p' "$dir/Cargo.toml" | head -n1
    done)
if [ -n "$crates" ] && [ "$stress" -gt 0 ]; then
  step "stress x$stress: $(echo "$crates" | tr '\n' ' ')"
  pkgs=$(printf -- '-p %s ' $crates)
  i=1
  while [ "$i" -le "$stress" ]; do
    # shellcheck disable=SC2086 # reason: word-split the -p list on purpose
    cargo test -q $pkgs >/dev/null 2>&1 || { echo "flaky or failing on run $i:"; cargo test $pkgs 2>&1 | tail -40; exit 1; }
    i=$((i + 1))
  done
fi

if [ -z "${NO_CR:-}" ] && command -v coderabbit >/dev/null 2>&1 \
  && ! coderabbit auth status 2>&1 | grep -q 'signed out'; then
  step "coderabbit (gate: major) vs $base"
  coderabbit review --agent --base "$base" --gate major
else
  step "coderabbit skipped (not installed or not signed in; run 'coderabbit auth login')"
fi
step "pre-pr: mechanical checks passed — now answer docs/garden/review-checklist.md for this diff"
