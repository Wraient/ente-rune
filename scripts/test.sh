#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
python3 scripts/packages.py test --all-features
