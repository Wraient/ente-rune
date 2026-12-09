#!/usr/bin/env bash
# Reproduce the minimal Photos dependency closure without fetching Ente history.
set -euo pipefail
rev=${1:?usage: scripts/vendor-ente.sh <upstream-rev>}
root=$(cd "$(dirname "$0")/.." && pwd)
source_dir=${ENTE_UPSTREAM_DIR:-}
tmp=
stage=$(mktemp -d)
cleanup() {
    if [ -n "$tmp" ]; then rm -rf "$tmp"; fi
    rm -rf "$stage"
}
trap cleanup EXIT
if [ -n "$source_dir" ] && git -C "$source_dir" cat-file -e "$rev:rust/Cargo.toml" 2>/dev/null; then
    resolved=$(git -C "$source_dir" rev-parse "$rev^{commit}")
else
    tmp=$(mktemp -d)
    git -C "$tmp" init -q
    git -C "$tmp" remote add origin https://github.com/ente-io/ente.git
    git -C "$tmp" config core.sparseCheckout true
    printf 'rust/crates/\nrust/Cargo.toml\nLICENSE\n' > "$tmp/.git/info/sparse-checkout"
    git -C "$tmp" fetch --depth=1 --filter=blob:none origin "$rev"
    # A fetched branch name creates no local ref of that name; FETCH_HEAD names the commit.
    resolved=$(git -C "$tmp" rev-parse "FETCH_HEAD^{commit}")
    source_dir=$tmp
fi
vendor="$stage/vendor/ente"
mkdir -p "$vendor"
# git archive reads the requested revision, never uncommitted upstream files.
for crate in core accounts collections photos assets exif location vecdb; do
    rm -rf "$vendor/$crate"
    mkdir -p "$vendor/$crate"
    git -C "$source_dir" archive "$resolved" "rust/crates/$crate" |
        tar -x --strip-components=3 -C "$vendor/$crate"
    # Application tests exercise the reused APIs; do not resolve Museum/Postgres.
    python3 - "$vendor/$crate/Cargo.toml" <<'PYTHON'
import re, sys
from pathlib import Path
manifest=Path(sys.argv[1])
text=manifest.read_text().replace('[package]','[package]\nautotests = false\nautoexamples = false',1)
text=re.sub(r'\[dev-dependencies\]\n.*?(?=^\[|\Z)', '', text, flags=re.S|re.M)
# Upstream's workspace rustc lints, inlined: this workspace's lints are for first-party crates.
text=text.replace('[lints]\nworkspace = true\n', '''[lints.rust]
unexpected_cfgs = { level = "deny", check-cfg = ['cfg(frb_expand)'] }
unsafe_code = "deny"
''')
text+='\n[lib]\ntest = false\ndoctest = false\nbench = false\n'
manifest.write_text(text)
PYTHON
done
# The current checkout stays intact if this upstream revision cannot accept the patch.
git -C "$stage" apply --check "$root/scripts/patches/ente-login-snapshot.patch"
git -C "$stage" apply "$root/scripts/patches/ente-login-snapshot.patch"
git -C "$stage" apply --check "$root/scripts/patches/ente-login-recovery.patch"
git -C "$stage" apply "$root/scripts/patches/ente-login-recovery.patch"
git -C "$stage" apply --check "$root/scripts/patches/ente-login-two-factor-recovery.patch"
git -C "$stage" apply "$root/scripts/patches/ente-login-two-factor-recovery.patch"
git -C "$stage" apply --check "$root/scripts/patches/ente-stream-random-access.patch"
git -C "$stage" apply "$root/scripts/patches/ente-stream-random-access.patch"
git -C "$source_dir" show "$resolved:LICENSE" > "$vendor/LICENSE"
# Clippy reads the nearest clippy.toml: keep upstream's, not this repo's first-party rules.
git -C "$source_dir" show "$resolved:rust/clippy.toml" > "$vendor/clippy.toml"
cat > "$vendor/VENDOR.md" <<DOC
# Vendored Ente Rust crates

Upstream: https://github.com/ente-io/ente
Revision: $resolved
Crates: ente-core, ente-accounts, ente-collections, ente-photos,
ente-assets, ente-exif, ente-location, ente-vecdb.

Reproduce: scripts/vendor-ente.sh $resolved
Extraction and patch validation run in staging; patch failure preserves the current tree.
Set ENTE_UPSTREAM_DIR to use a local checkout; otherwise a filtered,
shallow fetch is used if the revision is unavailable locally.

Local patches (all eight manifests): disable upstream lib test/doctest/bench,
integration-test and example targets, remove upstream dev-dependencies, and inline
upstream's workspace rustc lints (unsafe_code, unexpected_cfgs) per crate so the
root workspace lints stay first-party only.
vendor/ente/clippy.toml is upstream's rust/clippy.toml, for the same reason.
This excludes the embedded PostgreSQL Museum harness and keeps workspace
\`cargo test\`/\`--all-targets\` runs from compiling upstream-only test code.
Production patch: scripts/patches/ente-login-snapshot.patch adds an owned LoginFlow
snapshot with a zeroizing KEK copy, so retired auth work cannot mutate the live challenge.
Production patch: scripts/patches/ente-login-recovery.patch adds \`LoginFlow\` account-recovery
transitions (\`has_auth_response\`, \`send_recovery_ott\`, \`recover_with_key\`), mirroring
\`web/packages/accounts/pages/recover.tsx:34-78\`: the OTT leg sends exactly one login OTT and
the key leg decrypts the held response locally with no round-trip.
Production patch: scripts/patches/ente-login-two-factor-recovery.patch adds the
second-factor recovery states (\`start_two_factor_recovery\`, \`finish_two_factor_recovery\`),
mirroring \`web/packages/accounts/pages/two-factor/recover.tsx:64-141\`: the start fetches the
encrypted envelope for the active TOTP or passkey session, and the key leg decrypts it locally,
removes the factor, then unlocks with a held KEK or continues at the password step.
Production patch: scripts/patches/ente-stream-random-access.patch adds
ente_core::crypto::random_access, the random-access secretstream primitive (HChaCha20 key
derivation, the MAC-derived nonce chain, per-chunk MAC/tag verification) used by
crates/ente-media's seekable reader; it adds workspace chacha20/poly1305 to ente-core and has no
ente-media dependency. Other production dependencies are unchanged.
Application tests exercise the reused APIs directly; run upstream tests in Ente.
Workspace-inherited versions are defined in the root Cargo.toml.
The upstream AGPL license and source license headers are preserved.
DOC

# Only publish the staged tree after extraction, patching and metadata all succeeded.
mkdir -p "$root/vendor/ente"
for crate in core accounts collections photos assets exif location vecdb; do
    rm -rf "$root/vendor/ente/$crate"
    mv "$vendor/$crate" "$root/vendor/ente/$crate"
done
for file in LICENSE clippy.toml VENDOR.md; do
    mv "$vendor/$file" "$root/vendor/ente/$file"
done
