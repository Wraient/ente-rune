//! Store adapter for the upload runner seams: a durable JSON-lines commit journal plus a
//! duplicate index.
//!
//! `journal` appends and fsyncs before returning, so a `Committing` entry is durable before
//! the runner issues its create/link request (design: commit evidence is journaled first).
//! `find_commit` answers from the journal plus an injected lookup; without a lookup it never
//! certifies absence for an unmatched committing entry — that returns `Transient`, so the
//! runner keeps its evidence instead of restarting a possibly committed request. The lookup
//! is where the replica collection-diff check lands with the sync wiring slice; until then
//! the journal alone covers the settled-link case.
//!
//! The duplicate index is seeded by the host (`register_duplicate`); entries are kept in
//! memory only. Persisting and encrypting the index, including wrapped keys at rest, is the
//! durable-journal slice (4a), which replaces this storage without changing the seam.
use ente_core::crypto::Key;
use ente_upload::{CommitEvidenceRecord, DuplicateKey, DuplicateMatch, JournalEntry, MediaKind, Store, StoreError};
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    ops::Deref,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Certifies whether a journaled commit landed remotely. `Ok(None)` must mean the host
/// checked and found nothing; inconclusive checks return `Err(Transient)`.
pub type CommitLookup = std::sync::Arc<dyn Fn(&CommitEvidenceRecord) -> Result<Option<i64>, StoreError> + Send + Sync>;

/// One seeded duplicate: an existing file with the same title, media kind and dedupe hash.
pub struct DuplicateEntry {
    pub title: String,
    pub kind: MediaKind,
    pub hash: String,
    pub file_id: i64,
    pub collection_id: i64,
    /// The existing file's decrypted key, needed to link it into another collection.
    pub key: Option<Key>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum JournalRecord {
    Committing {
        job: u64,
        collection_id: i64,
        title: String,
        kind: MediaKind,
        hash: String,
        object_key: Option<String>,
        file_id: Option<i64>,
    },
    Settled {
        job: u64,
    },
}

pub struct UploadStore {
    journal_path: PathBuf,
    records: Mutex<VecDeque<JournalRecord>>,
    duplicates: Mutex<Vec<DuplicateEntry>>,
    lookup: Option<CommitLookup>,
}

impl UploadStore {
    /// Opens (creating if needed) the journal at `journal_path`. Corrupt lines fail closed.
    pub fn new(journal_path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::with_lookup(journal_path, None)
    }

    pub fn with_lookup(journal_path: impl AsRef<Path>, lookup: Option<CommitLookup>) -> Result<Self, StoreError> {
        let journal_path = journal_path.as_ref().to_owned();
        if let Some(parent) = journal_path.parent() {
            std::fs::create_dir_all(parent).map_err(|_| StoreError::Transient)?;
        }
        // Open directly: `exists()` conflates "denied" with "absent" and would cache an
        // empty journal whose `find_commit` then certifies unverified absence. Only
        // `NotFound` means empty; every other access error fails closed as Corrupt.
        let records = match File::open(&journal_path) {
            Ok(file) => {
                let mut parsed = VecDeque::new();
                for line in BufReader::new(file).lines() {
                    let line = line.map_err(|_| StoreError::Corrupt)?;
                    if line.is_empty() {
                        continue;
                    }
                    parsed.push_back(parse_record(&line)?);
                }
                parsed
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => VecDeque::new(),
            Err(_) => return Err(StoreError::Corrupt),
        };
        Ok(Self {
            journal_path,
            records: Mutex::new(records),
            duplicates: Mutex::new(Vec::new()),
            lookup,
        })
    }

    /// Seeds one duplicate-index entry (host/test input; production seeding from the
    /// decrypted replica index lands with the wiring slice).
    pub fn register_duplicate(&self, entry: DuplicateEntry) {
        lock(&self.duplicates).push(entry);
    }

    fn append(&self, record: &JournalRecord) -> Result<(), StoreError> {
        let mut line = serde_json::to_string(&record_json(record)).map_err(|_| StoreError::Corrupt)?;
        line.push('\n');
        // One `write_all` of the whole line under the records lock: concurrent finalizes
        // cannot interleave record bytes and tear a line the next open would reject.
        let mut records = lock(&self.records);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.journal_path)
            .map_err(|_| StoreError::Transient)?;
        file.write_all(line.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|_| StoreError::Transient)?;
        records.push_back(record.clone());
        Ok(())
    }

    fn matches(record: &JournalRecord, evidence: &CommitEvidenceRecord) -> bool {
        let JournalRecord::Committing {
            collection_id,
            title,
            kind,
            hash,
            object_key,
            file_id,
            ..
        } = record
        else {
            return false;
        };
        *collection_id == evidence.collection_id
            && title.as_str() == evidence.title.deref()
            && *kind == evidence.kind
            && hash.as_str() == evidence.hash.as_str()
            && object_key.as_deref() == evidence.object_key.as_deref()
            && (evidence.file_id.is_none() || *file_id == evidence.file_id)
    }

    /// The file id of a journal-committed link (the evidence carries it); a settled finalize
    /// without a lookup cannot name its id here, so it falls through to the lookup/transient
    /// path instead of guessing.
    fn committed_link_id(&self, evidence: &CommitEvidenceRecord) -> Option<i64> {
        let expected = evidence.file_id?;
        let records = lock(&self.records);
        records.iter().enumerate().find_map(|(index, record)| {
            if !Self::matches(record, evidence) {
                return None;
            }
            let JournalRecord::Committing { job, .. } = record else {
                return None;
            };
            let settled = records
                .iter()
                .skip(index + 1)
                .any(|later| matches!(later, JournalRecord::Settled { job: settled } if settled == job));
            settled.then_some(expected)
        })
    }

    fn has_committing(&self, evidence: &CommitEvidenceRecord) -> bool {
        lock(&self.records).iter().any(|record| Self::matches(record, evidence))
    }
}

impl Store for UploadStore {
    fn find_duplicate(&self, key: &DuplicateKey<'_>) -> Result<Option<DuplicateMatch>, StoreError> {
        let duplicates = lock(&self.duplicates);
        let Some(entry) = duplicates
            .iter()
            .find(|entry| entry.title == key.title && entry.kind == key.kind && entry.hash == key.hash.as_str())
        else {
            return Ok(None);
        };
        let key = entry
            .key
            .as_ref()
            .and_then(|key| Key::try_from_slice(key.as_bytes()).ok());
        Ok(Some(DuplicateMatch {
            file_id: entry.file_id,
            collection_id: entry.collection_id,
            key,
        }))
    }

    fn find_commit(&self, evidence: &CommitEvidenceRecord) -> Result<Option<i64>, StoreError> {
        if let Some(file_id) = self.committed_link_id(evidence) {
            return Ok(Some(file_id));
        }
        if let Some(lookup) = &self.lookup {
            return lookup(evidence);
        }
        if self.has_committing(evidence) {
            return Err(StoreError::Transient);
        }
        Ok(None)
    }

    fn journal(&self, entry: JournalEntry<'_>) -> Result<(), StoreError> {
        match entry {
            JournalEntry::Committing { job, evidence, .. } => self.append(&JournalRecord::Committing {
                job: job.get(),
                collection_id: evidence.collection_id,
                title: evidence.title.deref().to_owned(),
                kind: evidence.kind,
                hash: evidence.hash.as_str().to_owned(),
                object_key: evidence.object_key.as_ref().map(|key| key.deref().to_owned()),
                file_id: evidence.file_id,
            }),
            JournalEntry::Settled { job } => self.append(&JournalRecord::Settled { job: job.get() }),
        }
    }
}

fn kind_name(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Image => "image",
        MediaKind::Video => "video",
    }
}

fn record_json(record: &JournalRecord) -> serde_json::Value {
    match record {
        JournalRecord::Committing {
            job,
            collection_id,
            title,
            kind,
            hash,
            object_key,
            file_id,
        } => serde_json::json!({
            "kind": "committing",
            "job": job,
            "collectionID": collection_id,
            "title": title,
            "media": kind_name(*kind),
            "hash": hash,
            "objectKey": object_key,
            "fileID": file_id,
        }),
        JournalRecord::Settled { job } => serde_json::json!({
            "kind": "settled",
            "job": job,
        }),
    }
}

fn parse_record(line: &str) -> Result<JournalRecord, StoreError> {
    let value: serde_json::Value = serde_json::from_str(line).map_err(|_| StoreError::Corrupt)?;
    match value.get("kind").and_then(serde_json::Value::as_str) {
        Some("settled") => value
            .get("job")
            .and_then(serde_json::Value::as_u64)
            .map(|job| JournalRecord::Settled { job })
            .ok_or(StoreError::Corrupt),
        Some("committing") => {
            let kind = match value.get("media").and_then(serde_json::Value::as_str) {
                Some("image") => MediaKind::Image,
                Some("video") => MediaKind::Video,
                _ => return Err(StoreError::Corrupt),
            };
            Ok(JournalRecord::Committing {
                job: value
                    .get("job")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or(StoreError::Corrupt)?,
                collection_id: value
                    .get("collectionID")
                    .and_then(serde_json::Value::as_i64)
                    .ok_or(StoreError::Corrupt)?,
                title: value
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .ok_or(StoreError::Corrupt)?
                    .to_owned(),
                kind,
                hash: value
                    .get("hash")
                    .and_then(serde_json::Value::as_str)
                    .ok_or(StoreError::Corrupt)?
                    .to_owned(),
                object_key: value
                    .get("objectKey")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                file_id: value.get("fileID").and_then(serde_json::Value::as_i64),
            })
        }
        _ => Err(StoreError::Corrupt),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
