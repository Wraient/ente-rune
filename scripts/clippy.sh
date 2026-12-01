#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
# Explicit first-party package selection avoids imposing app lints on vendor crates.
python3 scripts/packages.py clippy --all-targets --all-features -- -D warnings
