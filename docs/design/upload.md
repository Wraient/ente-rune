# Upload pipeline

This is the headless upload design. Slice 1 (per-file protocol, streaming encryption and dedupe
hash) landed in #114; slice 2 (this PR) adds the effect runner over injected seams. Upload is in MVP
scope (owner/orchestrator assignment, 2026-12-06); the old P1 placement in PLAN is historical.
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

### Slice 2 implementation status

The executable runner lives in
[`crates/ente-upload/src/runner.rs`](../../crates/ente-upload/src/runner.rs); its blocking stage
work is in [`runner/stage.rs`](../../crates/ente-upload/src/runner/stage.rs) and the injected
seams are in [`runner/seams.rs`](../../crates/ente-upload/src/runner/seams.rs).

- **Command boundary.** The host calls `Runner::handle` with `Input::Command` (start, retry, cancel,
  shutdown), `Input::Progress` or `Input::Answer`. Blocking work is a `Work` handed to the host's
  `Spawn`; the host runs `Work::run` on its existing blocking pool and the `AnswerSink` routes the
  one answer and wake back. No runtime, thread or timer is created here.
- **Artifact ownership.** Each job's `Bundle` moves into the one in-flight `Work` and comes back in
  its `Answer`. `Discard` cleanup and terminal publication happen only after that return; a caught
  panic returns the bundle the same way and becomes `Failure::Panic`. A stale answer can only discard
  its own spool generation. Plaintext metadata/thumbnail are dropped after Encrypt and the thumbnail
  ciphertext after its PUT; a retained failed bundle keeps at most one encrypted metadata blob, so
  retained bundle bytes are bounded by `MAX_JOBS * MAX_METADATA_BYTES` (64 MiB) plus the disk spool
  quota owned by 4a.
- **Admission.** Four admitted jobs (`upload-manager.ts:156,507-569`), two concurrent CPU-heavy
  stages (Hash, Dedupe, Metadata, Thumbnail, Encrypt), 64 in-memory job descriptors and a FIFO `Queued`
  state; completion admits the oldest waiter. Reconciliation/settlement queries are read-only store
  lookups, not upload stage workers; each job has at most one in flight and the host's store adapter
  serializes them, so the exemption is bounded by `MAX_JOBS`.
- **Single-object journey.** Read → Hash → Dedupe → Metadata → Thumbnail → Encrypt → UploadUrls →
  Put → Finalize uses the official shapes: `/files/upload-url` and signed PUT
  (`remote.ts:40-55,134-141`), `POST /files` with file/thumbnail descriptors, metadata and public
  magic metadata (`remote.ts:281-301`, `upload-service.ts:1172-1196`), and a different-collection
  match re-wraps the existing key and calls `/collections/add-files` (`collection.ts:394-413`).
  Thumbnail and metadata are separate FINAL secretstreams under the file key; the file key is
  wrapped by the collection key.
- **Reconciliation.** Commit evidence is journaled before a create/link request. An uncertain finalize
  (or a caught panic after the request, reported as `Failure::Panic`) becomes a retryable
  failure; Retry/Cancel runs a store-backed
  `find_commit` query and only `Absent` permits a restart or cleanup. A confirmed commit wins a
  concurrent cancel. A failed journal write blocks the request.
- **Not in this slice:** a real HTTP/store/spool implementation, multipart and ciphertext
  Content-MD5 (2b refuses five-or-more chunks with `Unsupported`), the bounded retry/backoff
  machine (2b), EXIF/thumbnail generation (3a/3b seams return the reference-shaped payload),
  durable journal quotas (4a), ZIP/video (5), and sync/feature/app wiring. Slice 2b is the next
  step; the adapter and fixture journeys come before product wiring, and slice 4b supplies the
  `ente-sync` `Spawn` over its blocking pool, an `AnswerSink` over its command channel and waker,
  and the transport/store/source adapters. `ente-upload` changes no other crate here.

## Executable file machine

The enums and exhaustive `step` in
[`crates/ente-upload/src/machine.rs`](../../crates/ente-upload/src/machine.rs) are the
executable specification. A job has one active owner: the stage worker in Running, Abort in
Cancelling, or the query identified by its fresh ticket in Reconciling. Unresolved has no active
query. No ordinary stage failure can replace an active settlement operation.

```rust
pub enum Stage {
    Read,
    Hash,
    Dedupe,
    Metadata,
    Thumbnail,
    Encrypt,
    UploadUrls,
    Put,
    Finalize,
    LinkExisting { file_id: i64 },
}
pub enum CommitStage {
    Finalize,
    LinkExisting { file_id: i64 },
}
pub struct CommitEvidence {
    pub attempt: Attempt,
    pub stage: CommitStage,
}
pub enum ReconcileIntent {
    Cancel,
    Retry,
    RestartSource,
}
pub enum ReconcileResult {
    Committed { file_id: i64 },
    Absent,
    Failed(Failure),
}
pub enum UploadState {
    #[default]
    Queued,
    Running {
        attempt: Attempt,
        stage: Stage,
        progress: StageProgress,
    },
    Failed {
        attempt: Attempt,
        stage: Stage,
        reason: Failure,
    },
    /// Abort owns settlement. Ordinary worker failures cannot replace it.
    Cancelling {
        attempt: Attempt,
        stage: Stage,
    },
    Reconciling {
        evidence: CommitEvidence,
        attempt: Attempt,
        intent: ReconcileIntent,
    },
    Unresolved {
        evidence: CommitEvidence,
        attempt: Attempt,
        intent: ReconcileIntent,
        reason: Failure,
    },
    /// Cannot allocate another query token; retain evidence, never claim cancellation.
    SettlementExhausted(CommitEvidence),
    Complete(Outcome),
    Cancelled,
    Exhausted,
}
pub enum UploadEvent {
    Start,
    Succeeded {
        attempt: Attempt,
        stage: Stage,
    },
    Duplicate {
        attempt: Attempt,
        found: Duplicate,
    },
    Created {
        attempt: Attempt,
        file_id: i64,
    },
    Failed {
        attempt: Attempt,
        stage: Stage,
        reason: Failure,
    },
    Progress {
        attempt: Attempt,
        stage: Stage,
        done: u64,
        total: u64,
    },
    Cancel,
    /// Abort acknowledgement: worker exited and any remote commit is confirmed absent.
    Stopped {
        attempt: Attempt,
    },
    /// Abort's own failure answer, distinct from the ordinary Run/Restart result.
    SettlementFailed {
        attempt: Attempt,
        reason: Failure,
    },
    /// Answers only the fresh query ticket, not the original stage attempt.
    Reconciled {
        attempt: Attempt,
        result: ReconcileResult,
    },
    Retry,
}
pub enum UploadEffect {
    Run {
        attempt: Attempt,
        stage: Stage,
    },
    /// Retire previous artifacts before restarting; Encrypt uses a fresh key/header.
    /// A committing predecessor is already confirmed absent before this is emitted.
    Restart {
        previous: Attempt,
        attempt: Attempt,
        stage: Stage,
    },
    /// Own settlement, suppress ordinary negative results, answer Stopped or
    /// SettlementFailed. Confirmed Created/link facts remain valid.
    Abort {
        attempt: Attempt,
        stage: Stage,
    },
    /// Retain evidence until committed/absent is confirmed and all predecessor I/O
    /// is settled. Answer Reconciled with this query's fresh attempt.
    Reconcile {
        attempt: Attempt,
        evidence: CommitEvidence,
    },
    Discard {
        attempt: Attempt,
    },
    Progress {
        stage: Stage,
        done: u64,
        total: u64,
    },
    Finished(Outcome),
}
```

| State + event | Next state | Effect/ownership |
|---|---|---|
| Queued + Start | Running(Read), attempt 1 | Run after queue admission |
| Running + matching Succeeded | Running(next stage) | Run(next); reset stage progress |
| Running(Dedupe) + Duplicate | Complete or Running(LinkExisting) | Same-collection skip, or link existing encrypted file |
| Running(Finalize) + matching Created | Complete | Confirmed create; Discard original bundle, then Finished |
| Running(LinkExisting) + matching Succeeded | Complete | Confirmed link; Discard original bundle, then Finished |
| Running + matching Failed | Failed | Local worker is settled; remote commit can remain uncertain |
| Running + Cancel | Cancelling | Abort now owns settlement; repeated Cancel/Retry and ordinary Failed cannot start another operation |
| Cancelling + matching Created or LinkExisting Succeeded | Complete | A confirmed commit wins the cancellation; Discard original bundle, then Finished |
| Cancelling + matching Stopped | Cancelled | Abort certifies worker exit **and** remote non-commit before Discard |
| Cancelling + matching SettlementFailed | Unresolved (committing stage), otherwise Failed | Distinct Abort acknowledgement; retain original evidence when remote outcome is uncertain |
| Failed(non-committing stage) + Retry | Running, fresh attempt | Restart at the stage, or Read for changed/missing source |
| Failed(committing stage) + Retry | Reconciling | Retain original CommitEvidence; intent Retry or RestartSource; **no Read/Restart yet** |
| Failed(committing stage) + Cancel | Reconciling | Query before deleting anything; intent Cancel |
| Reconciling + matching Reconciled(Failed) | Unresolved | Keep evidence, query identity and intent; no cleanup |
| Unresolved + Retry/Cancel | Reconciling, fresh query ticket | Retry retains intent; Cancel changes it to Cancel |
| Reconciling + Cancel | Reconciling, same ticket | Change intent to Cancel without starting a second query |
| Reconciling + Reconciled(Absent) | Cancelled or Running | Cancel discards the original bundle; Retry restarts original stage; RestartSource begins Read only now |
| Reconciling/Unresolved + confirmed original commit | Complete | Original attempt identifies the bundle to discard; query ticket never replaces that evidence |
| Queued/Failed(non-committing stage) + Cancel | Cancelled | No outstanding remote commit obligation |
| Running + increasing matching Progress | Running | Monotonic, same-total progress effect |
| Non-committing attempt exhaustion | Exhausted | No counter wrap; discard settled local artifacts |
| Settlement ticket exhaustion | SettlementExhausted | Retain original evidence and still accept a late confirmed commit; never claim cancellation merely because a ticket cannot be allocated |
| Other state/event pairs or stale identity | Unchanged | Explicit no-op pairs; no idle churn |

`Succeeded(Dedupe)` means no duplicate. `Succeeded(Put)` certifies all file/thumbnail PUTs and
multipart completion, not just bytes reaching a socket. Only Created confirms Finalize;
LinkExisting uses its matching Succeeded. Both are monotonic commit facts: they remain valid
for the original artifact attempt while Cancelling, Reconciling, Unresolved or SettlementExhausted
retains that obligation. Their terminal effect batch is exactly Discard(original) then Finished.

The negative acknowledgements are **not** ordinary worker results. `Failed` belongs to Run/Restart;
`SettlementFailed` and `Stopped` belong only to Abort. The runner must not relabel an ordinary
worker failure as Abort's answer. Stopped certifies exit and, for a committing stage, confirmed
non-commit. After handoff, ordinary Failed is ignored even if attempt/stage still match, so
Cancel → Failed → Created still reports success. Each Abort has exactly one settlement answer;
separate positive commit facts are idempotent after completion.

A reconciliation effect carries two identities: its new query attempt and the original
`CommitEvidence { attempt, stage }`. The latter locates the original object descriptors, wrapped
file key, collection and artifact bundle. Reconciled answers only the query ticket. A late old
query, ordinary stage failure or Stopped for a replacement attempt cannot discharge the original
obligation. A LinkExisting confirmation must match the recorded file ID; a mismatched response
remains Unresolved. A query failure keeps its intent and evidence for a fresh explicit retry.

Every committing retry reconciles before doing anything else, including retries triggered by
SourceChanged/SourceMissing. Read does not begin while that obligation is unresolved. An early
Read failure is therefore stale; Cancel preserves the pending query and switches its intent.
Only Reconciled(Absent), which certifies that predecessor I/O is settled and cannot still commit,
permits Restart/re-reading or cleanup. After that receipt, a new Read failure may safely cancel
without reconciling an obligation that is already proven absent. The successor uses the query's
fresh attempt; any later result for the original attempt is stale once absence was certified.

Absent with Retry restarts the original committing stage; absent with RestartSource starts Read.
The returned Restart transfers/invalidates the old artifacts only after settlement. Encrypt then
uses a fresh key/header, while Put replays only exact complete ciphertext. No partial push state
is resumed. Source changes outside a committing phase can restart Read directly because no remote
file/link obligation exists. A host persisting a SettlementExhausted job must preserve its evidence
for recovery under a new job lifecycle; it must not erase it as a completed cancellation.

Artifacts and signed URLs/keys remain runner-owned redacting types. Each operation publishes its
terminal event only after it stops using the bundle. Slice 2's fake-transport journeys prove the
settlement and cleanup ordering without the real service; a real adapter and mock-server/authorized
fixture journey remain required before wiring this library into product uploads.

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
| 1 (landed, #114) | Per-file executable protocol, streaming file encryption, dedupe hash; existing decryptor round trips, independent hash vectors, stale/retry/cancel/progress tests and mutations. No HTTP or user flow. | <=800 |
| 2a — this PR | Injected background runner, artifact ownership, bounded admission, single-object URL/PUT/finalize + duplicate link; fake HTTP journeys including uncertain finalization/cancel/shutdown. | <=900 |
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

## Product wiring interface (interface PR)

This PR lands only the contract the product slices build on: the engine-facing types in
`crates/ente-sync/src/upload.rs` and the user-facing session machine in
`features/ente-feature-upload`. No behaviour is wired: the engine runner answers every
`Command::Upload` terminally (Start: `Closed`, or `TooManyFiles` when oversized;
CreateCollection: `CollectionCreateFailed`; Cancel/Retry/Dismiss: `UnknownSession`),
and no product code sends one yet.
Slice numbers U1–U4 below are product-wiring slices, distinct from the engine slices above.

### Engine contract

`UploadCommand::{Start, CreateCollection, Cancel, Retry, Dismiss}` in;
`Event::Upload(UploadReply)` out, one terminal reply per job of the session
(`Finished`, `Failed`, `Skipped`, `Cancelled`, `Unresolved`, `Exhausted`) plus
coalesced per-stage `Progress` and admission `Refused`. Session, job and
create-attempt ids are caller-minted and echoed verbatim; only the reply carrying
the live attempt applies. Permanently ineligible files (`Unsupported`, `ZeroSize`,
`TooLarge`; `index.ts:230-241`) are terminal `Skipped`, never retryable `Failed`.
`MAX_UPLOAD_FILES` (64) caps one `Start`: the pump refuses larger selections whole
with `TooManyFiles { count }` (nothing is silently dropped), and because the runner
retains failed/unresolved jobs cumulatively across sessions, the pump must evict a
session on `Dismiss` or later uploads starve. The pump (U1) registers each
`UploadFileInput` path with `FileSource`, resolves the collection key from the
replica, and maps `ente_upload::Event` onto replies; the UI machine never holds
keys or signed URLs.

### UI machine

`features/ente-feature-upload/src/machine.rs` is the executable spec
(`UploadUiState`/`Event`/`Effect` + exhaustive `step`, no wildcard arms). It mirrors the
official flow at rev `82415edd`: Upload button (disabled while a session runs,
`PhotosNavigationShell.tsx:469`), drop onto a writable active album uploading directly
else the collection selector (`Upload.tsx:556-589`), new-album creation with a failure
fallback (`CollectionFailed`), the preparing/uploading/cancelling/done phases derived
from per-file states (`index.ts:227-228`), Stop confirmation restoring the exact prior
state (`UploadProgress.tsx:62`), and Retry-failed resetting only retryable files
(`UploadProgressDetails.tsx:205-208`). Replies for a foreign session, repeats and
within-stage regressions change nothing; a new stage re-bases progress against its
own total. Closing a finished panel emits `DismissSession`; the new-album create
answers only for the attempt the machine minted.

### Before wiring (from PR #140, resolved here as design, landed in U1)

- **Blocking-pool starvation (#140 #2).** Upload stages must not queue on the engine's two
  blocking workers behind viewer/auth. U1 gives the upload `Spawn` its own bounded pool
  (two upload workers, independent of auth/viewer), replacing `TokioSpawn` over the engine
  pool in `upload_runtime.rs`; the runner's four-job admission and two-CPU-stage caps stay
  as the inner bounds, so PUT batches can occupy only upload workers.
- **Expired signed URL (#140 #3).** A 403 on a signed PUT after sleep currently maps to
  `Rejected` → permanent `Unsupported`. U1 maps PUT 403 to an expiry signal: the adapter
  drops the stored `UploadUrl`, the job re-enters the `UploadUrls` stage for a fresh URL,
  and the PUT replays the same spool ciphertext (no re-encryption). The refresh is bounded
  by the runner's attempt exhaustion, never an endless loop. This needs a new
  `TransportError` variant and a `retry_plan` mapping in `crates/ente-upload`, so U1
  explicitly owns that crate for this fix (see the slice table).
- **Re-link false "Committed" (#140 #1).** `committed_link_id` in `upload_store.rs` can
  certify a later failed re-link from an earlier attempt's `Settled` pair. U1 binds
  `Settled` to the committing attempt (`JournalEntry::Settled { job, attempt }`, also an
  `ente-upload` change owned by U1), lets an authoritative lookup override the journal,
  and compacts settled pairs — compaction must run before job ids are reused, since ids
  restart at 1 each launch and a crash-left pair could otherwise match a later run.
  Until U1 lands,
  no wiring may certify from the journal alone: `UploadStore` must be constructed with the
  production reconciliation lookup (#140 #12), which reads the replica/collection diff
  rather than guessing absence.
- Also assigned to U1: journal reopen + fail-closed tests (#140 #6), parent-directory
  fsync on journal create and spool rename (#140 #8), journal file modes 0600 until the
  encrypted journal (#140 #9), no fixed 300 s total timeout on slow PUTs (#140 #10), and a
  cancellation handle for blocked sends (#140 #11). The landing-table renumber (#140 #13)
  stays with the engine-slice owners.

### Wiring slice split (parallel, disjoint file areas)

| Slice | Owns | Scope | Estimate |
|---|---|---|---:|
| U1 | `crates/ente-sync/src/upload*.rs`, `runner.rs` upload arm, `lib.rs` upload lines, and `crates/ente-upload` (`runner/seams.rs`, `runner/stage.rs` retry mapping, `machine.rs` retry plan, journal fixture) | Runner pump owning `ente_upload::Runner`; dedicated upload pool; production `find_commit` lookup; 403 URL refresh (`TransportError` expiry + `retry_plan` re-entering `UploadUrls`); attempt-bound `Settled` + compaction before id reuse; journal fsync/modes; admission bounds in `send`; `Dismiss` eviction. Acceptance: mock-server journey through `Command::Upload`, journal-reopen test, viewer/auth latency unchanged under PUT saturation. | <=900 |
| U2 | `features/ente-feature-upload/src/view.rs`, panel module, feature tests | Progress panel view over `UploadUiState` (all phases, stop dialog, retry/close) and collection-choice surface; headless render tests per state. No button, no shell wiring. | <=800 |
| U3 | `apps/desktop/src/` including all of `lib.rs` (sole owner) | Upload button component + mount in shell chrome (the only owner), window file-drop surfacing (verify the Rune-level event at the pinned rev first; winit exposes the files, Rune must forward them), native file-picker effect, `--scene` registration for U2 fixtures, and the poll tick call-site that invokes U4's link step. Feeds `UploadUiEvent` only. | <=800 |
| U4 | `apps/desktop/src/upload_link.rs` only (never `lib.rs`) | Drains `UploadUiEffect` to `Command::Upload`, maps `Event::Upload` back to `EngineReply`, fills the tick U3 registered, end-to-end drag→done journey via `ente-desktop --agent`. | <=800 |

U1 and U2 start in parallel on this interface; U3 needs only the machine events and can
start alongside them; U4 integrates U1+U2+U3 and lands last, filling the tick U3
registered so `lib.rs` has exactly one owner.
