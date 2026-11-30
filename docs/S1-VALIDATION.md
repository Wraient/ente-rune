# S1 verification and integration notes — 2026-12-01

The headless implementation is ready for integration. **Real media acceptance is
blocked by the supplied account's empty library**, rather than reported as passed.
No photos were uploaded or account settings changed to manufacture a result.

| Check | Observed result |
|---|---|
| Real password/SRP login | Succeeded, 5073 ms; one login/password attempt total |
| Email OTP / TOTP | Neither was requested by this account; those branches have pure state tests only |
| First real sync | 0 collections, 0 files, 0 trash; 1451 ms |
| Final persisted-session probe | Resumed in 118 ms; sync 1113 ms, again 0/0/0 |
| Engine restart | Resumed without login; subsequent authenticated sync again 0/0/0 |
| 20 real thumbnails + one full image | Blocked: `need 20 visible photos for acceptance; found 0`; no media sizes/timings available |
| Offline tests | 3 store tests + 7 sync/auth/session/crypto/cache tests pass; no network and no real keyring in tests |
| Clippy | `cargo clippy -p ente-store -p ente-sync --all-targets -j 2 -- -D warnings` passes |
| Platforms | Linux exercised; macOS Keychain / Windows Credential Manager and cross-compilation untested |

The real probe intentionally exits nonzero while media acceptance is blocked.
After at least 20 visible photos are available, rerun the probe with the persisted
session; do not issue another login unnecessarily. It will decode all 20
thumbnails, restart, prove cache reuse, download/decode one full file and report
byte sizes/dimensions/timings. Password attempts are limited to one per invocation;
the operator must enforce the session-wide maximum of two.

State deliberately retained: session in OS keyring service `io.ente.rune`, scoped
by endpoint + data directory; empty replica at `~/.local/share/ente-rune/replica.sqlite3`;
empty private cache `~/.cache/ente-rune`. No `session.json` file fallback was used.
No logout was issued, so later slices can reuse the session. No credentials are
stored in this repository. Details and cleanup contract: `crates/ente-sync/README.md`.

## S0 merge reconciliation

Keep S0's app relocation and root package decisions. Merge S1's alphabetized
`[workspace.dependencies]`, upstream `edition = "2024"` inheritance and Argon2 dev
optimization into the root manifest. Add `vendor/ente/*` to workspace membership
alongside `apps/*`, `crates/*`, `features/*`. Regenerate Cargo.lock after reconciling
the root manifest. No UI/Rune files were edited by S1.

Vendor sources must be excluded from application file-length and style guardrails:
197 Rust source files match upstream git blobs byte-for-byte (revision recorded
in `vendor/ente/VENDOR.md`). All application Rust files are below 800 lines and
crate roots forbid unsafe code. Upstream test targets/dev-dependencies are
disabled in vendor manifests to exclude the embedded PostgreSQL Museum harness;
production code and dependencies are unchanged. This avoids accidentally enabling
SQLCipher/OpenSSL or Ente's CLI/ML build closure.

SQLite migrations are owned by `ente-store`, not the vendored photos DB. Keys
remain encrypted in replica envelopes; only OS session storage/fallback holds
master/session secrets. Metadata and cached thumbnails are plaintext inside
private directories, as agreed in PLAN D6. Trash envelopes are synced; a decrypted
trash browser and passkey completion are not implemented in this slice.
