//! One blocking stage over the injected seams. This module owns protocol shape;
//! the runner maps its answers to machine events and owns artifact lifetime.
use super::{
    bundle::{BlobArtifact, Bundle, FileArtifact, MetaArtifact, PublicArtifact, WrappedKey},
    md5::content_md5_base64_of_reader,
    seams::{
        CancelToken, CommitEvidenceRecord, CreateFileRequest, DedupeClaim, DuplicateKey, JournalEntry, LinkRequest,
        Seams, SourceError, StoreError, TransportError, UploadUrlRequest, copy_secret,
    },
};
use crate::{Control, Duplicate, Error, Failure, Stage, StreamProgress, dedupe_hash, encrypt};
use ente_core::{
    b64,
    crypto::{Header, Key, SecretString, SecretVec, secretbox, stream::ENCRYPTION_CHUNK_SIZE},
};
use std::{
    io::{Cursor, Read},
    ops::Deref,
    sync::Arc,
    time::Duration,
};

/// Within-run dedupe claim polling: an identical concurrent job waits for the
/// claim owner to commit or discard, bounded by elapsed time (never poll
/// count, so the wait cannot stretch with library size) well past a normal
/// upload. Re-polls check memory only — never the replica seeder.
const PENDING_POLL: Duration = Duration::from_millis(10);
const PENDING_WAIT: Duration = Duration::from_secs(60);

/// Four complete crypto messages still travel as one object. Five or more use the
/// multipart capi (official threshold: `upload-service.ts:95,1338-1343`).
const MULTIPART_CHUNKS: u64 = 5;
/// Structural reader bounds; the metadata slice supplies the exact JSON body.
pub(crate) const MAX_METADATA_BYTES: usize = 1024 * 1024;
/// Four admitted thumbnails stay within the design's 4 MiB encoded total.
pub(crate) const MAX_THUMBNAIL_BYTES: usize = 1024 * 1024;

pub(crate) enum StageResult {
    Succeeded,
    Duplicate(Duplicate),
    Created(i64),
    Failed(Failure),
    Cancelled,
}

pub(crate) fn run(
    bundle: &mut Bundle,
    stage: Stage,
    seams: &Arc<Seams>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(u64, u64),
) -> StageResult {
    if cancel.is_cancelled() {
        return StageResult::Cancelled;
    }
    match stage {
        Stage::Read => read(bundle, seams),
        Stage::Hash => hash(bundle, seams, cancel, progress),
        Stage::Dedupe => dedupe(bundle, seams, cancel),
        Stage::Metadata => metadata(bundle, seams),
        Stage::Thumbnail => thumbnail(bundle, seams),
        Stage::Encrypt => encrypt_stage(bundle, seams, cancel, progress),
        Stage::UploadUrls => upload_urls(bundle, seams),
        Stage::Put => put(bundle, seams, cancel, progress),
        Stage::Finalize => finalize(bundle, seams),
        Stage::LinkExisting { file_id } => link(bundle, seams, file_id),
    }
}

fn read(bundle: &mut Bundle, seams: &Seams) -> StageResult {
    let opened = match seams.source.open(bundle.spec.source) {
        Ok(opened) => opened,
        Err(error) => return StageResult::Failed(source_failure(error)),
    };
    // Selection skips zero-sized media (`upload-service.ts:1044-1046`); the
    // encryption primitive still accepts an empty stream for future callers.
    if opened.stamp.size == 0 {
        return StageResult::Failed(Failure::ZeroSize);
    }
    bundle.stamp = Some(opened.stamp);
    StageResult::Succeeded
}

fn hash(bundle: &mut Bundle, seams: &Seams, cancel: &CancelToken, progress: &mut dyn FnMut(u64, u64)) -> StageResult {
    let Some(stamp) = bundle.stamp else {
        return StageResult::Failed(Failure::Io);
    };
    let opened = match seams.source.open(bundle.spec.source) {
        Ok(opened) => opened,
        Err(error) => return StageResult::Failed(source_failure(error)),
    };
    if opened.stamp != stamp {
        return StageResult::Failed(Failure::SourceChanged);
    }
    let (digest, read) = {
        let mut limited = opened.reader.take(stamp.size.saturating_add(1));
        let mut counted = CountingReader {
            inner: &mut limited,
            cancel,
            done: 0,
            total: stamp.size,
            progress,
        };
        let digest = match dedupe_hash(&mut counted) {
            Ok(digest) => digest,
            Err(Error::Cancelled) => return StageResult::Cancelled,
            Err(_) if cancel.is_cancelled() => return StageResult::Cancelled,
            Err(_) => return StageResult::Failed(Failure::Io),
        };
        (digest, counted.done)
    };
    if read != stamp.size {
        return StageResult::Failed(Failure::SourceChanged);
    }
    // Size/mtime alone cannot prove stability; a source replaced during the
    // pass would otherwise certify a digest of different bytes.
    match seams.source.open(bundle.spec.source) {
        Ok(after) if after.stamp == stamp => {}
        Ok(_) => return StageResult::Failed(Failure::SourceChanged),
        Err(error) => return StageResult::Failed(source_failure(error)),
    }
    bundle.hash = Some(digest);
    StageResult::Succeeded
}

fn dedupe(bundle: &mut Bundle, seams: &Seams, cancel: &CancelToken) -> StageResult {
    let Some(hash) = bundle.hash.as_ref() else {
        return StageResult::Failed(Failure::Io);
    };
    let key = DuplicateKey {
        title: &bundle.spec.title,
        kind: bundle.spec.kind,
        hash,
    };
    // Claim-or-wait: the first identical job claims the identity at its dedupe
    // miss; a concurrent identical job waits for the claim owner to commit
    // (memory re-check then finishes as a duplicate) or discard (claims and
    // uploads itself). The wait is bounded by elapsed time, re-polls never
    // consult the replica seeder, and cancellation exits at once.
    let found = match seams.store.find_duplicate(&key) {
        Ok(found) => found,
        Err(error) => return StageResult::Failed(store_failure(error)),
    };
    let found = if found.is_some() {
        found
    } else {
        let deadline = std::time::Instant::now() + PENDING_WAIT;
        loop {
            match seams.store.claim_duplicate(bundle.job, &key) {
                DedupeClaim::Fresh => break None,
                DedupeClaim::Duplicate(matched) => break Some(matched),
                DedupeClaim::Waiting => {}
            }
            if cancel.is_cancelled() {
                return StageResult::Cancelled;
            }
            if std::time::Instant::now() >= deadline {
                return StageResult::Failed(Failure::Transient);
            }
            std::thread::sleep(PENDING_POLL);
        }
    };
    let Some(matched) = found else {
        return StageResult::Succeeded;
    };
    // A duplicate skips Encrypt, so the digest check there cannot protect this
    // path. Re-hash before accepting the match: the source may have been replaced
    // with same-size content and an unchanged stamp.
    let opened = match seams.source.open(bundle.spec.source) {
        Ok(opened) => opened,
        Err(error) => return StageResult::Failed(source_failure(error)),
    };
    if Some(opened.stamp) != bundle.stamp {
        return StageResult::Failed(Failure::SourceChanged);
    }
    let verified = {
        let mut limited = opened.reader.take(opened.stamp.size.saturating_add(1));
        let mut counted = CountingReader {
            inner: &mut limited,
            cancel,
            done: 0,
            total: opened.stamp.size,
            progress: &mut |_, _| {},
        };
        match dedupe_hash(&mut counted) {
            Ok(digest) => (digest, counted.done),
            Err(_) if cancel.is_cancelled() => return StageResult::Cancelled,
            Err(_) => return StageResult::Failed(Failure::Io),
        }
    };
    if verified.1 != opened.stamp.size || verified.0 != *hash {
        return StageResult::Failed(Failure::SourceChanged);
    }
    if matched.collection_id == bundle.spec.collection_id {
        let file_id = matched.file_id;
        bundle.duplicate = Some(matched);
        return StageResult::Duplicate(Duplicate::InCollection(file_id));
    }
    if matched.key.is_none() {
        // A different-collection match without its decrypted key cannot be
        // linked into this collection. Fail rather than enter a dead-end link.
        return StageResult::Failed(Failure::Unsupported);
    }
    let file_id = matched.file_id;
    bundle.duplicate = Some(matched);
    StageResult::Duplicate(Duplicate::OtherCollection(file_id))
}

fn metadata(bundle: &mut Bundle, seams: &Seams) -> StageResult {
    let Some(stamp) = bundle.stamp else {
        return StageResult::Failed(Failure::Io);
    };
    let Some(hash) = bundle.hash.as_ref() else {
        return StageResult::Failed(Failure::Io);
    };
    let payload = seams.metadata.read(super::seams::MetadataInput {
        source: bundle.spec.source,
        title: &bundle.spec.title,
        kind: bundle.spec.kind,
        stamp,
        hash,
    });
    let oversized = payload.json.len() > MAX_METADATA_BYTES
        || payload
            .public
            .as_ref()
            .is_some_and(|public| public.json.len() > MAX_METADATA_BYTES);
    if oversized {
        return StageResult::Failed(Failure::Unsupported);
    }
    bundle.metadata = Some(payload);
    StageResult::Succeeded
}

fn thumbnail(bundle: &mut Bundle, seams: &Seams) -> StageResult {
    let Some(stamp) = bundle.stamp else {
        return StageResult::Failed(Failure::Io);
    };
    let thumbnail = seams.thumbnails.thumbnail(super::seams::ThumbnailInput {
        source: bundle.spec.source,
        title: &bundle.spec.title,
        kind: bundle.spec.kind,
        stamp,
    });
    if thumbnail.jpeg.is_empty() || thumbnail.jpeg.len() > MAX_THUMBNAIL_BYTES {
        // The adapter contract includes the reference fallback; an empty or
        // oversized adapter answer is a retryable worker failure, never a reason
        // to discard a decodable original.
        return StageResult::Failed(Failure::Io);
    }
    bundle.thumbnail = Some(thumbnail);
    StageResult::Succeeded
}

fn encrypt_stage(
    bundle: &mut Bundle,
    seams: &Seams,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(u64, u64),
) -> StageResult {
    let (Some(stamp), Some(hash)) = (bundle.stamp, bundle.hash.as_ref()) else {
        return StageResult::Failed(Failure::Io);
    };
    let (Some(metadata), Some(thumbnail)) = (bundle.metadata.as_ref(), bundle.thumbnail.as_ref()) else {
        return StageResult::Failed(Failure::Io);
    };
    let mut opened = match seams.source.open(bundle.spec.source) {
        Ok(opened) => opened,
        Err(error) => return StageResult::Failed(source_failure(error)),
    };
    if opened.stamp != stamp {
        return StageResult::Failed(Failure::SourceChanged);
    }
    if chunk_count(stamp.size) >= MULTIPART_CHUNKS {
        return StageResult::Failed(Failure::Unsupported);
    }
    let key = Key::generate();
    let mut encrypted = None;
    let mut failure = None;
    let mut cancelled = false;
    let written = seams.spool.write_body(bundle.spool_id(), &mut |writer| {
        let control = |sample: StreamProgress| {
            progress(sample.plaintext, stamp.size);
            if cancel.is_cancelled() {
                Control::Cancel
            } else {
                Control::Continue
            }
        };
        let mut limited = opened.reader.by_ref().take(stamp.size.saturating_add(1));
        match encrypt(&mut limited, writer, &key, control) {
            Ok(file) => {
                if file.hash != *hash || file.size.plaintext != stamp.size {
                    failure = Some(Failure::SourceChanged);
                    return Err(std::io::Error::other("source changed during encryption"));
                }
                encrypted = Some(file);
                Ok(())
            }
            Err(Error::Cancelled) => {
                cancelled = true;
                Err(std::io::Error::other("upload cancelled"))
            }
            Err(_) => {
                failure = Some(Failure::Io);
                Err(std::io::Error::other("encryption failed"))
            }
        }
    });
    if written.is_err() {
        if cancelled || cancel.is_cancelled() {
            return StageResult::Cancelled;
        }
        return StageResult::Failed(failure.unwrap_or(Failure::Io));
    }
    let Some(file) = encrypted else {
        return StageResult::Failed(Failure::Io);
    };
    let Some((thumbnail_header, thumbnail_cipher)) = encrypt_blob(&key, &thumbnail.jpeg) else {
        return StageResult::Failed(Failure::Io);
    };
    let thumbnail_size = thumbnail_cipher.len() as u64;
    let Some((metadata_header, metadata_cipher)) = encrypt_blob(&key, &metadata.json) else {
        return StageResult::Failed(Failure::Io);
    };
    let public = match &metadata.public {
        Some(public) => {
            let Some((header, ciphertext)) = encrypt_blob(&key, &public.json) else {
                return StageResult::Failed(Failure::Io);
            };
            Some(PublicArtifact {
                version: public.version,
                count: public.count,
                header,
                ciphertext,
            })
        }
        None => None,
    };
    // Official layout: one file key, separate FINAL secretstreams for thumbnail
    // and metadata, then the file key wrapped by the collection key
    // (`upload-service.ts:1172-1196`).
    let wrapped = secretbox::encrypt(key.as_bytes(), &bundle.spec.collection_key);
    bundle.encrypted_attempt = Some(bundle.attempt);
    bundle.file_key = Some(key);
    bundle.file = Some(FileArtifact {
        header: file.header,
        plaintext_size: file.size.plaintext,
        ciphertext_size: file.size.ciphertext,
        object: None,
        uploaded: false,
    });
    bundle.thumb = Some(BlobArtifact {
        header: thumbnail_header,
        size: thumbnail_size,
        ciphertext: thumbnail_cipher,
        object: None,
        uploaded: false,
    });
    bundle.meta = Some(MetaArtifact {
        header: metadata_header,
        ciphertext: metadata_cipher,
    });
    bundle.public = public;
    bundle.wrapped = Some(WrappedKey {
        encrypted: SecretVec::new(wrapped.encrypted_data),
        nonce: SecretString::new(b64::encode(wrapped.nonce.as_bytes())),
    });
    // Plaintext is no longer needed: a later-stage retry uses the encrypted
    // artifacts, and an Encrypt retry only happens before this point. This keeps
    // retained failed bundles to encrypted metadata plus descriptors.
    bundle.metadata = None;
    bundle.thumbnail = None;
    StageResult::Succeeded
}

fn upload_urls(bundle: &mut Bundle, seams: &Seams) -> StageResult {
    let (Some(file), Some(thumb)) = (bundle.file.as_ref(), bundle.thumb.as_ref()) else {
        return StageResult::Failed(Failure::Io);
    };
    if chunk_count(file.plaintext_size) >= MULTIPART_CHUNKS {
        // Slice 2b owns multipart; refusing here is explicit, never a silent
        // truncation or a giant single PUT.
        return StageResult::Failed(Failure::Unsupported);
    }
    // Checksum-protected URLs (`upload-service.ts:1360-1365,1382-1387`): the
    // pooled endpoint answers 410, so the MD5 of each ciphertext is required.
    // A spool read failure is a plain Io failure — the retry re-derives it.
    let Ok(mut body) = seams.spool.open_body(bundle.spool_id()) else {
        return StageResult::Failed(Failure::Io);
    };
    let Ok((file_md5, spool_bytes)) = content_md5_base64_of_reader(&mut *body) else {
        return StageResult::Failed(Failure::Io);
    };
    if spool_bytes != file.ciphertext_size {
        // Truncated/extended spool: fail closed here as Io instead of minting
        // a URL whose declared length can never match the PUT.
        return StageResult::Failed(Failure::Io);
    }
    let file_url = match seams.transport.upload_url(UploadUrlRequest {
        content_length: file.ciphertext_size,
        content_md5: Some(SecretString::new(file_md5)),
    }) {
        Ok(url) => url,
        Err(error) => return StageResult::Failed(transport_failure(error)),
    };
    let thumb_url = match seams.transport.upload_url(UploadUrlRequest {
        content_length: thumb.ciphertext.len() as u64,
        content_md5: Some(SecretString::new(super::md5::content_md5_base64(&thumb.ciphertext))),
    }) {
        Ok(url) => url,
        Err(error) => return StageResult::Failed(transport_failure(error)),
    };
    if let Some(file) = &mut bundle.file {
        file.object = Some(file_url);
        file.uploaded = false;
    }
    if let Some(thumb) = &mut bundle.thumb {
        thumb.object = Some(thumb_url);
        thumb.uploaded = false;
    }
    StageResult::Succeeded
}

fn put(bundle: &mut Bundle, seams: &Seams, cancel: &CancelToken, progress: &mut dyn FnMut(u64, u64)) -> StageResult {
    let Some(stamp) = bundle.stamp else {
        return StageResult::Failed(Failure::Io);
    };
    let opened = match seams.source.open(bundle.spec.source) {
        Ok(opened) if opened.stamp == stamp => opened,
        Ok(_) => return StageResult::Failed(Failure::SourceChanged),
        Err(error) => return StageResult::Failed(source_failure(error)),
    };
    if bundle
        .encrypted_attempt
        .is_some_and(|attempt| attempt != bundle.attempt)
    {
        let Some(hash) = bundle.hash.as_ref() else {
            return StageResult::Failed(Failure::Io);
        };
        let (digest, read) = {
            let mut limited = opened.reader.take(stamp.size.saturating_add(1));
            let mut counted = CountingReader {
                inner: &mut limited,
                cancel,
                done: 0,
                total: stamp.size,
                progress: &mut |_, _| {},
            };
            match dedupe_hash(&mut counted) {
                Ok(digest) => (digest, counted.done),
                Err(_) if cancel.is_cancelled() => return StageResult::Cancelled,
                Err(_) => return StageResult::Failed(Failure::Io),
            }
        };
        if read != stamp.size || digest != *hash {
            return StageResult::Failed(Failure::SourceChanged);
        }
    }
    if let Some(file) = bundle.file.as_ref().filter(|file| !file.uploaded) {
        let (Some(url), ciphertext_size) = (file.object.as_ref(), file.ciphertext_size) else {
            return StageResult::Failed(Failure::Io);
        };
        let Ok(mut body) = seams.spool.open_body(bundle.spool_id()) else {
            return StageResult::Failed(Failure::Io);
        };
        let mut counted = CountingReader {
            inner: &mut body,
            cancel,
            done: 0,
            total: ciphertext_size,
            progress,
        };
        let sent = seams.transport.put(url.url.deref(), ciphertext_size, &mut counted);
        let read = counted.done;
        match sent {
            Ok(()) if read == ciphertext_size => {
                if let Some(file) = &mut bundle.file {
                    file.uploaded = true;
                }
            }
            Ok(()) => return StageResult::Failed(Failure::Io),
            Err(_) if cancel.is_cancelled() => return StageResult::Cancelled,
            Err(error) => return StageResult::Failed(transport_failure(error)),
        }
    }
    if cancel.is_cancelled() {
        return StageResult::Cancelled;
    }
    if let Some(thumb) = bundle.thumb.as_ref().filter(|thumb| !thumb.uploaded) {
        let (Some(url), length) = (
            thumb.object.as_ref(),
            u64::try_from(thumb.ciphertext.len()).unwrap_or(u64::MAX),
        ) else {
            return StageResult::Failed(Failure::Io);
        };
        let mut body = Cursor::new(thumb.ciphertext.as_ref());
        let mut no_progress = |_: u64, _: u64| {};
        let mut counted = CountingReader {
            inner: &mut body,
            cancel,
            done: 0,
            total: length,
            progress: &mut no_progress,
        };
        match seams.transport.put(url.url.deref(), length, &mut counted) {
            Ok(()) if counted.done == length => {
                if let Some(thumb) = &mut bundle.thumb {
                    thumb.uploaded = true;
                    // The object is remote; only its descriptor is needed now.
                    thumb.ciphertext = SecretVec::default();
                }
            }
            Ok(()) => return StageResult::Failed(Failure::Io),
            Err(_) if cancel.is_cancelled() => return StageResult::Cancelled,
            Err(error) => return StageResult::Failed(transport_failure(error)),
        }
    }
    StageResult::Succeeded
}

fn finalize(bundle: &mut Bundle, seams: &Seams) -> StageResult {
    let Some(stamp) = bundle.stamp else {
        return StageResult::Failed(Failure::Io);
    };
    let mut opened = match seams.source.open(bundle.spec.source) {
        Ok(opened) if opened.stamp == stamp => opened,
        Ok(_) => return StageResult::Failed(Failure::SourceChanged),
        Err(error) => return StageResult::Failed(source_failure(error)),
    };
    if bundle
        .encrypted_attempt
        .is_some_and(|attempt| attempt != bundle.attempt)
    {
        let Some(hash) = bundle.hash.as_ref() else {
            return StageResult::Failed(Failure::Io);
        };
        let Ok(digest) = dedupe_hash(&mut opened.reader) else {
            return StageResult::Failed(Failure::Io);
        };
        if digest != *hash {
            return StageResult::Failed(Failure::SourceChanged);
        }
    }
    let Some(object_key) = bundle
        .file
        .as_ref()
        .and_then(|file| file.object.as_ref())
        .map(|object| copy_secret(&object.object_key))
    else {
        return StageResult::Failed(Failure::Io);
    };
    let Some(evidence) = commit_evidence(bundle, None, Some(object_key)) else {
        return StageResult::Failed(Failure::Io);
    };
    bundle.evidence = Some(evidence);
    if let Err(error) = journal_committing(bundle, seams) {
        return StageResult::Failed(store_failure(error));
    }
    let (Some(file), Some(thumbnail), Some(metadata), Some(wrapped)) = (
        bundle.file_descriptor(),
        bundle.thumbnail_descriptor(),
        bundle.metadata_descriptor(),
        bundle.wrapped.as_ref(),
    ) else {
        return StageResult::Failed(Failure::Io);
    };
    let request = CreateFileRequest {
        collection_id: bundle.spec.collection_id,
        encrypted_key: SecretString::new(b64::encode(&wrapped.encrypted)),
        key_nonce: copy_secret(&wrapped.nonce),
        file,
        thumbnail,
        metadata,
        public_metadata: bundle.public_descriptor(),
    };
    match seams.transport.create_file(request) {
        Ok(file_id) => {
            // Seed the within-run duplicate index before reporting success, so
            // a concurrent identical job re-querying dedupe sees this commit.
            if let (Some(hash), Some(file_key)) = (bundle.hash.as_ref(), bundle.file_key.as_ref()) {
                seams.store.note_committed(
                    bundle.spec.title.deref(),
                    bundle.spec.kind,
                    hash,
                    file_id,
                    bundle.spec.collection_id,
                    Some(Key::from_bytes(*file_key.as_bytes())),
                );
            }
            StageResult::Created(file_id)
        }
        Err(error) => StageResult::Failed(transport_failure(error)),
    }
}

fn link(bundle: &mut Bundle, seams: &Seams, file_id: i64) -> StageResult {
    let Some(matched) = bundle.duplicate.as_ref() else {
        return StageResult::Failed(Failure::Io);
    };
    if matched.file_id != file_id {
        return StageResult::Failed(Failure::Io);
    }
    let Some(existing_key) = matched.key.as_ref() else {
        return StageResult::Failed(Failure::Unsupported);
    };
    let Some(evidence) = commit_evidence(bundle, Some(file_id), None) else {
        return StageResult::Failed(Failure::Io);
    };
    bundle.evidence = Some(evidence);
    if let Err(error) = journal_committing(bundle, seams) {
        return StageResult::Failed(store_failure(error));
    }
    // `addToCollection` re-encrypts the existing file key under the destination
    // collection key (`collection.ts:394-413`, `upload-service.ts:556-566`).
    let wrapped = secretbox::encrypt(existing_key.as_bytes(), &bundle.spec.collection_key);
    let request = LinkRequest {
        collection_id: bundle.spec.collection_id,
        file_id,
        encrypted_key: SecretString::new(b64::encode(&wrapped.encrypted_data)),
        key_nonce: SecretString::new(b64::encode(wrapped.nonce.as_bytes())),
    };
    match seams.transport.link_file(request) {
        Ok(()) => {
            if let Some(hash) = bundle.hash.as_ref() {
                seams.store.note_committed(
                    bundle.spec.title.deref(),
                    bundle.spec.kind,
                    hash,
                    file_id,
                    bundle.spec.collection_id,
                    Some(Key::from_bytes(*existing_key.as_bytes())),
                );
            }
            StageResult::Succeeded
        }
        Err(error) => StageResult::Failed(transport_failure(error)),
    }
}

fn journal_committing(bundle: &Bundle, seams: &Seams) -> Result<(), StoreError> {
    let Some(evidence) = bundle.evidence.as_ref() else {
        return Err(StoreError::Corrupt);
    };
    seams.store.journal(JournalEntry::Committing {
        job: bundle.job,
        attempt: bundle.attempt,
        evidence,
    })
}

fn commit_evidence(
    bundle: &Bundle,
    file_id: Option<i64>,
    object_key: Option<SecretString>,
) -> Option<CommitEvidenceRecord> {
    let hash = bundle.hash.as_ref()?;
    Some(CommitEvidenceRecord {
        collection_id: bundle.spec.collection_id,
        title: copy_secret(&bundle.spec.title),
        kind: bundle.spec.kind,
        hash: hash.copy_for_evidence(),
        object_key,
        file_id,
    })
}

fn encrypt_blob(key: &Key, data: &[u8]) -> Option<(Header, SecretVec)> {
    let mut ciphertext = Vec::new();
    let encrypted = encrypt(&mut Cursor::new(data), &mut ciphertext, key, |_| Control::Continue).ok()?;
    Some((encrypted.header, SecretVec::new(ciphertext)))
}

fn chunk_count(plaintext_size: u64) -> u64 {
    plaintext_size.div_ceil(ENCRYPTION_CHUNK_SIZE as u64).max(1)
}

fn source_failure(error: SourceError) -> Failure {
    match error {
        SourceError::Missing => Failure::SourceMissing,
        SourceError::Unsupported => Failure::Unsupported,
        SourceError::Io => Failure::Io,
    }
}

fn store_failure(error: StoreError) -> Failure {
    match error {
        StoreError::Transient => Failure::Transient,
        StoreError::Corrupt => Failure::Io,
    }
}

fn transport_failure(error: TransportError) -> Failure {
    match error {
        TransportError::Authentication => Failure::Authentication,
        TransportError::Quota => Failure::Quota,
        TransportError::Unsupported | TransportError::Rejected => Failure::Unsupported,
        TransportError::Transient | TransportError::Uncertain => Failure::Transient,
        TransportError::Expired => Failure::Expired,
    }
}

pub(crate) struct CountingReader<'a, R> {
    pub(crate) inner: R,
    pub(crate) cancel: &'a CancelToken,
    pub(crate) done: u64,
    pub(crate) total: u64,
    pub(crate) progress: &'a mut dyn FnMut(u64, u64),
}

impl<R: Read> Read for CountingReader<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::other("upload cancelled"));
        }
        let read = self.inner.read(out)?;
        self.done = self.done.saturating_add(read as u64);
        (self.progress)(self.done, self.total);
        Ok(read)
    }
}
