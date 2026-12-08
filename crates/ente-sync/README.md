# Headless Ente engine (S1)

`Engine::start(Config::standard()?, waker)` starts one current-thread Tokio runtime
on `ente-sync`. It has two blocking workers for upstream Argon/SRP and decryption;
headless crates have no Rune dependency. The waker must schedule UI work and must
not block. Call `drain_events()` on the UI thread. `send()` is nonblocking and
reports a full/closed 32-command queue. Password and code commands take
`zeroize::Zeroizing<String>` and intentionally have no Debug implementation.

The shell owns the `Engine` (worker, profile lock, shutdown) and hands features an
`EngineHandle` from `engine.handle()`: a cloneable command/event side with `send`,
`drain_events` and `worker_generation`. Dropping a handle never stops the engine, so
one runtime's queue feeds auth and media in the same order. Start the engine off the
UI thread: creating it touches the profile directories and locks them.

## UI contract

Start at `AuthChanged` (startup resume). Send auth operations with
`Command::Auth { ticket: AuthTicket { generation: engine.worker_generation(), attempt },
deadline, command: AuthCommand::LoginStart { email } }`. Attempts are nonzero and
increase for every new request; deadlines are absolute Tokio instants and include
queue time. Password/code, resend, manual passkey polling and deep-link rechecks use
the same envelope. Results arrive as `AuthResult { ticket, outcome }`; successful
login then emits `AuthChanged(SignedIn)` and `SessionStorage`. `RetireAuth { ticket }`
fences a losing request before cancellation. See [the execution contract](../../docs/design/auth-execution.md)
for arbitration, bounds and the remaining recovery/logout work.

After signed in, send `Sync`; observe progress and `SyncDone(Counts)`, then use
`LoadTimeline { limit, offset }` (maximum 1000 rows per event). Hidden/archived
files and collections are excluded. Memberships deduplicate files across albums.
The replica owns migrations and commits each page with its cursor; interrupted
sync resumes from the last committed page. Trash envelopes and their cursor are
persisted separately; a trash browsing UI and decrypted trash metadata are deferred.

A committed diff stage publishes `FilesRemoved { generation, files }` before the next
stage starts, including when later work fails. `RemovedFiles::Ids` carries at most 65,536
sorted ids (512 KiB, ~1% of D6 active pixels); past that the stage reports
`RemovedFiles::Overflowed` and the gallery keeps its current tiles until a successful
timeline reload prunes them. Undrained same-generation removals coalesce by a bounded
merge, but only into the queue's tail: a queued `Timeline` page or `FilesRestored` is an
ordering fence. A removal delivered before a page that still contains the file would let
that page resurrect it, so the later removal is appended behind the page instead.

The engine also keeps, per gallery generation, the bounded set of ids it has reported
removed (same 65,536 cap; the set overflowing degrades to the `Overflowed` path above).
After each committed stage it checks which of those ids are visible again and publishes
`FilesRestored { generation, ids }` behind the same FIFO and bound rules. At most 32
undrained removal/restore notifications are kept (32 × 512 KiB of payload at the per-event
cap). Because alternating removals and restores cannot merge without changing their order,
an over-long run collapses to one explicit `Overflowed` notice at its oldest position: the
gallery keeps its tiles until the reload, and nothing is dropped silently.

Only one undrained `Timeline` answer is kept. A newer `LoadTimeline` supersedes an
undrained answer in place: the page slot stays at its original queue position and the
newest request's page is the one delivered, so repeated undrained timeline requests
cannot grow the protected set beyond one answer.

At most one undrained `SyncDone` is kept: a newer completion replaces the older queued
one and its `Counts` is the delivered outcome. `SyncDone` is success-only; failures arrive
as `Error { operation: Sync | SyncWorker }` and are never folded into it, so a later
success cannot mask an earlier error event (ordinary queue pressure can still evict an
old error). Both bounds keep the protected event set constant regardless of how many
undrained requests or completions a consumer leaves behind, so media admission reopens
as soon as the queue drains below its backlog threshold.

The removal ledger is reset as part of the sign-out transition, where the replica is
cleared: overflow from the old session can never suppress the next session's first
removals. A sync publishes `SyncDone` only after reading the store counts successfully;
if that read fails after stages committed, the ledger stays intact and a same-generation
retry still probes and reports the restores, while the gallery sees the sync error. A restore, or a
move whose destination album sorts after its source, therefore returns the tile without
waiting for the reload; a failed reload cannot leave it missing. The gallery keeps the
removed entries, bounded at 4096 metadata-only tombstones per generation, re-inserts
them in timeline order, and clears them on `SyncDone`, a completed reload, a generation
change or sign-out. Publication is synchronous and never waits for a consumer.

The generation is captured before entering the commit; retired gallery generations
ignore both notifications. No new async job, timer, deadline or terminal answer is
introduced: existing sync success/error/panic supervision and retire/logout/shutdown
cancellation continue to own the sync attempt. A committed page's notification is
published in the same task poll, before any subsequent await, so cancellation cannot
split them.

At most 256 thumbnails are pending at once; requests that do not fit are returned in one
`ThumbnailsOverloaded { generation, requests, overflowed, watermark }` event (never dropped silently;
undrained notices merge into unique requests capped at 256, and `overflowed` then means
"re-request everything still wanted"), so request them again as earlier ones arrive. `watermark`
is the highest attempt token the notice covers: attempts that a truncated notice does not name
only defer without consuming retry budget when their token falls within range (they may hold
healthy in-flight fetches), while a re-admission minted after the notice carries a larger token
and is left alone. Every admitted
request of the current generation that is still the current attempt when its job completes
ends in `ThumbnailReady` or `ThumbnailFailed { id, generation,
token, message }` (fetch/decrypt error, or the file is no longer visible), so the UI can mark that
tile and retry it. A superseded attempt, or one whose cancel the scheduler accepted, ends
silently instead: its completion is dropped without an event. If the cancel itself hit a
full command queue and was dropped, the orphaned job still answers — which is why consumers
must match both generation and token before applying an answer, so only the attempt the tile
still holds can ever take effect. Higher `priority` runs first. The gallery keeps one `generation` for stale-answer
rejection and passes it in `RequestThumbnails`/`CancelThumbnails`; it bumps the generation only on
`Clear`. Each request also carries a per-attempt token minted when its tile is (re)admitted, and
every answer echoes it — so a drop → re-admit at the same generation can never mistake the old
request's answer for the new one. A re-request that names a new token for an already-running tile
supersedes the orphan: the old job aborts and its late answer is dropped. `CancelThumbnails {
requests, generation }` aborts only the listed attempts (plus any stale-generation ones), so a
`Rest` or scroll reversal never restarts visible fetches. If the cancel command itself hits a full
queue and is dropped, the orphaned jobs still run, but their late answers carry the old token and
match no current attempt — and a re-admitted tile's new token supersedes the orphan at the
scheduler anyway — so only the dropped batch's bandwidth is wasted. Stale generations are
suppressed at `drain_events`, and aborts cancel stale network futures and discard queued stale
requests. Aborted jobs stay counted in the scheduler until their completion arrives, so at most
eight media tasks ever run. Eight media jobs run concurrently; CPU work is capped at two workers. Thumbnails are returned
as decrypted JPEG bytes, never decoded pixels. The UI owns decoding and image memory.
The 64-event queue applies media backpressure at 48 events; draining it resumes
queued work. Progress is coalesced and old control/error events may be replaced
if a consumer never drains them; answers to media requests (ready, failed, overloaded,
viewer) are never evicted, and overload notices merge into one.

Full-file downloads run on the leased viewer lane: one attempt-tagged `ViewerCommand::Fetch`
per effect, streaming upstream secretstream decryption to a private `{generation}-{attempt}-{file}.viewer`
staging file. Admission reserves one plaintext slot; delivery installs a live lease that keeps
the file alive until its decode has opened it. Deletion is queued once the last live lease
drops — a decode that opened the file holds its own clone until its worker exits — on
supersede, close or logout. A newer fetch retires the previous job; a late answer
from a retired fence stays silent. Staging files are swept at startup. Engine shutdown preserves
the session and thumbnails. `shutdown()` waits for teardown and should run outside
the UI render path; Drop signals shutdown without waiting.

## Files and credentials

| Location | Contents |
|---|---|
| OS keyring service `io.ente.rune` | Serialized session token, master/secret/recovery keys; account entry scoped by endpoint and data directory |
| `ProjectDirs::data_local_dir()/replica.sqlite3` | Decrypted timeline metadata; encrypted collection/file key envelopes, remote object keys and decryption headers; cursors; replica owner (endpoint + user id) |
| Data directory `session-<hex origin>.json` | **Only when the keyring is unavailable and `Config::plaintext_session_fallback` is on:** plaintext session, one file per endpoint |
| Data directory `signed-out-<hex origin>` | Empty; present only while a logout for that endpoint has not finished |
| Data and cache directory `engine.lock` | Empty; locked by the engine that owns this profile |
| Data directory `session-<hex origin>.generation` | Non-secret, per-endpoint counter of the newest session save, so the newest of keyring/fallback resumes without relying on the clock |
| `ProjectDirs::cache_dir()/owner-<hash>/{id}.jpg` | Decrypted thumbnails, same at-rest behavior as desktop OPFS. `<hash>` is BLAKE2b-128 of endpoint + user id |
| Owner directory `{generation}-{attempt}-{file}.viewer` | Transient full-size plaintext, one path per fetch; a live lease protects a delivered file until its decode opens it, and superseded/closed deliveries queue for deletion |
| `~/.config/ente-rune/env` | Local probe credentials only; never read by the library, logged, or committed |

On this Linux host the directories are `~/.local/share/ente-rune` and
`~/.cache/ente-rune`. Directories are 0700, fallback/thumbnail/staging files are 0600
on Unix at creation. Windows uses the user's Local AppData directory and inherited
user-profile ACLs. macOS uses Keychain; Windows uses Credential Manager; Linux uses
Secret Service via `keyring`'s synchronous backend (requires D-Bus development
libraries when compiling on Linux). Permission/corruption errors are reported, not
silently treated as a new account.

Every login reports `SessionStorage(Keyring | PlaintextFile | MemoryOnly)` after
`AuthChanged(SignedIn)`. Resume reports its loaded backend (`Keyring | PlaintextFile`)
in the same order. Without a
keyring the default is `MemoryOnly`: the session lasts until the engine stops, a sign-out
record keeps any older saved session for that endpoint from resuming, and the UI can ask
the user whether to restart the engine with `plaintext_session_fallback` on. This matches
Electron, which keeps the master key only in session storage when `safeStorage` fails
(web/packages/base/session-storage.ts `saveMasterKeyInSessionAndSafeStore`). With the
fallback off, an existing plaintext file is never read, only removed at logout. Windows
always has Credential Manager, so the plaintext fallback is in practice a Linux/macOS path
(Linux without a Secret Service provider) where 0600 applies; no Windows ACL is set for it.

Thumbnails have a configurable disk budget (default 512 MiB), trimmed oldest-first on
the blocking pool at resume, after each 8 MiB of completions, and on batch completion. Budget
overshoot is bounded by that interval plus in-flight requests. Responses over 4 MiB
are rejected. File IDs key the cache; thumbnails do not contain session keys.
Logout cancels downloads and waits for active full-file and thumbnail writes (a
thumbnail write that started before the wipe is dropped), writes a durable per-endpoint
`signed-out-<hex origin>` record in the data directory (file and directory fsynced) before
anything else, attempts server revocation, then clears
SQLite, the cache and the keys. `AuthChanged(SignedOut)` is emitted only once the
credentials, replica and cache are gone; if any of them cannot be removed the state is
`SignOutFailed`, the record stays, and sending `Logout` again retries. While the record exists no saved
session is resumed for that endpoint; the next start removes the credentials first,
then finishes the cleanup. The record is removed once cleanup is complete or a new login is saved.
It is kept when the OS keyring could not be opened, because a keyring credential then
cannot be confirmed gone. Cleanup errors remain visible to the UI. If the record itself
cannot be written, logout changes nothing (no revocation, no cleanup), reports
`SignOutFailed` and keeps the session so that sending `Logout` again revokes it. If the
cache directory cannot be created at start, `Engine::start` still removes an unfinished
logout's credentials (it needs only the locked data directory) before returning the error.

Renames are crash-durable on Unix (file and directory fsync). On Windows, Rust's
`std::fs::rename` is `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` without
`MOVEFILE_WRITE_THROUGH` (library/std/src/sys/fs/windows.rs, Rust 1.100.0), and the
directory cannot be fsynced, so durability across a power loss is best effort there; the
crates forbid `unsafe`, so no FFI is used to add write-through.
This is logical deletion, not a promise of forensic erasure on SSDs.

`data_dir` must not be `cache_dir` or inside it; login and logout delete the cache
directory, so startup rejects that layout. A new account's session is saved only
after the previous replica and cache are cleared. Saved sessions carry a save
generation (not a timestamp); the newest of the keyring entry and file fallback is
resumed. A record older than the newest issued generation is never resumed, whichever backend
holds it (a newer save may be in a keyring that is unreadable now, or in a fallback file
that is now disabled). The keyring entry is keyed by the canonical data directory, so every
spelling of one profile shares its entry, sign-out record and fallback file. A damaged record in one backend is logged (without its contents) and treated
as absent; it is an error only when neither backend holds a usable session.

There is no daemon/service or periodic idle timer to configure. One engine owns a
data directory and a cache directory: `Engine::start` takes an exclusive OS advisory
lock on `engine.lock` in each (std `File::try_lock`; released when the engine thread
ends or the process dies) and fails with `AlreadyRunning` while another engine, in
this or another process, holds either. Logout and account switches empty the cache
but keep its lock file. Each account's media lives in its own `owner-<hash>` subdirectory;
claiming a session deletes every other owner's directory and files from older layouts, so
profiles that share a cache directory one after another never serve each other's files.

Sync skips an item whose keys or metadata cannot be decrypted, commits the rest of
its page and reports the skipped ids once per sync as `Error { operation: Operation::Sync }`.
Skipped ids are recorded with the page and fail closed: the unread update may have hidden,
archived or deleted the item, so a skipped file (and every file reached only through a
skipped album) is left out of the timeline and is not served from the cache until a later
readable update for it or a full resync clears the record. The web client instead fails
the whole pull (see the ledger).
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
scripts/vendor-ente.sh 82415edd33928745d9b0ac1b2eccbe6755d7ee7d   # reproduce vendor/ente
scripts/test.sh && scripts/clippy.sh                               # CI's linux job runs both
cargo run -p ente-sync --example ente-sync-probe                   # real account, saved session
```

Tests use no network and no real keyring (mock credential). They cover the auth and
scheduler state machines (sync re-entrancy, token-keyed thumbnail supersede/cancel, one full
file at a time, sign-out ordering), the data-directory lock, unfinished logout,
skipped undecryptable items (and their fail-closed visibility), sign-out that cannot be
recorded, owner-scoped caches, memory-only sessions, per-endpoint fallback files, thumbnail
failure and overload events, atomic cursor rollback, memberships, visibility (including files hidden
mid-fetch), trash restore, session backends and generations, upstream envelope,
metadata and thumbnail crypto with corruption rejection, disk reuse, eviction and stale
cancellation. macOS Keychain and Windows Credential Manager are built in CI, not run.

The probe resumes the saved session; only when that fails does it log in, with
`ENTE_TEST_EMAIL`/`ENTE_TEST_PASSWORD` sourced from `~/.config/ente-rune/env`
(`set -a; . ~/.config/ente-rune/env; set +a`). It submits a password at most once,
stops on email OTP, TOTP or passkey, and never prints credentials. It syncs, decodes
20 thumbnails, restarts without login, checks the restarted engine serves the same
bytes from disk, then fetches and decodes one full file (deleted afterwards).
`ENTE_TEST_ENDPOINT` overrides the endpoint.

Real account, Linux, debug build, 2026-12-01 (resumed session; no login issued):

| Measure | Cold replica and cache | Warm |
|---|---|---|
| Resume | 93 ms | 34 ms |
| Sync (4 collections, 406 files, 0 trash) | 3520 ms | 2954 ms (incremental) |
| 20 thumbnails, bytes min/median/max | 11 442 / 43 502 / 95 821 (813 KB total) | same files |
| Thumbnail latency from request, min/median/max (8 concurrent) | 1201 / 2150 / 2671 ms | 8 / 25 / 38 ms (disk) |
| After restart, all 20 from disk, byte-identical | 52 ms | 41 ms |
| Full file, 1080×1350 image | 343 150 B, 2275 ms | 343 150 B, 2385 ms |

"Cold" deleted only the regenerable `replica.sqlite3`, which also wipes the thumbnail
cache on the next start. Latencies include network to Ente's production servers from
one home connection; they are single runs, not a benchmark.

Troubleshooting: `EMAIL_OTP_REQUIRED`/`TOTP_REQUIRED` need an interactive UI; never
retry or guess codes. A library with fewer than 20 visible photos stops before the
media stage. `cargo` waiting on the shared build lock is expected; do not start more
compilers.
