#!/usr/bin/env bash
# Reproduce the minimal Photos dependency closure without fetching Ente history.
set -euo pipefail
rev=${1:?usage: scripts/vendor-ente.sh <upstream-rev>}
root=$(cd "$(dirname "$0")/.." && pwd)
source_dir=${ENTE_UPSTREAM_DIR:-/home/wraient/Projects/ente}
tmp=
if ! git -C "$source_dir" cat-file -e "$rev:rust/Cargo.toml" 2>/dev/null; then
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    git -C "$tmp" init -q
    git -C "$tmp" remote add origin https://github.com/ente-io/ente.git
    git -C "$tmp" config core.sparseCheckout true
    printf 'rust/crates/\nrust/Cargo.toml\nLICENSE\n' > "$tmp/.git/info/sparse-checkout"
    git -C "$tmp" fetch --depth=1 --filter=blob:none origin "$rev"
    source_dir=$tmp
fi
resolved=$(git -C "$source_dir" rev-parse "$rev^{commit}")
mkdir -p "$root/vendor/ente"
# git archive reads the requested revision, never uncommitted upstream files.
for crate in core accounts collections photos assets exif location vecdb; do
    rm -rf "$root/vendor/ente/$crate"
    mkdir -p "$root/vendor/ente/$crate"
    git -C "$source_dir" archive "$resolved" "rust/crates/$crate" |
        tar -x --strip-components=3 -C "$root/vendor/ente/$crate"
    # Application tests exercise the reused APIs; do not resolve Museum/Postgres.
    python3 - "$root/vendor/ente/$crate/Cargo.toml" <<'PYTHON'
import re, sys
from pathlib import Path
manifest=Path(sys.argv[1])
text=manifest.read_text().replace('[package]','[package]\nautotests = false\nautoexamples = false',1)
text=re.sub(r'\[dev-dependencies\]\n.*?(?=^\[|\Z)', '', text, flags=re.S|re.M)
text+='\n[lib]\ntest = false\ndoctest = false\nbench = false\n'
manifest.write_text(text)
PYTHON
done
git -C "$source_dir" show "$resolved:LICENSE" > "$root/vendor/ente/LICENSE"
cat > "$root/vendor/ente/VENDOR.md" <<DOC
# Vendored Ente Rust crates

Upstream: https://github.com/ente-io/ente
Revision: $resolved
Crates: ente-core, ente-accounts, ente-collections, ente-photos,
ente-assets, ente-exif, ente-location, ente-vecdb.

Reproduce: scripts/vendor-ente.sh $resolved
Set ENTE_UPSTREAM_DIR to use a different local checkout; otherwise a filtered,
shallow fetch is used if the revision is unavailable locally.

Local patches (all eight manifests): disable upstream lib test/doctest/bench,
integration-test and example targets, and remove upstream dev-dependencies.
This excludes the embedded PostgreSQL Museum harness and keeps workspace
\`cargo test\`/\`--all-targets\` runs from compiling upstream-only test code.
Production sources and dependencies are unchanged.
Application tests exercise the reused APIs directly; run upstream tests in Ente.
Workspace-inherited versions are defined in the root Cargo.toml.
The upstream AGPL license and source license headers are preserved.
DOC
