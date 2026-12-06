# Upload pipeline

This is the headless upload design and slice-1 executable protocol. Upload is now in MVP scope
(owner/orchestrator assignment, 2026-12-06); the old P1 placement in PLAN is historical.
`ente-upload` may depend on headless/vendor crates, never Rune or `ente-ui`. It does not own a
runtime. Slice 2 runs effects on the existing background runtime through an injected command
boundary; this PR deliberately changes no sync, store, media, feature or app code.

## Reference and parity

The read-only Electron/web reference was inspected at **82415edd33928745d9b0ac1b2eccbe6755d7ee7d**.
Paths below are relative to that revision of `ente-io/ente`. This document distinguishes the
reference's behavior, our required behavior, and what this first slice actually implements.

| Concern | Electron reference | Native design |
|---|---|---|
| Queue | `web/apps/photos/src/services/upload-manager.ts:156,507-569`: four worker lanes; pop queued items and update per-file progress | Four admitted jobs; at most two CPU-heavy stages concurrently. The per-file `Queued` state persists while waiting. Scheduling prioritizes selected/retried jobs without starving the rest; admission is bounded, never drops selected files. |
| Source/read | `web/packages/gallery/services/upload/upload-service.ts:511-529,1071-1076`: identify media, skip zero-sized sources, 10 GiB ordinary/20 GiB internal account boundary | Stable, reopenable file/ZIP-entry handles; u64 lengths. No lower resource-induced size limit. Surface server/account policy errors distinctly. The primitive also defines a valid empty stream, even though selection skips zero-sized media. |
| Dedupe | `upload-service.ts:533-566,1001-1026`; `web/packages/base/crypto/libsodium.ts:307-329,19-22` | Unkeyed BLAKE2b **512-bit**, ORIGINAL (padded standard) Base64. Same **title + media type + hash** identity; hash alone is not sufficient. Same-collection match finishes without PUT; a different-collection match links the existing encrypted file into the destination collection. |
| Metadata | `upload-service.ts:841-938`; `web/packages/gallery/services/exif.ts:12-25,51-93,155-219` | Preserve EXIF/XMP capture time, timezone/subseconds, camera, oriented dimensions, GPS and video duration. Takeout JSON takes precedence for dates/location; merge embedded metadata and external sidecars as reference does. Integer microseconds and finite numeric dimensions/coordinates, never NaN. |
| Thumbnail | `web/packages/gallery/services/upload/thumbnail.ts:21-97,154-168` | Image adapter uses bounded display-resolution decode/converter (viewer design), JPEG thumbnail at the reference 720 px dimension, 100 KiB soft size target and quality 0.7 down to 0.5 (`thumbnail.ts:14-15,77-97`). Video adapter later uses `ente-video`; fallback static image carries `hasStaticThumbnail`. Thumbnail failure must not discard a decodable original. |
| Encrypt | `upload-service.ts:1141-1207,1236-1303`; `libsodium.ts:82-123,125-189` | New random file key per fresh encryption. File is 4 MiB secretstream messages; thumbnail and JSON metadata are separate one-message FINAL secretstreams under that key, each with a new header. Wrap file key with the collection key using the existing secretbox helper. Public magic metadata is encrypted too. |
| URLs/PUT | `web/packages/gallery/services/upload/remote.ts:21-49,74-95,134-141`; `upload-service.ts:1338-1377,1443-1625` | Separate file and thumbnail objects. Single PUT below five crypto chunks; multipart from five chunks, five chunks per part (20 MiB plaintext + 85 B). Part URLs, ETags, length and Content-MD5 match API contracts. Stream each replayable ciphertext range instead of collecting the whole file or part. |
| Finalize | `upload-service.ts:604-614,1627-1676` | Complete multipart first, then create remote file with object descriptors, encrypted key/nonce and encrypted metadata. Only confirmed creation/linking emits Finished and releases the durable job. |
| Retry/resume | `upload-service.ts:1425-1441`; `web/apps/photos/src/components/Upload.tsx:1085-1112`; `desktop/src/main/services/upload.ts:77-121,123-155` | Bounded per-request transient retry, explicit failed-file Retry, durable source/job resume. Electron remembers pending sources; it does not establish resumable secretstream state. Native may additionally reuse authenticated completed ciphertext and uploaded parts. |
| Cancel | `upload-manager.ts:649-653`; `upload-service.ts:531,569,576,595,602,1428-1438,1570` | Stop queued jobs immediately; signal active job cancellation and await worker exit. Cancellation is not rollback of an already committed file/link; reconcile ambiguous commit before reporting Cancelled. |
| Live photo | `upload-service.ts:320-355,810-838,1037-1068`; `web/packages/media/live-photo.ts:156-170` | Image/video pair in one collection and naming group. ZIP entries `image.<ext>`/`video.<ext>`; metadata hash `imageHash:videoHash`, not hash of ZIP. Stream ZIP generation. Reference declines pairing components >20 MiB because its encoder buffers; native should improve this without losing separate-file upload. |

The ordering is read → hash → dedupe → metadata → thumbnail → encrypt → URLs → PUT → finalize.
Electron extracts metadata while calculating its hash before dedupe. Our Read stage must identify
media/title and import context before dedupe; this preserves the same identity without doing
expensive thumbnail work for a duplicate. The metadata-stage name does not imply discarding
sidecar/filename information needed by dedupe. Dedupe uses the decrypted local file index, not a
new plaintext hash sent to a server search endpoint. Concurrent identical jobs must serialize their
final dedupe/commit check so both lanes cannot create the same duplicate.

## Ownership and integration seam

The executable enums and exhaustive `step` live in
[`crates/ente-upload/src/machine.rs`](../../crates/ente-upload/src/machine.rs). `step` performs no I/O,
starts no timers and stores no key, path, token, thumbnail or metadata payload. A runner owns each
job's artifact bundle and routes every completion by **job identity, attempt AND stage**. Attempt
numbers are local to a job; never dispatch a naked attempt across jobs.

An artifact bundle holds: source identity/size/mtime (including both live-photo components),
collection identity/key lease, dedupe hash, parsed metadata, bounded thumbnail, ciphertext spool
and its separate header, wrapped file key, URL/object descriptors, completed part ETags/checksums
and final server identity. Credentials, keys, signed URLs, local names, locations and hashes use
redacting zeroizing types. `Key`, `SecretString`, `SecretVec` and the existing blob/secretbox APIs
come from `vendor/ente/core`; do not introduce raw secret Strings in events or logs. The current
`DedupeHash` wraps `SecretString`; input buffers are zeroizing. Secrets are absent from machine
Debug/Clone payloads by construction. Existing upstream crypto-state internals retain their own
upstream lifecycle; this PR does not claim process-memory erasure after a crash.

For slice 2, provide an injected authenticated HTTP transport plus source/artifact operations.
The effect runner owns these; the crate must not reach into sync internals or create a second
Tokio runtime. Features eventually send commands and receive coalesced progress/results through
the existing sync boundary. Store/journal and image/video adapters are traits/seams until their
own slices can change the owning crates. A result is published only after the worker has stopped
using the bundle, so failure, cancellation, shutdown and panic cannot race artifact cleanup.

## Executable file machine

These are the actual slice-1 enum shapes (additional payload-free Failure/Progress enums are in code):

```rust
pub enum UploadState {
    Queued,
    Running { attempt: Attempt, stage: Stage, progress: StageProgress },
    Failed { attempt: Attempt, stage: Stage, reason: Failure },
    Cancelling { attempt: Attempt, stage: Stage },
    Complete(Outcome),
    Cancelled,
    Exhausted,
}
pub enum Stage {
    Read, Hash, Dedupe, Metadata, Thumbnail, Encrypt, UploadUrls, Put, Finalize,
    LinkExisting { file_id: i64 },
}
pub enum UploadEvent {
    Start,
    Succeeded { attempt: Attempt, stage: Stage },
    Duplicate { attempt: Attempt, found: Duplicate },
    Created { attempt: Attempt, file_id: i64 },
    Failed { attempt: Attempt, stage: Stage, reason: Failure },
    Progress { attempt: Attempt, stage: Stage, done: u64, total: u64 },
    Cancel,
    Stopped { attempt: Attempt },
    Retry,
}
pub enum UploadEffect {
    Run { attempt: Attempt, stage: Stage },
    Restart { previous: Attempt, attempt: Attempt, stage: Stage },
    Abort { attempt: Attempt, stage: Stage },
    Reconcile { attempt: Attempt, stage: Stage },
    Discard { attempt: Attempt },
    Progress { stage: Stage, done: u64, total: u64 },
    Finished(Outcome),
}
```

| State + event | Next state | Effect/contract |
|---|---|---|
| Queued + Start | Running(Read), attempt 1 | Run(Read); queue admission precedes Start |
| Running + matching Succeeded | Running(next stage) | Run(next); stage progress resets |
| Running(Dedupe) + Duplicate | Complete(AlreadyPresent) or Running(LinkExisting) | Skip encryption/PUT, or Run(LinkExisting) |
| Running(LinkExisting) + matching Succeeded | Complete(AddedToCollection) | Discard local bundle + Finished |
| Running(Finalize) + matching Created | Complete(Uploaded) | Discard + Finished; generic Succeeded cannot finish |
| Running + matching Failed | Failed | Worker is settled, not necessarily the remote commit; retain replay/reconciliation artifacts |
| Failed + Retry | Running(same stage, or Read for a changed/missing source), fresh attempt | Restart settles old artifacts first; no automatic retry loop |
| Running + Cancel | Cancelling | Abort current stage; do not delete an active worker's input |
| Queued / Failed(non-committing stage) + Cancel | Cancelled | No remote file/link commit is possible; discard failed bundle |
| Failed(Finalize/LinkExisting) + Cancel | Cancelling | Reconcile remote outcome; keep artifacts despite worker settlement |
| Cancelling(committing stage) + matching Failed | Failed | Reconciliation could not confirm outcome; retain artifacts for explicit Retry/Cancel |
| Cancelling + matching Stopped | Cancelled | Discard after cancellation/reconciliation is confirmed |
| Cancelling(Finalize/LinkExisting) + committed result | Complete | Report the actual remote commit, not a false cancellation |
| Running + matching increasing Progress | Running | Progress effect only for a valid, monotonic, same-total sample |
| Retry at exhausted attempt counter | Exhausted | Discard; never wrap to an old attempt |
| Old attempt, wrong stage, unhandled pair, any terminal event | Unchanged | No effects, no idle churn |

`Succeeded(Dedupe)` means no duplicate. `Succeeded(Put)` means all file/thumbnail PUTs AND multipart
completion succeeded. It does not mean bytes merely reached a socket. `Created` is accepted only
from Finalize; LinkExisting uses its matching Succeeded. Abort of either committing stage must
resolve an in-flight server result before Stopped; a confirmed commit sends Created/Succeeded
instead. A Failed committing worker does not certify non-commit. Cancel emits Reconcile and retains its
artifacts; confirmed remote success finishes the job, and Stopped certifies remote non-commit. A
reconciliation failure returns to Failed, retaining artifacts so Retry/Cancel can query again.
Other successes arriving while Cancelling do not advance the pipeline. The host sends exactly one
terminal answer for each abort/reconciliation operation: confirmed success, Failed if the outcome
remains unresolved, or Stopped only for confirmed non-commit. Late/stale payload owners are
dropped by the runner before its payload-free event is ignored.

Restart is deliberately a separate effect: an Encrypt restart discards any partial ciphertext and
uses a fresh key/header, never resumes an old push stream. A Put restart can replay retained exact
ciphertext ranges; Finalize/LinkExisting restart reconciles uncertainty first. A changed or missing source invalidates all
artifacts; Retry starts Read with a fresh attempt after the old job settles, rather than resuming
with a stale digest. Explicit Retry has no background timer. A later transport retry submachine
must ship executable enums, exhaustive transitions and its own tests in the runner slice.

## Streaming encryption and hash contract (implemented)

`encrypt(Read, Write, &Key, control)` delegates cryptography to
`vendor/ente/core/src/crypto/stream.rs:25-59`. The file wire body contains no header. Its 24-byte
header is returned separately for the remote descriptor. Messages contain up to 4,194,304
plaintext bytes plus 17 authentication/tag bytes. A one-byte lookahead determines FINAL without
emitting an extra empty chunk at exact multiples. Empty input emits one empty FINAL message.
The existing vendored `StreamingEncryptor` prepends its header, so it must **not** be used directly
as an upload body. The vendored file decryptor (`stream.rs:343-373`) consumes our output unchanged.

`dedupe_hash(Read)` reuses `crypto/hash.rs:33-75` with output length 64 and no key; the default 32 is
wrong for Photos uploads. It hashes the whole original stream, not a hash-of-chunk-hashes. Base64
uses `ente_core::b64::encode`, matching ORIGINAL. Fixtures pin empty input, `abc`, a tiny PNG and
a 4 MiB-crossing byte pattern against libsodium 1.0.22 `crypto_generichash` vectors (same primitive
and parameters as Electron). These are independent oracle vectors, not expected values calculated
by the Rust implementation under test. Input/output fragmentation and Interrupted reads are tested.

The synchronous primitive is for a background worker, never the UI thread. Its callback is checked
before reading, before writing each message and after the final write. Progress reports actual
completed ciphertext writes and the plaintext covered by those writes, without claiming remote success. An error,
cancellation or panic means the sink is uncommitted garbage: discard it and its header/key. A
callback cannot interrupt a blocked Read/Write; the source/transport owner supplies bounded I/O,
cancellation-aware adapters and deadlines. Sink flush/atomic publication is the runner's job. `EncryptedFile.hash` is the dedupe digest of
the plaintext actually encrypted; the runner must compare it before publishing the spool.
A writer is allowed to stream to an authenticated ciphertext spool or a network body, but replay
and Content-Length/MD5 requirements make the spool the baseline implementation.

## Resource bounds, large files and privacy

No original, archive or multipart body is collected in RAM. Hashing owns 64 KiB plus fixed hash
state. Encryption owns one 4 MiB zeroizing plaintext buffer, one <=4 MiB+17 ciphertext buffer and
one zeroizing lookahead byte: **8 MiB + 18 bytes**, plus allocator/crypto state and injected I/O
buffers. Lengths/progress are u64 with checked additions. This is independent of source length;
no hard input cap is imposed by the primitive.

Four active jobs are the Electron concurrency target. Phase admissions reserve bytes: two
concurrent hash/encrypt workers <=16 MiB + small state; four PUT lanes with 256 KiB replay buffers
<=1 MiB; four bounded thumbnails <=4 MiB encoded total. Metadata parsing gets a bounded structural
reader, not read-to-end. Image decoding/conversion uses the viewer/media budget separately and
one admitted thumbnail conversion at a time, with process isolation where applicable. **Do not
claim the entire pipeline fits 21 MiB**: codec/converter and transport overhead are additional and
must be measured with real fixtures before integration. A memory-pressure gate queues work; it
never rejects a supported original to save RAM.

Selection/journal enumeration is streamed: retain at most 64 job descriptors and bounded result
batches in memory, spill the remaining selection to an encrypted journal. Paths and keys are
sensitive; private directories need owner/no-symlink checks and 0700/0600 (or platform equivalents).
Only ciphertext spools persist, with source/job binding authenticated in the journal. File keys
are wrapped by the collection key; journal secrets require the unlocked session, never plaintext
keys alongside ciphertext. Quota the spool by bytes; pause and let the user free space/choose a
location when full, retaining the original selection. A crash leaves no derived plaintext files.
A lost session/keyring means resume must unlock again, not discard pending originals.

Multi-part size uses u64 checked ceiling arithmetic and validates server part limits. Keep one
crypto stream across part boundaries; each standard part is five consecutive encrypted messages.
The last part may be short. Compute Content-MD5 over **ciphertext** ranges, distinct from the
BLAKE2b plaintext dedupe hash; replay the same bytes on retries. If a service part-count limit is
reached, negotiate a larger chunk-aligned part size; do not silently truncate or refuse media just
because a fixed part vector was sized for smaller files. Signed URL lists/ETags must be bounded or
paged. Disk reservation and encoded byte counts are known before obtaining URLs.

## Retry, resume, cancellation and progress

The HTTP runner retries bounded transient network/5xx/429 responses with injected deadlines and
backoff; auth failure pauses for session recovery and quota waits for user action. No endless
retry, polling or idle timers. URL expiry refreshes descriptors without re-encryption. ETags and
MD5 identify retained multipart parts; complete the multipart upload only after all acknowledgements.
Keep a durable upload/session manifest before PUT. Lost finalize responses require collection-diff
reconciliation by source identity/hash/title/type and object descriptors before reissuing create.
Do not claim server idempotency without verifying the API; exactly-once creation is an integration
acceptance requirement, not a property established by this slice.

During Encrypt, the primitive hashes the bytes actually read again and returns `EncryptedFile.hash`;
for an ordinary file the runner compares it with the dedupe digest before
committing the ciphertext spool. Size/mtime alone cannot establish source stability; even a
same-size edit with a preserved mtime must become SourceChanged and discard derived artifacts.
For live photos, this returned digest describes the ZIP container, **not** the composite
`imageHash:videoHash` metadata identity. The slice-5 ZIP source must also rehash the actual image
and video entry streams while producing the ZIP and compare both with the original component
hashes. Never compare a container digest directly with the composite metadata hash.

This is extra source-stability protection beyond Electron: its separate hash pass at
`upload-service.ts:1001-1014` is not rechecked by encryption at `:1237-1303`. It is not a parity gap.
The vendored `Encryptor::push` allocates a ciphertext Vec per message; reducing that churn is a
later performance improvement, not a wire-format change.

On restart, authenticate journal and spool, validate ciphertext lengths and source identity, reuse
only exact complete artifacts, reconcile remote commit, and resume pending PUTs. Never persist or
reconstruct a partial secretstream key/nonce state from counters. If ciphertext is incomplete or
source changed, rehash/re-encrypt under fresh keys after retiring old work. Electron remembers
pending file paths/ZIP entries and filters missing sources (`desktop/.../upload.ts:77-101`); native
must show missing/replaced source diagnostics and allow selecting a replacement.

Cancel signals the worker and transport; bounded chunk reads check cancellation. Stop scheduling
queued jobs, await worker exit, discard local partial artifacts, best-effort abort multipart/orphan
objects using only supported server APIs. Unreferenced object cleanup is not assumed atomic with
cancellation. Logout closes admissions, cancels/settles work and drops key leases before clearing
the session. A remote file already created remains a successful upload; deletion is a separate user
action. Shutdown can preserve complete encrypted artifacts and encrypted pending-selection journal.

Progress is phase-tagged: bytes hashed, encrypted and acknowledged remotely are separate. Aggregate
progress is weighted by known source bytes and acknowledged ciphertext, coalesced at the runner
boundary; don't synthesize 100% until Created/link confirmation. The machine drops repeated,
regressive, wrong-total, wrong-stage and stale-attempt samples. Idle jobs produce no effects.

## Landing order (fresh branches from main, never stacked)

Every estimate is **counted non-test lines**; tests/docs/fixtures are additional. Integration is
only started after its prerequisite slice merges. Smaller splits remain available at capability
boundaries; no slice receives a size exception by default.

| Slice | Scope and acceptance | Estimate |
|---|---|---:|
| 1 — this PR | Per-file executable protocol, streaming file encryption, dedupe hash; existing decryptor round trips, independent hash vectors, stale/retry/cancel/progress tests and mutations. No HTTP or user flow. | <=800 |
| 2a | Injected background runner, artifact ownership, bounded admission, single-object URL/PUT/finalize + duplicate link; fake HTTP journeys including uncertain finalization/cancel/shutdown. | <=900 |
| 2b | Multipart runner, ciphertext Content-MD5, ETag/expiry/replay and bounded HTTP retry machine. Compare real API shapes with Electron; credential-free mock server first, authorized real fixture later. | <=900 |
| 3a | EXIF/sidecar/time/GPS/dimension parity via vendored `ente-exif` and bounded readers; source stability and duplicate-index adapter. No sync/store edits until their owners' slices are available. | <=800 |
| 3b | Bounded image thumbnail + conversion adapter, encryption of thumbnail/metadata/magic metadata and collection-key wrapping; real fixture decrypted by the reference. | <=900 |
| 4a | Encrypted durable pending-selection/artifact journal, crash recovery and private-directory/spool quota lifecycle. | <=900 |
| 4b | Four-lane scheduler and shutdown/logout seam; user progress/retry/cancel UI + named scenes split again if needed. Connect feature/app/sync only in this approved integration slice. | <=900 |
| 5a | Streaming live-photo ZIP pairing/container, per-component hashes, large component fixtures opened by Electron. | <=800 |
| 5b | `ente-video` thumbnail/metadata adapter and video upload journeys; independent capability after that crate lands. | <=700 |

The current ignored test stubs name the owning slices. Real HTTP, disk journal, EXIF/thumbnail,
ZIP/video and GUI journeys are explicitly not verified by this PR. A full upload is not yet
reachable. Later slices must add their state/transition code alongside any new submachine design;
the current per-file spec must stay executable and exhaustive rather than accumulating prose-only
states.
