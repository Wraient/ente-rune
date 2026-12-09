//! Injected seams for the upload runner. Production adapters live in the wired slices;
//! tests supply labelled fakes. Nothing here owns a runtime or touches the network.
use crate::{Attempt, DedupeHash};
use ente_core::crypto::{Key, SecretString, SecretVec};
use std::{
    io::{Read, Write},
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobId(u64);
impl JobId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceId(u64);
impl SourceId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
}

/// Stable source identity as observed when the source was opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceStamp {
    pub size: u64,
    pub modified_ms: i64,
}

pub struct OpenedSource {
    pub reader: Box<dyn Read + Send>,
    pub stamp: SourceStamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceError {
    Missing,
    Unsupported,
    Io,
}

/// Reopenable original/archive-entry reader. Every `open` returns a fresh reader;
/// callers compare stamps, never assume that a reader survives another stage.
pub trait Source: Send + Sync {
    fn open(&self, source: SourceId) -> Result<OpenedSource, SourceError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    Authentication,
    Quota,
    Unsupported,
    Transient,
    /// The server refused the request outright; retrying the same body cannot help.
    Rejected,
    /// The request may have reached the server before the connection failed. A committing
    /// stage that sees this must be reconciled, never assumed absent.
    Uncertain,
    /// A signed PUT URL expired (403): fetch a fresh URL and replay the same ciphertext.
    Expired,
}

pub struct UploadUrlRequest {
    pub content_length: u64,
    /// Base64 MD5 of the ciphertext about to be PUT. The runner always sends
    /// it (checksum-protected URLs, `upload-service.ts:1360-1365`); `None`
    /// remains for transports/callers on the retired pooled endpoint.
    pub content_md5: Option<SecretString>,
}

/// Signed object URL plus the server-assigned object key.
#[derive(Debug)]
pub struct UploadUrl {
    pub object_key: SecretString,
    pub url: SecretString,
}

pub struct ObjectDescriptor {
    pub object_key: SecretString,
    pub header: SecretString,
    pub size: u64,
}

pub struct BlobDescriptor {
    pub data: SecretVec,
    pub header: SecretString,
}

pub struct PublicBlobDescriptor {
    pub version: u32,
    pub count: u64,
    pub data: SecretVec,
    pub header: SecretString,
}

/// Official body: `web/packages/gallery/services/upload/remote.ts:281-301` (ref 82415edd).
pub struct CreateFileRequest {
    pub collection_id: i64,
    pub encrypted_key: SecretString,
    pub key_nonce: SecretString,
    pub file: ObjectDescriptor,
    pub thumbnail: ObjectDescriptor,
    pub metadata: BlobDescriptor,
    pub public_metadata: Option<PublicBlobDescriptor>,
}

/// Official body: `web/packages/new/photos/services/collection.ts:394-413`.
pub struct LinkRequest {
    pub collection_id: i64,
    pub file_id: i64,
    pub encrypted_key: SecretString,
    pub key_nonce: SecretString,
}

/// Authenticated Ente API and signed object PUTs. Adapters own status-code mapping:
/// 401 authentication, 402/426 quota, 413 unsupported, network/5xx/429 transient
/// (`upload-service.ts:1667-1685`).
pub trait Transport: Send + Sync {
    fn upload_url(&self, request: UploadUrlRequest) -> Result<UploadUrl, TransportError>;
    fn put(&self, url: &str, length: u64, body: &mut dyn Read) -> Result<(), TransportError>;
    fn create_file(&self, request: CreateFileRequest) -> Result<i64, TransportError>;
    fn link_file(&self, request: LinkRequest) -> Result<(), TransportError>;
}

/// Ciphertext body identity. A generation changes whenever derived artifacts are
/// invalidated, so a stale answer can only discard its own generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpoolId {
    pub job: JobId,
    pub generation: u64,
}

/// Authenticated ciphertext spool. `write_body` publishes only after the callback
/// returns `Ok`; an error or panic leaves no published artifact.
pub trait Spool: Send + Sync {
    fn write_body(
        &self,
        id: SpoolId,
        write: &mut dyn FnMut(&mut dyn Write) -> std::io::Result<()>,
    ) -> std::io::Result<()>;
    fn open_body(&self, id: SpoolId) -> std::io::Result<Box<dyn Read + Send>>;
    /// Idempotent. A failed or interrupted discard leaves an orphan for the durable
    /// spool's startup sweep and quota accounting (slice 4a), never a published body.
    fn discard(&self, id: SpoolId) -> std::io::Result<()>;
}

pub struct DuplicateKey<'a> {
    pub title: &'a str,
    pub kind: MediaKind,
    pub hash: &'a DedupeHash,
}

#[derive(Debug)]
pub struct DuplicateMatch {
    pub file_id: i64,
    pub collection_id: i64,
    /// The existing file's decrypted key, used to re-wrap it for the destination
    /// collection. `None` for a same-collection match, which needs no link.
    pub key: Option<Key>,
}

/// Everything a lost create/link response must be reconciled against.
#[derive(Debug)]
pub struct CommitEvidenceRecord {
    pub collection_id: i64,
    pub title: SecretString,
    pub kind: MediaKind,
    pub hash: DedupeHash,
    pub object_key: Option<SecretString>,
    pub file_id: Option<i64>,
}

pub enum JournalEntry<'a> {
    Committing {
        job: JobId,
        attempt: Attempt,
        evidence: &'a CommitEvidenceRecord,
    },
    Settled {
        job: JobId,
        attempt: Attempt,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    Transient,
    Corrupt,
}

/// Outcome of [`Store::claim_duplicate`].
#[derive(Debug)]
pub enum DedupeClaim {
    /// This job claimed the identity and may upload.
    Fresh,
    /// A concurrent identical job owns the identity; wait for it to commit
    /// (then `Duplicate`) or discard (then `Fresh`).
    Waiting,
    /// The identity is already committed under this file.
    Duplicate(DuplicateMatch),
}

/// Local duplicate index, commit reconciliation and the durable-job journal.
/// Slice 4 owns the durable implementation; the runner only depends on this seam.
pub trait Store: Send + Sync {
    fn find_duplicate(&self, key: &DuplicateKey<'_>) -> Result<Option<DuplicateMatch>, StoreError>;
    /// Atomic claim-or-find for within-run dedupe, after a `find_duplicate`
    /// miss: `Fresh` (this job now owns the identity and uploads), `Waiting`
    /// (a concurrent identical job owns it; wait for its commit/discard), or
    /// `Duplicate` (the owner committed; finish as a duplicate). One atomic
    /// step — a separate check-then-claim pair races the owner's commit.
    /// Implementations must not consult a replica seeder here (the wait loop
    /// re-polls this; the seeder already ran in `find_duplicate`).
    /// Default: delegate to `find_duplicate` (no within-run claiming).
    fn claim_duplicate(&self, _job: JobId, key: &DuplicateKey<'_>) -> DedupeClaim {
        match self.find_duplicate(key) {
            Ok(Some(matched)) => DedupeClaim::Duplicate(matched),
            _ => DedupeClaim::Fresh,
        }
    }
    /// Records a committed identity so a later identical job in this run
    /// dedupes against it. Default no-op.
    fn note_committed(
        &self,
        _title: &str,
        _kind: MediaKind,
        _hash: &DedupeHash,
        _file_id: i64,
        _collection_id: i64,
        _key: Option<Key>,
    ) {
    }
    /// Drops `job`'s pending claim (its bundle was discarded). Default no-op.
    fn forget_job(&self, _job: JobId) {}
    /// `Ok(None)` is a certification that no commit exists; a lagging or
    /// inconclusive index must return `Err(StoreError::Transient)` so the runner
    /// keeps the evidence instead of restarting a possibly committed request.
    fn find_commit(&self, evidence: &CommitEvidenceRecord) -> Result<Option<i64>, StoreError>;
    /// Must be durable before a create/link request is issued. A stale `Committing`
    /// record after a crash is resolved by `find_commit`.
    fn journal(&self, entry: JournalEntry<'_>) -> Result<(), StoreError>;
}

pub struct MetadataInput<'a> {
    pub source: SourceId,
    pub title: &'a str,
    pub kind: MediaKind,
    pub stamp: SourceStamp,
    /// Dedupe digest computed by the Hash stage. The metadata reader must store it as the
    /// payload `hash`: the reference writes it into the metadata object
    /// (`upload-service.ts:912-918`) and reads it back for dedupe identity
    /// (`areFilesSame`, `upload-service.ts:1017-1027`; `metadataHash`,
    /// `file-metadata.ts:106-121`), so omitting it makes the file unmatchable later.
    pub hash: &'a DedupeHash,
}

/// The metadata slice supplies the exact JSON body; the runner only encrypts it.
#[derive(Debug)]
pub struct MetadataPayload {
    pub json: SecretVec,
    pub public: Option<MagicPayload>,
}

#[derive(Debug)]
pub struct MagicPayload {
    pub version: u32,
    pub count: u64,
    pub json: SecretVec,
}

/// Infallible by contract: generation failures return the reference fallback image
/// (`upload-service.ts:1127-1132`) so a decodable original is never discarded.
#[derive(Debug)]
pub struct Thumbnail {
    pub jpeg: SecretVec,
    pub has_static: bool,
}

pub struct ThumbnailInput<'a> {
    pub source: SourceId,
    pub title: &'a str,
    pub kind: MediaKind,
    pub stamp: SourceStamp,
}

pub trait MetadataReader: Send + Sync {
    fn read(&self, input: MetadataInput<'_>) -> MetadataPayload;
}

pub trait Thumbnailer: Send + Sync {
    fn thumbnail(&self, input: ThumbnailInput<'_>) -> Thumbnail;
}

pub struct Seams {
    pub source: Arc<dyn Source>,
    pub spool: Arc<dyn Spool>,
    pub transport: Arc<dyn Transport>,
    pub store: Arc<dyn Store>,
    pub metadata: Arc<dyn MetadataReader>,
    pub thumbnails: Arc<dyn Thumbnailer>,
}

#[derive(Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);
impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}
impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CancelToken").field(&self.is_cancelled()).finish()
    }
}

/// Copy a secret for a short-lived wire request or evidence record. Provenance is
/// explicit: the bundle remains the owner and the copy zeroizes on drop.
pub(crate) fn copy_secret(value: &SecretString) -> SecretString {
    SecretString::new(value.deref().to_owned())
}
