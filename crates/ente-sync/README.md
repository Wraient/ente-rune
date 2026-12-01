# Headless Ente engine (S1)

`Engine::start(Config::standard()?, waker)` starts one current-thread Tokio runtime
on `ente-sync`. It has two blocking workers for upstream Argon/SRP and decryption;
headless crates have no Rune dependency. The waker must schedule UI work and must
not block. Call `drain_events()` on the UI thread. `send()` is nonblocking and
reports a full/closed 32-command queue. Password and code commands take
`zeroize::Zeroizing<String>` and intentionally have no Debug implementation.

## UI contract

Start at `AuthChanged`: signed out → `LoginStart` → password or email OTP →
optional TOTP → signed in. The pure `auth::step` state machine rejects unexpected
inputs. Passkey state includes its verification URL; `Passkey` emits
`Unsupported { url }`. Browser/passkey polling is deferred.

After signed in, send `Sync`; observe progress and `SyncDone(Counts)`, then use
`LoadTimeline { limit, offset }` (maximum 1000 rows per event). Hidden/archived
files and collections are excluded. Memberships deduplicate files across albums.
The replica owns migrations and commits each page with its cursor; interrupted
sync resumes from the last committed page. Trash envelopes and their cursor are
persisted separately; a trash browsing UI and decrypted trash metadata are deferred.

Request at most 256 thumbnails per command. Higher `priority` runs first. Increment
`generation` monotonically when the visible range changes, and use that generation
in `RequestThumbnails`/`CancelThumbnails`. Cancellation immediately suppresses stale
results (`drain_events` drops queued thumbnails from older generations), cancels stale network futures, and discards queued stale IDs. Eight media
jobs run concurrently; CPU work is capped at two workers. Thumbnails are returned
as decrypted JPEG bytes, never decoded pixels. The UI owns decoding and image memory.
The 64-event queue applies media backpressure at 48 events; draining it resumes
queued work. Progress is coalesced and old control/error events may be replaced
if a consumer never drains them.

Full-file downloads stream upstream secretstream decryption to a private staging
file, then emit `FullFileReady { id, path }`. Only one full download runs and only
the latest pending full-file request is kept. The UI must read/decode/copy that path
before requesting another full file; a later full download replaces the previous
file and retracts its event if still undrained, so a drained path always exists. Staging files are removed at startup and logout. Engine shutdown preserves
the session and thumbnails. `shutdown()` waits for teardown and should run outside
the UI render path; Drop signals shutdown without waiting.

## Files and credentials

| Location | Contents |
|---|---|
| OS keyring service `io.ente.rune` | Serialized session token, master/secret/recovery keys; account entry scoped by endpoint and data directory |
| `ProjectDirs::data_local_dir()/replica.sqlite3` | Decrypted timeline metadata; encrypted collection/file key envelopes, remote object keys and decryption headers; cursors; replica owner (endpoint + user id) |
| Data directory `session.json` | **Only when OS keyring storage is unavailable:** plaintext session fallback |
| Data directory `session.generation` | Non-secret counter of the newest session save, so the newest of keyring/fallback resumes without relying on the clock |
| `ProjectDirs::cache_dir()/{id}.jpg` | Decrypted thumbnails, same at-rest behavior as desktop OPFS |
| Cache directory `{id}.full[.part]` | Transient full-size plaintext; viewer owns consuming the emitted path |
| `~/.config/ente-rune/env` | Local probe credentials only; never read by the library, logged, or committed |

On this Linux host the directories are `~/.local/share/ente-rune` and
`~/.cache/ente-rune`. Directories are 0700, fallback/thumbnail/staging files are 0600
on Unix at creation. Windows uses the user's Local AppData directory and inherited
user-profile ACLs. macOS uses Keychain; Windows uses Credential Manager; Linux uses
Secret Service via `keyring`'s synchronous backend (requires D-Bus development
libraries when compiling on Linux). The file fallback is reported by
`SessionStorage { file_fallback: true }`; permission/corruption errors are reported,
not silently treated as a new account. An existing fallback can be loaded when
Secret Service later becomes available.

Thumbnails have a configurable disk budget (default 512 MiB), trimmed oldest-first
at startup, after each 8 MiB of completions, and on batch completion. Budget
overshoot is bounded by that interval plus in-flight requests. Responses over 4 MiB
are rejected. File IDs key the cache; thumbnails do not contain session keys.
Logout cancels downloads and waits for active full-file writes before clearing keys, SQLite, and cache,
and attempts server revocation. Cleanup errors remain visible to the UI. This is
logical deletion, not a promise of forensic erasure on SSDs.

`data_dir` must not be `cache_dir` or inside it; login and logout delete the cache
directory, so startup rejects that layout. A new account's session is saved only
after the previous replica and cache are cleared. Saved sessions carry a timestamp;
the newest of the keyring entry and file fallback is resumed.

There is no daemon/service or periodic idle timer to configure. Run one engine per
profile; simultaneous processes sharing one cache/data directory are unsupported.
Do not back up this regenerable replica/cache. Credential backups belong in the
user's encrypted recovery system, never a repository.

## Endpoints and upstream

Default `https://api.ente.io`; `Config.endpoint` overrides it for self-hosting/tests.
Production thumbnails use `https://thumbnails.ente.com/?fileID=...` with sensitive
`x-auth-token` headers, matching upstream web. Custom origins use authenticated
`/files/thumbnail/v3/{id}` → signed URL without credentials. Full downloads use
upstream `/files/download/v3/{id}` → signed URL + streaming decrypt. Old servers
without the v3 endpoints are unsupported. Transient thumbnail errors use upstream's
bounded interactive retry profile. No OpenSSL or SQLCipher dependency is enabled;
SQLite is bundled, HTTP uses rustls. The vendor manifest patches disable upstream
test harnesses; production Ente sources are unmodified.

## Rebuild and verification

```sh
scripts/vendor-ente.sh 82415edd33928745d9b0ac1b2eccbe6755d7ee7d
cargo test -p ente-store -p ente-sync -j 2
cargo clippy -p ente-store -p ente-sync --all-targets -j 2 -- -D warnings
set -a
. ~/.config/ente-rune/env
set +a
cargo run -p ente-sync --example ente-sync-probe -j 2
```

Vendoring requires git, tar, Bash and Python 3. Root `[workspace.dependencies]`
contains upstream-compatible inherited versions; update those deliberately if a
future Ente revision changes the dependency closure. Keep the shared target-dir;
never `cargo clean`. No test uses network or a real keyring. Tests cover state
transitions, atomic cursor rollback, memberships, visibility, trash restore,
private fallback roundtrip, upstream envelope/metadata/thumbnail crypto with
corruption rejection, disk image reuse, eviction and stale cancellation.

The probe submits a password only once per run, stops on email OTP/TOTP/passkey,
syncs, decodes 20 thumbnails, restarts without login, verifies disk reuse, then
fetches/decodes one full file. On a small/empty library it still proves restart and
resumed sync before failing the media requirement. Maximum two login attempts
per verification session; a rerun using the persisted session does not log in.
The probe leaves the session/cache for the next slice and removes its full-file
staging output. `ENTE_TEST_ENDPOINT` can override its endpoint.

Troubleshooting: an empty library needs at least 20 visible photos before the media
acceptance stage can run. `EMAIL_OTP_REQUIRED`/`TOTP_REQUIRED` needs an interactive
UI or explicit code handling; never retry/guess codes. Keyring unavailable triggers
the documented fallback; a corrupt session emits an error. Logout before switching
accounts or endpoints. `cargo` waiting on the shared build lock is expected: wait
for it, do not start more compilers. macOS/Windows backends are configured but were
not run on this Linux machine.
