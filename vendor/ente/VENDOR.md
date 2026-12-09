# Vendored Ente Rust crates

Upstream: https://github.com/ente-io/ente
Revision: 82415edd33928745d9b0ac1b2eccbe6755d7ee7d
Crates: ente-core, ente-accounts, ente-collections, ente-photos,
ente-assets, ente-exif, ente-location, ente-vecdb.

Reproduce: scripts/vendor-ente.sh 82415edd33928745d9b0ac1b2eccbe6755d7ee7d
Extraction and patch validation run in staging; patch failure preserves the current tree.
Set ENTE_UPSTREAM_DIR to use a local checkout; otherwise a filtered,
shallow fetch is used if the revision is unavailable locally.

Local patches (all eight manifests): disable upstream lib test/doctest/bench,
integration-test and example targets, remove upstream dev-dependencies, and inline
upstream's workspace rustc lints (unsafe_code, unexpected_cfgs) per crate so the
root workspace lints stay first-party only.
vendor/ente/clippy.toml is upstream's rust/clippy.toml, for the same reason.
This excludes the embedded PostgreSQL Museum harness and keeps workspace
`cargo test`/`--all-targets` runs from compiling upstream-only test code.
Production patch: scripts/patches/ente-login-snapshot.patch adds an owned LoginFlow
snapshot with a zeroizing KEK copy, so retired auth work cannot mutate the live challenge.
Production patch: scripts/patches/ente-login-recovery.patch adds `LoginFlow` account-recovery
transitions (`has_auth_response`, `send_recovery_ott`, `recover_with_key`), mirroring
`web/packages/accounts/pages/recover.tsx:34-78`: the OTT leg sends exactly one login OTT and
the key leg decrypts the held response locally with no round-trip. It also wraps the joined
mnemonic buffer in `Zeroizing` in `auth/recovery.rs`, so the intermediate key copy wipes on
drop instead of lingering in freed heap memory.
Production patch: scripts/patches/ente-login-two-factor-recovery.patch adds
`LoginFlow` second-factor recovery states (`start_two_factor_recovery`,
`finish_two_factor_recovery`), mirroring `web/packages/accounts/pages/two-factor/recover.tsx:64-141`:
the start fetches the encrypted envelope for the active TOTP or passkey session, and the key
leg decrypts it locally, removes the factor, then unlocks with a held KEK or continues at the
password step.
Production patch: scripts/patches/ente-stream-random-access.patch adds
ente_core::crypto::random_access, the random-access secretstream primitive (HChaCha20 key
derivation, the MAC-derived nonce chain, per-chunk MAC/tag verification) used by
crates/ente-media's seekable reader; it adds workspace chacha20/poly1305 to ente-core and has no
ente-media dependency. Other production dependencies are unchanged.
Application tests exercise the reused APIs directly; run upstream tests in Ente.
Workspace-inherited versions are defined in the root Cargo.toml.
The upstream AGPL license and source license headers are preserved.
