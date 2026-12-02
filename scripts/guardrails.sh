#!/bin/sh
# Compile-free checks, seconds: run before every push (CI runs the same). Needs python3 >= 3.11 and cargo.
set -eu
cd "$(dirname "$0")/.."
status=0
python3 -I scripts/guardrails.py || status=1
# Rune's own pin checker; refresh the reference manifest on every Rune bump (AGENTS.md).
python3 -I scripts/check_rune_pins.py --rune-manifest scripts/reference/rune-Cargo.toml || status=1
exit "$status"
