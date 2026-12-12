//! Stateful Trash/Archive library for the desktop mock (`MockSync::TrashLibrary`,
//! `--mock-trash`): three owned photos in album 42 served through the collections and
//! trash diffs, with the mutation endpoints the engine posts to (`/files/trash`,
//! `/trash/delete`, `/trash/empty`, `/collections/restore-files`,
//! `/files/magic-metadata`) mutating mock state so the next sync reconciles exactly as
//! against the real service. File envelopes reuse the T1 test world's shape
//! (`crates/ente-sync/src/mutate_tests.rs`): one fixed collection key (album 42's
//! `[3u8; 32]`, wrapped under the account master in `mock_accounts_tests`) and one
//! fixed file key, so opened keys and re-wraps round-trip through the real engine.

use std::sync::{Arc, Mutex};

use ente_core::b64;
use ente_core::crypto::{Key, blob, secretbox};

/// Collection 42's key, matching the mock album's wrap in `mock_accounts_tests`.
const COLLECTION_KEY: [u8; 32] = [3u8; 32];
/// One fixed file key for every mock file (test fixture only).
const FILE_KEY: [u8; 32] = [5u8; 32];
/// Microseconds in 30 days: the server-side trash retention the journey asserts.
const RETENTION_MICROS: i64 = 30 * 86_400_000_000;

#[derive(Clone, Copy, PartialEq)]
enum LibState {
    Live,
    Trashed,
    Deleted,
}

struct LibFile {
    id: i64,
    /// The collection holding this file's one membership (the mock models a
    /// single membership per file; a move swaps it, leaving a removal stamp).
    collection_id: i64,
    /// Past memberships this file left, as (collection, updation stamp): the
    /// per-collection diffs report each as `isDeleted` in the old collection,
    /// exactly how the service reports a moved-away membership.
    removals: Vec<(i64, i64)>,
    encrypted_key: String,
    key_nonce: String,
    metadata_data: String,
    metadata_header: String,
    file_header: String,
    pub_magic: serde_json::Value,
    magic: Option<serde_json::Value>,
    state: LibState,
    updation: i64,
    trashed_at: i64,
    delete_by: i64,
}

pub struct TrashLib {
    files: Vec<LibFile>,
    /// Collection envelopes served by the v2 list/diff, album 42 seeded by the
    /// caller plus any `POST /collections` creation (the hide flow's
    /// default-hidden album, H3).
    collections: Vec<serde_json::Value>,
    next_collection: i64,
    /// Move attempts still forced to fail, per file id (H3 failure-journey
    /// fixture: file 101 fails its first two moves, then succeeds).
    fail_moves: Vec<(i64, u32)>,
    clock: i64,
}

impl TrashLib {
    pub fn new(album42: serde_json::Value) -> Self {
        let collection_key =
            Key::try_from_slice(&COLLECTION_KEY).unwrap_or_else(|e| panic!("fixed collection key: {e:?}"));
        let file_key = Key::try_from_slice(&FILE_KEY).unwrap_or_else(|e| panic!("fixed file key: {e:?}"));
        let wrapped = secretbox::encrypt(&FILE_KEY, &collection_key);
        let mut files = Vec::new();
        // Captions in public magic metadata, so the same library also serves the
        // search journey (`--mock-search`): `beach` finds 101+103, `mountain` 102.
        let captions = ["beach sunset", "mountain hike", "beach picnic"];
        for (index, id) in [101_i64, 102, 103].iter().enumerate() {
            let plain = serde_json::json!({
                "title": format!("Trash photo {id}"),
                // One shared creation instant: a single gallery day-row, all mounted.
                "creationTime": 1_700_000_000_000_000_i64,
            })
            .to_string();
            let metadata = blob::encrypt(plain.as_bytes(), &file_key).unwrap_or_else(|e| panic!("fixture blob: {e:?}"));
            let file_blob = blob::encrypt(&[], &file_key).unwrap_or_else(|e| panic!("fixture blob: {e:?}"));
            let (metadata_data, metadata_header) = (metadata.encrypted_data, metadata.decryption_header);
            let file_header = file_blob.decryption_header;
            let caption_json = serde_json::json!({ "caption": captions[index] }).to_string();
            let caption_blob = blob::encrypt(caption_json.as_bytes(), &file_key)
                .unwrap_or_else(|e| panic!("fixture caption blob: {e:?}"));
            files.push(LibFile {
                id: *id,
                collection_id: 42,
                removals: Vec::new(),
                encrypted_key: b64::encode(&wrapped.encrypted_data),
                key_nonce: b64::encode(wrapped.nonce.as_bytes()),
                metadata_data: b64::encode(&metadata_data),
                metadata_header: b64::encode(metadata_header.as_bytes()),
                file_header: b64::encode(file_header.as_bytes()),
                pub_magic: serde_json::json!({
                    "data": b64::encode(&caption_blob.encrypted_data),
                    "header": b64::encode(caption_blob.decryption_header.as_bytes()),
                }),
                magic: None,
                state: LibState::Live,
                updation: 1_700_000_000_000_000 + (index as i64 + 1) * 1_000_000,
                trashed_at: 0,
                delete_by: 0,
            });
        }
        Self {
            collections: vec![album42],
            next_collection: 43,
            fail_moves: vec![(101, 2)],
            clock: 1_700_000_003_000_000,
            files,
        }
    }

    fn bump(&mut self) -> i64 {
        self.clock += 1_000_000;
        self.clock
    }

    fn file_json(file: &LibFile) -> serde_json::Value {
        serde_json::json!({
            "id": file.id,
            "collectionID": file.collection_id,
            "ownerID": 77,
            "encryptedKey": file.encrypted_key,
            "keyDecryptionNonce": file.key_nonce,
            "file": {"decryptionHeader": file.file_header},
            "metadata": {
                "encryptedData": file.metadata_data,
                "decryptionHeader": file.metadata_header,
            },
            "isDeleted": file.state != LibState::Live,
            "updationTime": file.updation,
            "magicMetadata": file.magic,
            "pubMagicMetadata": file.pub_magic,
        })
    }
}

fn now_micros() -> i64 {
    crate::startup::wall_now().as_microsecond()
}

/// Collections page: every envelope changed since `since` (album 42 once, plus
/// a created default-hidden album at its creation stamp).
pub fn collections_page(lib: &Arc<Mutex<TrashLib>>, since: i64) -> String {
    let lib = lib.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let collections: Vec<serde_json::Value> = lib
        .collections
        .iter()
        .filter(|c| c["updationTime"].as_i64().unwrap_or(0) > since)
        .cloned()
        .collect();
    serde_json::json!({ "collections": collections }).to_string()
}

/// Files-diff page for one collection: its current members changed since
/// `since` (trashed/deleted ones as `isDeleted`, how the server reports a
/// membership deletion, so the replica drops them and the timeline reload
/// cannot resurrect them), plus stamp entries for memberships moved or
/// removed out of it, also as `isDeleted`.
pub fn files_diff(lib: &Arc<Mutex<TrashLib>>, collection_id: i64, since: i64) -> String {
    let lib = lib.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut diff: Vec<serde_json::Value> = Vec::new();
    for file in &lib.files {
        for (from, at) in &file.removals {
            if *from == collection_id && *at > since {
                let mut entry = TrashLib::file_json(file);
                entry["collectionID"] = serde_json::json!(collection_id);
                entry["isDeleted"] = serde_json::json!(true);
                entry["updationTime"] = serde_json::json!(at);
                diff.push(entry);
            }
        }
        if file.collection_id == collection_id && file.updation > since {
            diff.push(TrashLib::file_json(file));
        }
    }
    serde_json::json!({ "diff": diff, "hasMore": false }).to_string()
}

/// Trash-diff page: one entry per transition since `since` for ever-trashed files.
pub fn trash_diff(lib: &Arc<Mutex<TrashLib>>, since: i64) -> String {
    let lib = lib.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let diff: Vec<serde_json::Value> = lib
        .files
        .iter()
        .filter(|f| f.trashed_at > 0 && f.updation > since)
        .map(|f| {
            serde_json::json!({
                "file": TrashLib::file_json(f),
                "isDeleted": f.state == LibState::Deleted,
                "isRestored": f.state == LibState::Live,
                "deleteBy": f.delete_by,
                "createdAt": f.trashed_at,
                "updatedAt": f.updation,
            })
        })
        .collect();
    serde_json::json!({ "diff": diff, "hasMore": false }).to_string()
}

/// Mutation endpoints: apply the posted transition and answer `200 {}` so the engine's
/// reconcile sync observes it through the diffs above. Unknown routes fall through.
pub fn mutate(lib: &Arc<Mutex<TrashLib>>, method: &str, path: &str, payload: &str) -> Option<(&'static str, String)> {
    let body: serde_json::Value = serde_json::from_str(payload).unwrap_or(serde_json::Value::Null);
    let mut lib = lib.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match (method, path) {
        ("PUT", "/collections/magic-metadata") => {
            let at = lib.bump();
            let album = lib.collections.iter_mut().find(|album| album["id"] == body["id"])?;
            album["magicMetadata"] = body["magicMetadata"].clone();
            album["updationTime"] = at.into();
            Some(("200 OK", "{}".to_string()))
        }
        ("POST", "/files/trash") => {
            let items = body["items"].as_array().cloned().unwrap_or_default();
            for item in &items {
                let Some(id) = item["fileID"].as_i64() else { continue };
                let at = lib.bump();
                if let Some(file) = lib.files.iter_mut().find(|f| f.id == id && f.state == LibState::Live) {
                    file.state = LibState::Trashed;
                    file.trashed_at = at;
                    file.updation = at;
                    file.delete_by = now_micros() + RETENTION_MICROS;
                }
            }
            Some(("200 OK", "{}".to_string()))
        }
        ("POST", "/trash/delete") => {
            let ids = body["fileIDs"].as_array().cloned().unwrap_or_default();
            for value in &ids {
                let Some(id) = value.as_i64() else { continue };
                let at = lib.bump();
                if let Some(file) = lib
                    .files
                    .iter_mut()
                    .find(|f| f.id == id && f.state == LibState::Trashed)
                {
                    file.state = LibState::Deleted;
                    file.updation = at;
                }
            }
            Some(("200 OK", "{}".to_string()))
        }
        ("POST", "/trash/empty") => {
            let cutoff = body["lastUpdatedAt"].as_i64().unwrap_or(0);
            let mut stamps = Vec::new();
            for file in &lib.files {
                if file.state == LibState::Trashed && file.trashed_at <= cutoff {
                    stamps.push(file.id);
                }
            }
            for id in stamps {
                let at = lib.bump();
                if let Some(file) = lib.files.iter_mut().find(|f| f.id == id) {
                    file.state = LibState::Deleted;
                    file.updation = at;
                }
            }
            Some(("200 OK", "{}".to_string()))
        }
        ("POST", "/collections/restore-files") => {
            let items = body["files"].as_array().cloned().unwrap_or_default();
            for item in &items {
                let Some(id) = item["id"].as_i64() else { continue };
                let at = lib.bump();
                if let Some(file) = lib
                    .files
                    .iter_mut()
                    .find(|f| f.id == id && f.state == LibState::Trashed)
                {
                    file.state = LibState::Live;
                    if let Some(key) = item["encryptedKey"].as_str() {
                        file.encrypted_key = key.to_string();
                    }
                    if let Some(nonce) = item["keyDecryptionNonce"].as_str() {
                        file.key_nonce = nonce.to_string();
                    }
                    file.updation = at;
                }
            }
            Some(("200 OK", "{}".to_string()))
        }
        // `POST /collections` (`collection.ts:89-117`): the hide flow's
        // find-or-create of the default-hidden album. The mock stores the
        // posted envelope verbatim (key wrapped under the master, name and
        // magic under the new key) under a fresh id and serves it on the next
        // collections sync, so the engine opens the same key it generated.
        ("POST", "/collections") => {
            // Admission bound for the mock's retained envelopes (entries);
            // the journeys create at most one.
            if lib.collections.len() >= 16 {
                return Some(("400 Bad Request", "{\"code\":\"BAD_REQUEST\"}".to_string()));
            }
            let at = lib.bump();
            let id = lib.next_collection;
            lib.next_collection += 1;
            let envelope = serde_json::json!({
                "id": id,
                "owner": {"id": 77},
                "type": body["type"].clone(),
                "encryptedKey": body["encryptedKey"].clone(),
                "keyDecryptionNonce": body["keyDecryptionNonce"].clone(),
                "encryptedName": body["encryptedName"].clone(),
                "nameDecryptionNonce": body["nameDecryptionNonce"].clone(),
                "magicMetadata": body["magicMetadata"].clone(),
                "updationTime": at,
            });
            lib.collections.push(envelope.clone());
            Some(("200 OK", serde_json::json!({ "collection": envelope }).to_string()))
        }
        // `POST /collections/move-files` (`collection.ts:447`): each file's
        // membership swaps to the destination with the engine's re-wrapped key.
        ("POST", "/collections/move-files") => {
            // Forced transient failures (fixture file 101, twice): the whole
            // batch fails before any membership moves, as a server error would.
            let items_probe = body["files"].as_array().cloned().unwrap_or_default();
            for item in &items_probe {
                let Some(id) = item["id"].as_i64() else { continue };
                if let Some((_, left)) = lib.fail_moves.iter_mut().find(|(fid, _)| *fid == id)
                    && *left > 0
                {
                    *left -= 1;
                    return Some(("500 Internal Server Error", "{\"code\":\"INTERNAL\"}".to_string()));
                }
            }
            let from = body["fromCollectionID"].as_i64().unwrap_or(0);
            let to = body["toCollectionID"].as_i64().unwrap_or(0);
            let items = body["files"].as_array().cloned().unwrap_or_default();
            for item in &items {
                let Some(id) = item["id"].as_i64() else { continue };
                let at = lib.bump();
                if let Some(file) = lib
                    .files
                    .iter_mut()
                    .find(|f| f.id == id && f.state == LibState::Live && f.collection_id == from)
                {
                    file.removals.push((from, at));
                    file.collection_id = to;
                    if let Some(key) = item["encryptedKey"].as_str() {
                        file.encrypted_key = key.to_string();
                    }
                    if let Some(nonce) = item["keyDecryptionNonce"].as_str() {
                        file.key_nonce = nonce.to_string();
                    }
                    file.updation = at;
                }
            }
            Some(("200 OK", "{}".to_string()))
        }
        // `POST /collections/v3/remove-files` (`collection.ts:916`): a shared
        // source's membership is removed (the mock's one membership leaves
        // with it, reported `isDeleted` on that collection's next diff).
        ("POST", "/collections/v3/remove-files") => {
            let from = body["collectionID"].as_i64().unwrap_or(0);
            let ids = body["fileIDs"].as_array().cloned().unwrap_or_default();
            for value in &ids {
                let Some(id) = value.as_i64() else { continue };
                let at = lib.bump();
                if let Some(file) = lib
                    .files
                    .iter_mut()
                    .find(|f| f.id == id && f.state == LibState::Live && f.collection_id == from)
                {
                    file.removals.push((from, at));
                    file.collection_id = 0;
                    file.updation = at;
                }
            }
            Some(("200 OK", "{}".to_string()))
        }
        ("PUT", "/files/magic-metadata") => {
            let list = body["metadataList"].as_array().cloned().unwrap_or_default();
            for item in &list {
                let Some(id) = item["id"].as_i64() else { continue };
                let at = lib.bump();
                if let Some(file) = lib.files.iter_mut().find(|f| f.id == id) {
                    file.magic = Some(item["magicMetadata"].clone());
                    file.updation = at;
                }
            }
            Some(("200 OK", "{}".to_string()))
        }
        _ => None,
    }
}
