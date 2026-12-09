//! Store adapter for the upload runner seams: a durable JSON-lines commit journal plus a
//! duplicate index.
//!
//! `journal` appends and fsyncs before returning, so a `Committing` entry is durable before
//! the runner issues its create/link request (design: commit evidence is journaled first).
//! `find_commit` answers from an injected authoritative lookup when one is present — the
//! lookup overrides the journal either way (a settled pair must not certify what the
//! server diff denies). Without a lookup it falls back to the journal: a settled
//! link pair certifies, an unmatched committing entry returns `Transient` rather than
//! guessing absence, so the runner keeps its evidence. `Settled` records are bound to
//! the committing attempt (`job` + `attempt`): a later attempt's settlement must not
//! certify an earlier attempt's failure or vice versa. On reopen, settled pairs are
//! compacted out of the journal before any job id can be reused in the new launch
//! (ids restart at 1; a crash-left pair would otherwise match a later run).
//!
//! The duplicate index is seeded by the host (`register_duplicate`), by an
//! injected seeder over the local replica (`set_duplicate_seeder`, consulted on
//! a miss and cached), and by commits made in this run (`note_committed`).
//! Entries are kept in memory only. Persisting and encrypting the index,
//! including wrapped keys at rest, is the durable-journal slice (4a), which
//! replaces this storage without changing the seam. A dedupe claim
//! (`claim_duplicate`) makes concurrent identical jobs in one run serialize:
//! the loser waits for the winner's commit instead of uploading a copy.
use ente_core::crypto::Key;
use ente_upload::{
    CommitEvidenceRecord, DedupeClaim, DedupeHash, DuplicateKey, DuplicateMatch, JobId, JournalEntry, MediaKind, Store,
    StoreError,
};
use std::{
    collections::{HashMap, VecDeque},
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Looks up a duplicate in the local replica by decrypted identity, returning
/// the existing file (and its decrypted key) when present.
pub type DuplicateSeeder = Arc<dyn Fn(&DuplicateKey<'_>) -> Option<DuplicateMatch> + Send + Sync>;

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
        attempt: u64,
        collection_id: i64,
        title: String,
        kind: MediaKind,
        hash: String,
        object_key: Option<String>,
        file_id: Option<i64>,
    },
    Settled {
        job: u64,
        attempt: u64,
    },
}

pub struct UploadStore {
    journal_path: PathBuf,
    records: Mutex<VecDeque<JournalRecord>>,
    duplicates: Mutex<Vec<DuplicateEntry>>,
    /// Identity claims of in-flight jobs in this run: `(title, kind, hash) -> job`.
    pending: Mutex<HashMap<(String, String, String), u64>>,
    seeder: Mutex<Option<DuplicateSeeder>>,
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
        let mut records = match File::open(&journal_path) {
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
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Create the journal private now so its mode and parent-dir
                // durability are fixed before the first append.
                create_private(&journal_path)?;
                VecDeque::new()
            }
            Err(_) => return Err(StoreError::Corrupt),
        };
        tighten_mode(&journal_path)?;
        // Compact settled pairs before any job id is reused this launch. A pair is
        // a committing record and a later settled record for the same job+attempt;
        // orphan settled records certify nothing and go too.
        let kept: VecDeque<JournalRecord> = records
            .iter()
            .enumerate()
            .filter(|(index, record)| !is_settled_pair_member(&records, *index, record))
            .map(|(_, record)| record.clone())
            .collect();
        if kept.len() != records.len() {
            rewrite_journal(&journal_path, &kept)?;
            records = kept;
        }
        Ok(Self {
            journal_path,
            records: Mutex::new(records),
            duplicates: Mutex::new(Vec::new()),
            pending: Mutex::new(HashMap::new()),
            seeder: Mutex::new(None),
            lookup,
        })
    }

    /// Seeds one duplicate-index entry (host/test input; production finding
    /// goes through the replica seeder below).
    pub fn register_duplicate(&self, entry: DuplicateEntry) {
        lock(&self.duplicates).push(entry);
    }

    /// Installs the replica duplicate seeder consulted on an index miss.
    pub fn set_duplicate_seeder(&self, seeder: Option<DuplicateSeeder>) {
        *lock(&self.seeder) = seeder;
    }

    fn identity(title: &str, kind: MediaKind, hash: &str) -> (String, String, String) {
        (title.to_owned(), kind_name(kind).to_owned(), hash.to_owned())
    }

    fn find_cached(&self, key: &DuplicateKey<'_>) -> Option<DuplicateMatch> {
        let duplicates = lock(&self.duplicates);
        let entry = duplicates
            .iter()
            .find(|entry| entry.title == key.title && entry.kind == key.kind && entry.hash == key.hash.as_str())?;
        let entry_key = entry
            .key
            .as_ref()
            .and_then(|key| Key::try_from_slice(key.as_bytes()).ok());
        Some(DuplicateMatch {
            file_id: entry.file_id,
            collection_id: entry.collection_id,
            key: entry_key,
        })
    }

    fn append(&self, record: &JournalRecord) -> Result<(), StoreError> {
        let mut line = serde_json::to_string(&record_json(record)).map_err(|_| StoreError::Corrupt)?;
        line.push('\n');
        // One `write_all` of the whole line under the records lock: concurrent finalizes
        // cannot interleave record bytes and tear a line the next open would reject.
        let mut records = lock(&self.records);
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&self.journal_path).map_err(|_| StoreError::Transient)?;
        file.write_all(line.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|_| StoreError::Transient)?;
        fsync_parent(&self.journal_path)?;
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
    /// without a lookup cannot name its id here, so it falls through to the transient
    /// path instead of guessing. The settled record must belong to the same attempt
    /// as the committing record, so one attempt's settlement never certifies another's.
    fn committed_link_id(&self, evidence: &CommitEvidenceRecord) -> Option<i64> {
        let expected = evidence.file_id?;
        let records = lock(&self.records);
        records.iter().enumerate().find_map(|(index, record)| {
            if !Self::matches(record, evidence) {
                return None;
            }
            let JournalRecord::Committing { job, attempt, .. } = record else {
                return None;
            };
            let settled = records.iter().skip(index + 1).any(|later| {
                matches!(later, JournalRecord::Settled { job: settled_job, attempt: settled_attempt }
                    if settled_job == job && settled_attempt == attempt)
            });
            settled.then_some(expected)
        })
    }

    fn has_committing(&self, evidence: &CommitEvidenceRecord) -> bool {
        lock(&self.records).iter().any(|record| Self::matches(record, evidence))
    }
}

impl Store for UploadStore {
    fn find_duplicate(&self, key: &DuplicateKey<'_>) -> Result<Option<DuplicateMatch>, StoreError> {
        if let Some(found) = self.find_cached(key) {
            return Ok(Some(found));
        }
        // Miss: the replica seeder decides (it runs on the upload worker during
        // the dedupe stage); a hit is cached for the rest of the run.
        let Some(seeded) = lock(&self.seeder).clone().and_then(|seeder| seeder(key)) else {
            return Ok(None);
        };
        lock(&self.duplicates).push(DuplicateEntry {
            title: key.title.to_owned(),
            kind: key.kind,
            hash: key.hash.as_str().to_owned(),
            file_id: seeded.file_id,
            collection_id: seeded.collection_id,
            key: seeded
                .key
                .as_ref()
                .map(|seeded_key| Key::from_bytes(*seeded_key.as_bytes())),
        });
        Ok(Some(seeded))
    }

    /// Atomic claim-or-find over the pending + duplicate maps (lock order
    /// pending → duplicates, shared with `note_committed`, so a commit's
    /// pending-removal and index-seeding are never observed half-applied).
    /// Memory only: the seeder already ran in `find_duplicate`.
    fn claim_duplicate(&self, job: JobId, key: &DuplicateKey<'_>) -> DedupeClaim {
        let mut pending = lock(&self.pending);
        let duplicates = lock(&self.duplicates);
        if let Some(entry) = duplicates
            .iter()
            .find(|entry| entry.title == key.title && entry.kind == key.kind && entry.hash == key.hash.as_str())
        {
            let entry_key = entry
                .key
                .as_ref()
                .and_then(|key| Key::try_from_slice(key.as_bytes()).ok());
            return DedupeClaim::Duplicate(DuplicateMatch {
                file_id: entry.file_id,
                collection_id: entry.collection_id,
                key: entry_key,
            });
        }
        let identity = Self::identity(key.title, key.kind, key.hash.as_str());
        match pending.get(&identity) {
            Some(owner) if *owner != job.get() => DedupeClaim::Waiting,
            _ => {
                pending.insert(identity, job.get());
                DedupeClaim::Fresh
            }
        }
    }

    fn note_committed(
        &self,
        title: &str,
        kind: MediaKind,
        hash: &DedupeHash,
        file_id: i64,
        collection_id: i64,
        key: Option<Key>,
    ) {
        // Same lock order as `claim_duplicate` (pending → duplicates) so the
        // removal and the seeding apply atomically to any concurrent claim.
        let mut pending = lock(&self.pending);
        let mut duplicates = lock(&self.duplicates);
        pending.remove(&Self::identity(title, kind, hash.as_str()));
        if let Some(entry) = duplicates
            .iter_mut()
            .find(|entry| entry.title == title && entry.kind == kind && entry.hash == hash.as_str())
        {
            entry.file_id = file_id;
            entry.collection_id = collection_id;
            entry.key = key;
        } else {
            duplicates.push(DuplicateEntry {
                title: title.to_owned(),
                kind,
                hash: hash.as_str().to_owned(),
                file_id,
                collection_id,
                key,
            });
        }
    }

    fn forget_job(&self, job: JobId) {
        lock(&self.pending).retain(|_, owner| *owner != job.get());
    }

    fn find_commit(&self, evidence: &CommitEvidenceRecord) -> Result<Option<i64>, StoreError> {
        // The authoritative lookup decides first and overrides the journal: a
        // settled pair must not certify a commit the server diff denies.
        if let Some(lookup) = &self.lookup {
            return lookup(evidence);
        }
        if let Some(file_id) = self.committed_link_id(evidence) {
            return Ok(Some(file_id));
        }
        if self.has_committing(evidence) {
            return Err(StoreError::Transient);
        }
        Ok(None)
    }

    fn journal(&self, entry: JournalEntry<'_>) -> Result<(), StoreError> {
        match entry {
            JournalEntry::Committing { job, attempt, evidence } => self.append(&JournalRecord::Committing {
                job: job.get(),
                attempt: attempt.number(),
                collection_id: evidence.collection_id,
                title: evidence.title.deref().to_owned(),
                kind: evidence.kind,
                hash: evidence.hash.as_str().to_owned(),
                object_key: evidence.object_key.as_ref().map(|key| key.deref().to_owned()),
                file_id: evidence.file_id,
            }),
            JournalEntry::Settled { job, attempt } => self.append(&JournalRecord::Settled {
                job: job.get(),
                attempt: attempt.number(),
            }),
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
            attempt,
            collection_id,
            title,
            kind,
            hash,
            object_key,
            file_id,
        } => serde_json::json!({
            "kind": "committing",
            "job": job,
            "attempt": attempt,
            "collectionID": collection_id,
            "title": title,
            "media": kind_name(*kind),
            "hash": hash,
            "objectKey": object_key,
            "fileID": file_id,
        }),
        JournalRecord::Settled { job, attempt } => serde_json::json!({
            "kind": "settled",
            "job": job,
            "attempt": attempt,
        }),
    }
}

fn parse_record(line: &str) -> Result<JournalRecord, StoreError> {
    let value: serde_json::Value = serde_json::from_str(line).map_err(|_| StoreError::Corrupt)?;
    match value.get("kind").and_then(serde_json::Value::as_str) {
        // A record without its attempt cannot be bound safely: fail closed.
        Some("settled") => {
            let job = value
                .get("job")
                .and_then(serde_json::Value::as_u64)
                .ok_or(StoreError::Corrupt)?;
            let attempt = value
                .get("attempt")
                .and_then(serde_json::Value::as_u64)
                .ok_or(StoreError::Corrupt)?;
            Ok(JournalRecord::Settled { job, attempt })
        }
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
                attempt: value
                    .get("attempt")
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

/// A settled-pair member: a committing record with a later settled record for the
/// same job+attempt, or a settled record belonging to such a committing record.
fn is_settled_pair_member(records: &VecDeque<JournalRecord>, index: usize, record: &JournalRecord) -> bool {
    match record {
        JournalRecord::Committing { job, attempt, .. } => records
            .iter()
            .skip(index + 1)
            .any(|later| matches!(later, JournalRecord::Settled { job: j, attempt: a } if j == job && a == attempt)),
        JournalRecord::Settled { job, attempt } => records.iter().enumerate().any(|(other, candidate)| {
            other < index
                && matches!(candidate, JournalRecord::Committing { job: j, attempt: a, .. } if j == job && a == attempt)
        }),
    }
}

/// Creates the journal 0600 and fsyncs its parent directory, so both the file and
/// its directory entry are durable before any record is appended.
fn create_private(path: &Path) -> Result<(), StoreError> {
    let mut options = OpenOptions::new();
    options.write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map_err(|_| StoreError::Transient)?;
    fsync_parent(path)
}

#[cfg(unix)]
fn tighten_mode(path: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|_| StoreError::Corrupt)
}

#[cfg(not(unix))]
fn tighten_mode(_path: &Path) -> Result<(), StoreError> {
    Ok(())
}

/// Fsyncs the parent directory (Unix), making a create/rename in it durable.
fn fsync_parent(path: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    {
        let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty());
        if let Some(parent) = parent {
            File::open(parent)
                .and_then(|dir| dir.sync_all())
                .map_err(|_| StoreError::Transient)?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Rewrites the journal with only `records` (temp file + fsync + rename + dir fsync).
fn rewrite_journal(path: &Path, records: &VecDeque<JournalRecord>) -> Result<(), StoreError> {
    let tmp = PathBuf::from(format!("{}.compact", path.display()));
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = (|| -> Result<(), StoreError> {
        let mut file = options.open(&tmp).map_err(|_| StoreError::Transient)?;
        for record in records {
            let mut line = serde_json::to_string(&record_json(record)).map_err(|_| StoreError::Corrupt)?;
            line.push('\n');
            file.write_all(line.as_bytes()).map_err(|_| StoreError::Transient)?;
        }
        file.sync_all().map_err(|_| StoreError::Transient)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return written;
    }
    std::fs::rename(&tmp, path).map_err(|_| StoreError::Transient)?;
    fsync_parent(path)
}
