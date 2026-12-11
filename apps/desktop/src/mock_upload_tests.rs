//! Stateful upload-album record for the desktop mock (`MockSync::UploadAlbum`,
//! `--mock-album`): the upload object routes, plus every file created through
//! `POST /files` echoed back on the next files diff, exactly as the real service
//! returns the created record (the client's own envelope plus the server-assigned
//! id, owner and updation time). This is what lets a post-upload sync bring the
//! photo into the open window's All; before it, the mock persisted nothing and
//! every diff answered empty.

use std::sync::{Arc, Mutex};

/// Updation times for created files: after the mock album's own updation time
/// (`1_700_000_000_000_000` in `mock_accounts_tests`), spaced one second apart.
const CREATED_BASE: i64 = 1_700_000_100_000_000;

pub struct UploadLib {
    endpoint: String,
    files: Vec<serde_json::Value>,
    seq: u64,
    next_object: u64,
    next_file: i64,
}

impl UploadLib {
    pub fn new(endpoint: String) -> Self {
        Self {
            endpoint,
            files: Vec::new(),
            seq: 0,
            next_object: 1,
            next_file: 9001,
        }
    }

    fn object_url(&mut self) -> (String, String) {
        let n = self.next_object;
        self.next_object += 1;
        (format!("obj-{n}"), format!("{}/objects/obj-{n}", self.endpoint))
    }

    /// Record one created file from its `POST /files` payload under the
    /// server-assigned id.
    fn record(&mut self, id: i64, payload: &str) {
        self.seq += 1;
        let mut stored: serde_json::Value = serde_json::from_str(payload).unwrap_or_default();
        stored["id"] = serde_json::json!(id);
        stored["ownerID"] = serde_json::json!(77);
        stored["isDeleted"] = serde_json::json!(false);
        stored["updationTime"] = serde_json::json!(CREATED_BASE + self.seq as i64 * 1_000_000);
        stored["magicMetadata"] = serde_json::Value::Null;
        if stored.get("pubMagicMetadata").is_none() {
            stored["pubMagicMetadata"] = serde_json::Value::Null;
        }
        self.files.push(stored);
    }
}

/// Upload endpoints: mint object urls, accept object puts, create and link files.
/// Unknown routes fall through.
pub fn upload_route(
    lib: &Arc<Mutex<UploadLib>>,
    method: &str,
    path: &str,
    payload: &str,
) -> Option<(&'static str, String)> {
    let mut lib = lib.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match (method, path) {
        ("GET", "/files/upload-urls") => {
            let (key, url) = lib.object_url();
            Some((
                "200 OK",
                serde_json::json!({"urls": [{"objectKey": key, "url": url}]}).to_string(),
            ))
        }
        ("POST", "/files/upload-url") => {
            let (key, url) = lib.object_url();
            Some(("200 OK", serde_json::json!({"objectKey": key, "url": url}).to_string()))
        }
        ("POST", "/files") => {
            let id = lib.next_file;
            lib.next_file += 1;
            lib.record(id, payload);
            Some(("200 OK", serde_json::json!({"id": id}).to_string()))
        }
        ("POST", "/collections/add-files") => Some(("200 OK", "{}".to_string())),
        ("PUT", p) if p.starts_with("/objects/") => Some(("200 OK", "{}".to_string())),
        _ => None,
    }
}

/// Files-diff page: every created file changed since `since`.
pub fn files_diff(lib: &Arc<Mutex<UploadLib>>, since: i64) -> String {
    let lib = lib.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let diff: Vec<serde_json::Value> = lib
        .files
        .iter()
        .filter(|f| f["updationTime"].as_i64().unwrap_or(0) > since)
        .cloned()
        .collect();
    serde_json::json!({ "diff": diff, "hasMore": false }).to_string()
}
