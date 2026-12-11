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
    encrypted_key: String,
    key_nonce: String,
    metadata_data: String,
    metadata_header: String,
    file_header: String,
    magic: Option<serde_json::Value>,
    state: LibState,
    updation: i64,
    trashed_at: i64,
    delete_by: i64,
}

pub struct TrashLib {
    files: Vec<LibFile>,
    clock: i64,
}

impl TrashLib {
    pub fn new() -> Self {
        let collection_key =
            Key::try_from_slice(&COLLECTION_KEY).unwrap_or_else(|e| panic!("fixed collection key: {e:?}"));
        let file_key = Key::try_from_slice(&FILE_KEY).unwrap_or_else(|e| panic!("fixed file key: {e:?}"));
        let wrapped = secretbox::encrypt(&FILE_KEY, &collection_key);
        let mut files = Vec::new();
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
            files.push(LibFile {
                id: *id,
                encrypted_key: b64::encode(&wrapped.encrypted_data),
                key_nonce: b64::encode(wrapped.nonce.as_bytes()),
                metadata_data: b64::encode(&metadata_data),
                metadata_header: b64::encode(metadata_header.as_bytes()),
                file_header: b64::encode(file_header.as_bytes()),
                magic: None,
                state: LibState::Live,
                updation: 1_700_000_000_000_000 + (index as i64 + 1) * 1_000_000,
                trashed_at: 0,
                delete_by: 0,
            });
        }
        Self {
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
            "collectionID": 42,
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
            "pubMagicMetadata": null,
        })
    }
}

fn now_micros() -> i64 {
    crate::startup::wall_now().as_microsecond()
}

/// Files-diff page: every file changed since `since`, trashed and deleted ones as
/// `isDeleted` (how the server reports a membership deletion), so the replica drops
/// them from the files table and the timeline reload cannot resurrect them.
pub fn files_diff(lib: &Arc<Mutex<TrashLib>>, since: i64) -> String {
    let lib = lib.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let diff: Vec<serde_json::Value> = lib
        .files
        .iter()
        .filter(|f| f.updation > since)
        .map(TrashLib::file_json)
        .collect();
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
