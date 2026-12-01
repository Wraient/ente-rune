# Vendored Ente Rust crates

Upstream: https://github.com/ente-io/ente
Revision: 82415edd33928745d9b0ac1b2eccbe6755d7ee7d
Crates: ente-core, ente-accounts, ente-collections, ente-photos,
ente-assets, ente-exif, ente-location, ente-vecdb.

Reproduce: scripts/vendor-ente.sh 82415edd33928745d9b0ac1b2eccbe6755d7ee7d
Set ENTE_UPSTREAM_DIR to use a different local checkout; otherwise a filtered,
shallow fetch is used if the revision is unavailable locally.

Local patches (all eight manifests): disable upstream lib test/doctest/bench,
integration-test and example targets, and remove upstream dev-dependencies.
This excludes the embedded PostgreSQL Museum harness and keeps workspace
`cargo test`/`--all-targets` runs from compiling upstream-only test code.
Production sources and dependencies are unchanged.
Application tests exercise the reused APIs directly; run upstream tests in Ente.
Workspace-inherited versions are defined in the root Cargo.toml.
The upstream AGPL license and source license headers are preserved.
