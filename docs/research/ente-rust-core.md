# Ente Rust core reuse research (2026-11-30)

Question: how much of `ente/rust` can `ente-rune` reuse for a native desktop Photos client?
Read-only survey; nothing compiled. Paths below are absolute so they open in the T3 files viewer.

**Verdict:** reuse `ente-core` + `ente-accounts` + `ente-collections` + `ente-photos`
(decrypt/interpret/sync primitives) as git deps for the MVP data path. They are pure-Rust
crypto, rustls HTTP, tokio-async, tested against a local Museum, and already drive a shipping
app (the CLI). Port from TS only: thumbnail fetch, upload, album/share/trash mutations,
search/ML orchestration, watch folders. Own the SQLite schema (upstream rule). License the
app AGPL-3.0.

## 1. Per-crate table

| Crate | Purpose / reuse for us | Key public API (client-relevant) | Maturity | Runtime / HTTP / crypto / heavy deps |
|---|---|---|---|---|
| [core](/home/wraient/Projects/ente/rust/crates/core/src/lib.rs:1) | Primitives: crypto, b64, HTTP, `Session`. Take as-is. | [Session](/home/wraient/Projects/ente/rust/crates/core/src/session.rs:6) (`api`, `user_id`, `master_key`, `recovery_key`, `secret_key`); [Api get/post/put/delete + ping](/home/wraient/Projects/ente/rust/crates/core/src/http.rs:242) ([ping](/home/wraient/Projects/ente/rust/crates/core/src/http.rs:293)); [retry](/home/wraient/Projects/ente/rust/crates/core/src/http.rs) helpers; [crypto aead/argon/blob/hash/hpke/kdf/sealed/secretbox/stream](/home/wraient/Projects/ente/rust/crates/core/src/crypto/mod.rs:1) | 17 files w/ unit tests; `mockito` dev-dep; used by every crate | tokio `time` only ([core Cargo](/home/wraient/Projects/ente/rust/crates/core/Cargo.toml:33)); reqwest rustls-only, no native TLS ([core Cargo](/home/wraient/Projects/ente/rust/crates/core/Cargo.toml:18)); **pure-Rust crypto, zero libsodium-sys** ([core Cargo](/home/wraient/Projects/ente/rust/crates/core/Cargo.toml:6) — `chacha20poly1305`, `crypto_secretbox/secretstream`, `argon2`, `x25519-dalek`, `blake2b_simd`, `hpke`). Wire-compat comments prove parity: [secretbox](/home/wraient/Projects/ente/rust/crates/core/src/crypto/secretbox.rs:22), [blob secretstream](/home/wraient/Projects/ente/rust/crates/core/src/crypto/blob.rs:31), [stream](/home/wraient/Projects/ente/rust/crates/core/src/crypto/stream.rs:1), [sealed box](/home/wraient/Projects/ente/rust/crates/core/src/crypto/sealed.rs:42), [kdf](/home/wraient/Projects/ente/rust/crates/core/src/crypto/kdf.rs:17), [argon](/home/wraient/Projects/ente/rust/crates/core/src/crypto/argon.rs:86), [hash](/home/wraient/Projects/ente/rust/crates/core/src/crypto/hash.rs:1). No heavy deps. iOS-only `rustls-platform-verifier`. |
| [accounts](/home/wraient/Projects/ente/rust/crates/accounts/src/lib.rs:1) | Full login stack: SRP/email-OTP/TOTP-2FA/passkey-poll/recovery/change-password/sessions/logout. Take as-is. | [LoginFlow::start/prepare/submit_password/submit_code/resend_code/passkey_url/poll_passkey](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:37) ([37](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:37),[45](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:45),[66](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:66),[95](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:95),[117](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:117),[124](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:124),[141](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:141)); [unlock/unlock_with_password/recover_account/unlock_with_master_key](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:207) ([207](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:207),[214](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:214),[223](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:223),[253](/home/wraient/Projects/ente/rust/crates/accounts/src/login.rs:253)); [AccountsClient](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:85): [login_with_srp](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:164), [send_otp](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:260), [verify_email](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:297), [2FA setup/enable/disable/verify](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:417) ([417](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:417),[431](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:431),[442](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:442),[457](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:457)), [check_passkey_status](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:567), [get_session_validity](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:383), [logout](/home/wraient/Projects/ente/rust/crates/accounts/src/client.rs:387); [AuthenticatedAccount/AccountSecrets](/home/wraient/Projects/ente/rust/crates/accounts/src/types.rs:66) ([66](/home/wraient/Projects/ente/rust/crates/accounts/src/types.rs:66),[84](/home/wraient/Projects/ente/rust/crates/accounts/src/types.rs:84)); SRP G4096 client w/ Ente wire padding ([srp.rs](/home/wraient/Projects/ente/rust/crates/accounts/src/auth/srp.rs:33)); [bip39 recovery](/home/wraient/Projects/ente/rust/crates/accounts/Cargo.toml:9) | Unit tests (login/signup/lifecycle) + `museum` integration tests ([accounts.rs, family.rs, sessions.rs](/home/wraient/Projects/ente/rust/crates/accounts/tests)); drives shipping CLI login ([cli login](/home/wraient/Projects/ente/rust/apps/cli/src/login.rs:21)) | Async (tokio macros in dev); HTTP via core; crypto via core + `srp` crate ([accounts Cargo](/home/wraient/Projects/ente/rust/crates/accounts/Cargo.toml:17)); no heavy deps. |
| [collections](/home/wraient/Projects/ente/rust/crates/collections/src/lib.rs:1) | Collection/file sync cursors + key open. Take as-is. | [diff (`GET /collections/v2?sinceTime`))](/home/wraient/Projects/ente/rust/crates/collections/src/client.rs:15); [files_diff (`GET /collections/v2/diff`)+ FilePages pager](/home/wraient/Projects/ente/rust/crates/collections/src/client.rs:60) ([60](/home/wraient/Projects/ente/rust/crates/collections/src/client.rs:60),[108](/home/wraient/Projects/ente/rust/crates/collections/src/client.rs:108)); [trash_diff (`GET /trash/v2/diff`))](/home/wraient/Projects/ente/rust/crates/collections/src/client.rs:135); [open_collection_key](/home/wraient/Projects/ente/rust/crates/collections/src/lib.rs:16) (owned secretbox vs shared sealed-box); [Collection::open_key/open_name_bytes](/home/wraient/Projects/ente/rust/crates/collections/src/client.rs:204); [File::open_key](/home/wraient/Projects/ente/rust/crates/collections/src/client.rs:278); types keep unknown JSON in [extra](/home/wraient/Projects/ente/rust/crates/collections/src/client.rs:195) so server additions don't break us | Unit + `museum` test ([collections_museum_test.rs](/home/wraient/Projects/ente/rust/crates/collections/tests/collections_museum_test.rs)); used by CLI replica sync | Async; HTTP via core; no extra deps beyond core/serde. |
| [photos](/home/wraient/Projects/ente/rust/crates/photos/src/lib.rs:1) | Decrypt+interpret files/collections; local helpers (dedup, people, memories, ML stores). Take decrypt/interpret + metadata parsing; own the DB. | [files::download](/home/wraient/Projects/ente/rust/crates/photos/src/files.rs:88) (`GET /files/download/v3/{id}` → signed URL → streaming `DecryptingWriter`); [files::decrypt](/home/wraient/Projects/ente/rust/crates/photos/src/files.rs:139) + [interpret](/home/wraient/Projects/ente/rust/crates/photos/src/files.rs:162) (kind/caption/location/size); [collections::decrypt/interpret](/home/wraient/Projects/ente/rust/crates/photos/src/collections.rs:68) ([68](/home/wraient/Projects/ente/rust/crates/photos/src/collections.rs:68),[95](/home/wraient/Projects/ente/rust/crates/photos/src/collections.rs:95)); [db::Database](/home/wraient/Projects/ente/rust/crates/photos/src/db.rs:153) thin rusqlite wrapper (native only) | Largest test surface: 74 files w/ unit tests + museum tests ([dedup/ people/ metadata/ motion-photos](/home/wraient/Projects/ente/rust/crates/photos/tests)); used by CLI (list/view/download/people/places) | Non-wasm gates pull [rusqlite (plain bundled sqlite, no SQLCipher) + ente-location/vecdb/flate2/futures-util](/home/wraient/Projects/ente/rust/crates/photos/Cargo.toml:17). No tokio in `[dependencies]` — callers drive async. |
| [photos-export](/home/wraient/Projects/ente/rust/crates/photos-export/src/lib.rs:1) | Continuous-export engine (CLI `export` cmd). Reuse behind our own `Source`. | [Source trait](/home/wraient/Projects/ente/rust/crates/photos-export/src/source.rs:20) (`refresh_catalog/catalog_page/refresh_album/file_page/favorite_page/file`); [Options](/home/wraient/Projects/ente/rust/crates/photos-export/src/lib.rs:41) (albums/exclude/hardlinks/jobs); adopt/legacy/reconcile/snapshot; [CLI ReplicaSource impl](/home/wraient/Projects/ente/rust/apps/cli/src/photos/export/source.rs:52) is the template | 4 unit-test files; ships in CLI export incl. Go/Desktop legacy adoption ([fixtures](/home/wraient/Projects/ente/rust/apps/cli/tests/fixtures/export-adoption)) | Needs tokio rt (`macros, rt-multi-thread, sync, time`); rusqlite plain bundled. `publish = false` but importable via git. |
| [image](/home/wraient/Projects/ente/rust/crates/image/src/lib.rs:1) | Decode/resize/compress incl. HEIC/JXL; thumbnail pipeline + memory budgets. Reuse for grid thumbs/full-size. | [decode.rs](/home/wraient/Projects/ente/rust/crates/image/src/decode.rs), [resample.rs](/home/wraient/Projects/ente/rust/crates/image/src/resample.rs), [image_compression.rs](/home/wraient/Projects/ente/rust/crates/image/src/image_compression.rs), [color_management.rs](/home/wraient/Projects/ente/rust/crates/image/src/color_management.rs), [memory_budget.rs](/home/wraient/Projects/ente/rust/crates/image/src/memory_budget.rs) | 11 unit-test files | **Two git-pinned native deps:** [heic-decoder + zune-jpeg pins](/home/wraient/Projects/ente/rust/crates/image/Cargo.toml:6) ([6](/home/wraient/Projects/ente/rust/crates/image/Cargo.toml:6),[19](/home/wraient/Projects/ente/rust/crates/image/Cargo.toml:19)); `jxl`, `moxcms`, `rayon`, `image 0.25.10` (matches Rune lock). |
| [exif](/home/wraient/Projects/ente/rust/crates/exif/src/lib.rs:1) | Pure metadata parsing (JPEG/TIFF/HEIC/XMP/ISOBMFF/GIF/WebP/JXL…). Reuse for upload prep. | Per-format modules ([jpeg.rs, tiff.rs, xmp.rs, isobmff.rs, motion.rs…](/home/wraient/Projects/ente/rust/crates/exif/src)) | Unit tests under `src/` + `tests/`; zero non-dev deps beyond `quick-xml/serde_json/miniz/brotli` — lightest crate | Sync, no tokio/HTTP. |
| [ml](/home/wraient/Projects/ente/rust/crates/ml/src/lib.rs:1) | Face detect/embed/align, CLIP, OCR, indexing orchestration, vecdb glue. Reuse for faces/search parity (later). | [face/](/home/wraient/Projects/ente/rust/crates/ml/src/face) ([detect](/home/wraient/Projects/ente/rust/crates/ml/src/face/detect.rs),[embed](/home/wraient/Projects/ente/rust/crates/ml/src/face/embed.rs),[align](/home/wraient/Projects/ente/rust/crates/ml/src/face/align.rs)), [clip/](/home/wraient/Projects/ente/rust/crates/ml/src/clip), [ocr/](/home/wraient/Projects/ente/rust/crates/ml/src/ocr), [indexing.rs](/home/wraient/Projects/ente/rust/crates/ml/src/indexing.rs), [models.rs](/home/wraient/Projects/ente/rust/crates/ml/src/models.rs), [vector_db.rs](/home/wraient/Projects/ente/rust/crates/ml/src/vector_db.rs) | 43 unit-test files + [ml_indexing](/home/wraient/Projects/ente/rust/crates/ml/tests) (needs `--features ml-assets` downloads); powers napi + mobile bindings | **Heavy:** [ort `=2.0.0-rc.15` per-OS (CoreML/WGPU/XNNPACK)](/home/wraient/Projects/ente/rust/crates/ml/Cargo.toml:29); optional `usearch`; `nalgebra/imageproc/half`. Defer to parity phase. |
| [live-photo](/home/wraient/Projects/ente/rust/crates/live-photo/src/lib.rs:1) | Apple/Expo motion-photo extract/repack (zip). Reuse for upload + viewer. | Single-file API over `zip` | 1 unit test; used by photos-export | Tiny, sync. |
| [legacy](/home/wraient/Projects/ente/rust/crates/legacy/src/lib.rs:1) | Old share/kit recovery flows. Probably skip. | [kit models/recovery/shares](/home/wraient/Projects/ente/rust/crates/legacy/src/kit) | museum tests ([legacy.rs](/home/wraient/Projects/ente/rust/crates/legacy/tests/legacy.rs)) | Light. |
| [locker](/home/wraient/Projects/ente/rust/crates/locker/src/lib.rs:1) / [contacts](/home/wraient/Projects/ente/rust/crates/contacts/src/lib.rs:1) / [auth](/home/wraient/Projects/ente/rust/crates/auth/src/lib.rs:1) / [cast](/home/wraient/Projects/ente/rust/crates/cast/src/lib.rs:1) / [space](/home/wraient/Projects/ente/rust/crates/space/src/lib.rs:1) / [paste](/home/wraient/Projects/ente/rust/crates/paste/src/lib.rs:1) / [ensu-crypto](/home/wraient/Projects/ente/rust/crates/ensu-crypto/src/lib.rs:1) / [location](/home/wraient/Projects/ente/rust/crates/location/src/lib.rs:1) / [vecdb](/home/wraient/Projects/ente/rust/crates/vecdb/src/lib.rs:1) / [assets](/home/wraient/Projects/ente/rust/crates/assets/src/lib.rs:1) / [photobook](/home/wraient/Projects/ente/rust/crates/photobook/src/lib.rs:1) | Other Ente products (Locker, Contacts, Auth/2FA-app, Cast, Space, Paste, Ensu, geocoding, vector DB, model-asset downloader, photobooks). **Not needed for Photos MVP.** `assets` becomes relevant in the ML phase (model downloads); `location` is already pulled by `photos` for places. | — | Vary; space/cast/contacts/locker have museum tests | `assets` needs tokio; rest light. |

Upstream policy (binds our design): ["Session is the shared authenticated context… The consuming
platform owns its databases and schemas… Use ente_core::crypto"](file:///home/wraient/Projects/ente/rust/AGENTS.md),
and ["All code must be tested end to end" via test-support Museum + CLI
exposure](file:///home/wraient/Projects/ente/rust/AGENTS.md).

## 2. What the CLI already does end-to-end / what napi exposes

**`apps/cli` (`ente-cli`, [Cargo](/home/wraient/Projects/ente/rust/apps/cli/Cargo.toml:1)) is the proof that the MVP
data path works in Rust.** Flow: [login](/home/wraient/Projects/ente/rust/apps/cli/src/login.rs:21) (LoginFlow +
vault/keyring persist) → [api::session()](/home/wraient/Projects/ente/rust/apps/cli/src/api.rs:88) builds `Session`
from stored keys → [photos run()](/home/wraient/Projects/ente/rust/apps/cli/src/photos/mod.rs:28):
[Replica::sync_collections](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:221) (`diff` cursor loop)
→ [sync_files / sync_album_files](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:300)
([300](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:300),[311](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:311))
with [retry_failed_albums](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:260), decrypt-on-receipt
([Record::receive](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:50)), cursors
([collections_cursor/files_synced_to](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:492)
([492](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:492),[502](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:502))
→ list/view ([album()](/home/wraient/Projects/ente/rust/apps/cli/src/photos/mod.rs:92),
[file()](/home/wraient/Projects/ente/rust/apps/cli/src/photos/mod.rs:187)) and
[full-file download](/home/wraient/Projects/ente/rust/apps/cli/src/photos/mod.rs:288) (temp-file +
`persist_noclobber`). It also covers [export](/home/wraient/Projects/ente/rust/apps/cli/src/photos/export),
[people](/home/wraient/Projects/ente/rust/apps/cli/src/photos/people.rs:1),
[places](/home/wraient/Projects/ente/rust/apps/cli/src/photos/places.rs:1),
[duplicates](/home/wraient/Projects/ente/rust/apps/cli/src/photos/duplicates.rs:1),
[authenticator/locker/paste/family/admin commands](/home/wraient/Projects/ente/rust/apps/cli/src/main.rs:1),
[logout (401-tolerant)](/home/wraient/Projects/ente/rust/apps/cli/src/api.rs:74), and a raw
[authenticated API escape hatch](/home/wraient/Projects/ente/rust/apps/cli/src/api.rs:97).
Secrets live in the OS keyring ([`io.ente.cli` entries](/home/wraient/Projects/ente/rust/apps/cli/src/vault.rs:91),
[load path](/home/wraient/Projects/ente/rust/apps/cli/src/vault.rs:167)) with per-account [DbKey](/home/wraient/Projects/ente/rust/apps/cli/src/vault.rs:68);
local DBs are SQLCipher ([bundled-sqlcipher](/home/wraient/Projects/ente/rust/apps/cli/Cargo.toml:33),
[Windows vendored-openssl](/home/wraient/Projects/ente/rust/apps/cli/Cargo.toml:44)).
Copy the **patterns** (replica cursors, keyring vault, 401-tolerant logout), not the schema —
the CLI schema ([photos_sync/photos_collections/photos_files](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:20))
is a CLI commitment; we own ours.

**`bindings/napi/photos` (what Electron uses) is ML-only — the desktop data path is still TypeScript.**
Exposes [init_ort](/home/wraient/Projects/ente/rust/bindings/napi/photos/src/lib.rs:12),
[AssetStore model download](/home/wraient/Projects/ente/rust/bindings/napi/photos/src/lib.rs:62)
([indexing_model_paths](/home/wraient/Projects/ente/rust/bindings/napi/photos/src/lib.rs:81)),
[analyze_image](/home/wraient/Projects/ente/rust/bindings/napi/photos/src/lib.rs:218),
[run_clip_text/tokenize](/home/wraient/Projects/ente/rust/bindings/napi/photos/src/lib.rs:268)
([268](/home/wraient/Projects/ente/rust/bindings/napi/photos/src/lib.rs:268),[279](/home/wraient/Projects/ente/rust/bindings/napi/photos/src/lib.rs:279)).
No login/sync/download/upload binding exists. Sibling evidence: `bindings/frb/photos` exposes
mobile ML/offline only ([cast/dedup/image-processing/usearch/vecdb/memories APIs](/home/wraient/Projects/ente/rust/bindings/frb/photos/src/api));
`bindings/wasm/photos` is a [one-file stub](/home/wraient/Projects/ente/rust/bindings/wasm/photos/src/lib.rs).
So ente-rune would be the **first client to drive sync through Rust** — expect to contribute
small upstreamable gaps (e.g. thumbnail fetch) back.

## 3. Dependency strategy: git dep vs vendor; Rune conflicts

- **Git dep works, vendor not required.** Depending needs `package =` selection because the repo
root is a workspace ([workspace members](/home/wraient/Projects/ente/rust/Cargo.toml:1)):
`ente-photos = { git = "https://github.com/ente-io/ente", rev = "<pin>", package = "ente-photos" }`.
Workspace-inherited `edition`/`dependencies`/`lints` resolve inside the fetched workspace, so they
are not a blocker. Pin `rev`, not branch. Caveats: (a) root `[patch.crates-io]`
([tauri updater git patch](/home/wraient/Projects/ente/rust/Cargo.toml:66)) is ignored for
non-root consumers — harmless unless we adopt Tauri; (b) whole-workspace fetch is heavier and
follows upstream breakage — vendor (or fork-pin) only if we need patches, offline builds, or
faster CI. MVP: git `rev` pins on `ente-core/ente-accounts/ente-collections/ente-photos`
(+ `ente-image`, `ente-exif`, `ente-live-photo` as needed).
- **Rune conflicts: none blocking.** Rune's lockfile already has `tokio 1.54.1` (transitive) vs
Ente `1.53.1` — semver-compatible, unifies. `image 0.25.10` matches Ente exactly. Rune declares
**no** `reqwest`/`rusqlite` (0 hits in
[lockfile](/home/wraient/Projects/rune/Cargo.lock) and none in
[workspace deps](/home/wraient/Projects/rune/Cargo.toml)), so Ente pulls fresh trees:
reqwest/rustls (pure Rust, fine on Win/macOS), rusqlite-bundled (needs a C toolchain — already
required by Rune's stack), keyring (platform backends; reuse CLI's
[feature set](/home/wraient/Projects/ente/rust/apps/cli/Cargo.toml:30) incl. `crypto-rust`).
**Do not** depend on `ente-cli` (drags SQLCipher/openssl-src + clap/dialoguer). **Do not** pull
`ente-ml`/ort for the MVP (pinned `=2.0.0-rc.15`, per-OS ONNX backends, model downloads).
- **Async bridge needed (both directions verified).** Ente product calls are `async` on tokio
(e.g. [diff](/home/wraient/Projects/ente/rust/crates/collections/src/client.rs:15),
[download](/home/wraient/Projects/ente/rust/crates/photos/src/files.rs:88); core needs tokio `time`,
photos-export a full `rt-multi-thread` runtime). Rune's root declares no tokio runtime
(async-io/executor/futures-lite/pollster culture) — so host a private
`tokio::runtime::Runtime` on a background thread and bridge to the UI over channels; keep all
`Session` use on that thread. rusqlite is sync — fine on either side with a mutex (`photos::db`
already wraps it).
- Toolchain: Ente uses edition 2024 workspace-wide; Rune pins via
[rust-toolchain.toml](/home/wraient/Projects/rune/rust-toolchain.toml) — align channels.

## 4. Gaps

### MVP (login → grid → full-size → logout)

| # | Gap | Port from (TS today) | Notes |
|---|---|---|---|
| M1 | **Thumbnail fetch+decrypt has no Rust API.** Only full-file [download](/home/wraient/Projects/ente/rust/crates/photos/src/files.rs:88) exists. | [fetchFile (`/files/thumbnail/v3/{id}`, legacy `/files/preview/{id}`)](/home/wraient/Projects/ente/web/packages/base/file-download.ts:39); [decrypt + IndexedDB `thumbs` cache](/home/wraient/Projects/ente/web/packages/gallery/services/download-core.ts:158) ([158](/home/wraient/Projects/ente/web/packages/gallery/services/download-core.ts:158),[174](/home/wraient/Projects/ente/web/packages/gallery/services/download-core.ts:174)) | Thumbnail attrs ride on the file record (unknown fields preserved in [extra](/home/wraient/Projects/ente/rust/crates/collections/src/client.rs:195)); decrypt mirrors full-file secretstream with the file key. Candidate first upstream contribution. Grid perf then via [ente-image](/home/wraient/Projects/ente/rust/crates/image/src/lib.rs:1) resample + memory budget. |
| M2 | **No Rust session/key persistence** (only protocol). | CLI [vault+keyring](/home/wraient/Projects/ente/rust/apps/cli/src/vault.rs:23) ([entry](/home/wraient/Projects/ente/rust/apps/cli/src/vault.rs:91)); web [accounts-db](/home/wraient/Projects/ente/web/packages/accounts/services/accounts-db.ts)/[session](/home/wraient/Projects/ente/web/packages/accounts/services/session.ts); desktop [safe-storage](/home/wraient/Projects/ente/desktop/src/main/stores/safe-storage.ts) | Reuse `keyring` crate pattern; own schema. Covers login-persist + logout-wipe. |
| M3 | **No Rust replica/store.** CLI owns its SQLCipher schema; product crates intentionally stateless. | CLI [replica](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:1) (cursors/decrypt-on-receipt); web [files-db](/home/wraient/Projects/ente/web/packages/gallery/services/files-db.ts) | Implement our own sqlite store reusing `diff/files_diff/trash_diff` + `decrypt/interpret`; keep `input_hash`-style skip ([receive](/home/wraient/Projects/ente/rust/apps/cli/src/photos/replica.rs:50)). |
| M4 | Video/live-photo playback pipeline (decrypt → playable). Rust has bytes only. | [video.ts](/home/wraient/Projects/ente/web/packages/gallery/services/video.ts), [live-photo handling](/home/wraient/Projects/ente/web/packages/media/file-type.ts), [ffmpeg workers](/home/wraient/Projects/ente/desktop/src/main/services/ffmpeg.ts) | Rune media stack handles render; we supply decrypted bytes + [live-photo](/home/wraient/Projects/ente/rust/crates/live-photo/src/lib.rs:1) extract. |

### Parity

| Area | Rust today | Port from (TS today) |
|---|---|---|
| Upload | **Missing.** Only the test helper shows the protocol: [upload-url → PUT bytes → POST /files](/home/wraient/Projects/ente/rust/crates/test-support/src/photos_fixture.rs:45) ([45](/home/wraient/Projects/ente/rust/crates/test-support/src/photos_fixture.rs:45),[78](/home/wraient/Projects/ente/rust/crates/test-support/src/photos_fixture.rs:78)) | [upload/remote.ts](/home/wraient/Projects/ente/web/packages/gallery/services/upload/remote.ts) (321 lines), [thumbnail.ts](/home/wraient/Projects/ente/web/packages/gallery/services/upload/thumbnail.ts) (client thumb gen), [upload-service](/home/wraient/Projects/ente/web/packages/gallery/services/upload/upload-service.ts), [metadata-json/date/md5](/home/wraient/Projects/ente/web/packages/gallery/services/upload); [ente-exif](/home/wraient/Projects/ente/rust/crates/exif/src/lib.rs:1) + [ente-image](/home/wraient/Projects/ente/rust/crates/image/src/lib.rs:1) cover prep crypto-side |
| Albums (create/rename/delete/visibility) | Read/decrypt only ([collections](/home/wraient/Projects/ente/rust/crates/photos/src/collections.rs:1)) | [new/photos/services/collection.ts](/home/wraient/Projects/ente/web/packages/new/photos/services/collection.ts), [collection-summary](/home/wraient/Projects/ente/web/packages/new/photos/services/collection-summary.ts) |
| Sharing / public links | Nothing in Rust (legacy kit is old flows) | [gallery share.ts](/home/wraient/Projects/ente/web/packages/gallery/services/share.ts), [join-album](/home/wraient/Projects/ente/web/apps/photos/src/services/join-album.ts), [media public-albums](/home/wraient/Projects/ente/web/packages/media/public-albums.ts) |
| Trash ops (restore/delete/empty) | Read (`trash_diff`) only | [new/photos/services/trash.ts](/home/wraient/Projects/ente/web/packages/new/photos/services/trash.ts), [exportTrashDirectoryName](/home/wraient/Projects/ente/web/packages/gallery/export-dirs.ts) |
| Search (text/filters/location) | `discover/text_embeddings` + vecdb exist; no query UX layer | [new/photos/services/search](/home/wraient/Projects/ente/web/packages/new/photos/services/search), [search-categories](/home/wraient/Projects/ente/web/apps/photos/src/services/search/search-categories.ts), [places](/home/wraient/Projects/ente/web/apps/photos/src/services/places.ts) |
| ML / faces / OCR / CLIP | Full engines in [ente-ml](/home/wraient/Projects/ente/rust/crates/ml/src/lib.rs:1); orchestration is TS | [new/photos/services/ml](/home/wraient/Projects/ente/web/packages/new/photos/services/ml) ([index](/home/wraient/Projects/ente/web/packages/new/photos/services/ml/index.ts),[cluster](/home/wraient/Projects/ente/web/packages/new/photos/services/ml/cluster.ts),[people](/home/wraient/Projects/ente/web/packages/new/photos/services/ml/people.ts),[db](/home/wraient/Projects/ente/web/packages/new/photos/services/ml/db.ts)); desktop [ml-native](/home/wraient/Projects/ente/desktop/src/main/services/ml-native.ts) + napi binding above |
| Export (user-facing continuous) | Engine ready ([photos-export](/home/wraient/Projects/ente/rust/crates/photos-export/src/lib.rs:1)); needs our `Source` | [CLI ReplicaSource template](/home/wraient/Projects/ente/rust/apps/cli/src/photos/export/source.rs:52); desktop/TS behavior in [photos export.ts](/home/wraient/Projects/ente/web/apps/photos/src/services/export.ts) |
| Watch folders | Nothing in Rust | Desktop [watch.ts](/home/wraient/Projects/ente/desktop/src/main/services/watch.ts) + [watch store](/home/wraient/Projects/ente/desktop/src/main/stores/watch.ts) + [upload.ts](/home/wraient/Projects/ente/desktop/src/main/services/upload.ts), app [watch.ts](/home/wraient/Projects/ente/web/apps/photos/src/services/watch.ts) |
| Dedup / large-files / usage / family / cast | CLI has [duplicates](/home/wraient/Projects/ente/rust/apps/cli/src/photos/duplicates.rs:1)/people/places; [dedup algo](/home/wraient/Projects/ente/rust/crates/photos/src/dedup.rs:1) + [cast](/home/wraient/Projects/ente/rust/crates/cast/src/lib.rs:1) in Rust | [dedup](/home/wraient/Projects/ente/web/apps/photos/src/services/dedup.ts), [large-files](/home/wraient/Projects/ente/web/apps/photos/src/services/large-files.ts), [upload-manager](/home/wraient/Projects/ente/web/apps/photos/src/services/upload-manager.ts), [save](/home/wraient/Projects/ente/web/apps/photos/src/services/save.ts) |

## 5. License

- Repo root is **[AGPL-3.0](file:///home/wraient/Projects/ente/LICENSE)**; no Rust crate sets its own
`license` field (verified: no `^license` in any `crates/*/Cargo.toml` or the CLI manifest), so the
crates inherit the repo license. Depending on them (even via git dep) makes ente-rune a derivative
work: **ship ente-rune as AGPL-3.0, publish full source** (satisfies the network-use source-offer
duty for a desktop client too). Pure-Rust crypto keeps this clean — no GPL-incompatible static
native libs in the MVP path (SQLCipher/OpenSSL stay out by not depending on `ente-cli`;
`bundled` sqlite in product crates is SQLite-public-domain/blessing-licensed).
- Upstream-friendly posture: contribute generic gaps (thumbnail fetch, upload client) back to
`ente/rust` per its [shared-code rule](file:///home/wraient/Projects/ente/rust/AGENTS.md); keeps our
fork-drift near zero.

