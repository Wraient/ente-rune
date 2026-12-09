//! Production HTTP transport for the upload runner seams.
//!
//! Wire shapes follow the official app at ref `82415edd33928745d9b0ac1b2eccbe6755d7ee7d`:
//! upload URLs `web/packages/gallery/services/upload/remote.ts:21-55`, signed PUT
//! `remote.ts:154-168`, file create `remote.ts:265-301`, and `/collections/add-files`
//! `web/packages/new/photos/services/collection.ts:394-413` with item keys from
//! `collection.ts:768-779`. The official app appends a `?ts=` cache-buster to API URLs
//! (`remote.ts:47`); it carries no semantics, so this adapter omits it rather than reading
//! the wall clock. Single-object PUTs are bounded: the runner refuses five or more crypto
//! chunks (multipart is a later slice), and this adapter reads at most
//! [`MAX_SINGLE_PUT_BYTES`] so a spool body can never grow memory without bound.
use ente_core::{b64, crypto::SecretString};
use ente_upload::{
    CommitEvidenceRecord, CreateFileRequest, LinkRequest, ObjectDescriptor, Transport, TransportError, UploadUrl,
    UploadUrlRequest,
};
use std::{io::Read, ops::Deref, time::Duration};

/// Total timeout for authenticated API calls (small bodies, fixed bound fine).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
/// PUT stall bound: `PUT_STALL_BASE` plus one second per `PUT_MIN_RATE` bytes
/// (16 KiB/s floor: a 16 MiB object gets ~18 minutes, so even a ~0.8 Mbps
/// uplink that keeps progressing never hits it; only a silent peer does).
/// Reqwest's blocking builder exposes no read-idle timeout, and its async
/// `read_timeout` is anchored at request start while the body uploads, so a
/// fixed idle value would abort slow-but-progressing transfers. The scaled
/// bound instead only fires when a transfer makes no completion progress at
/// the minimum rate: a peer that stops responding fails within the bound as
/// retryable `Transient` instead of pinning an upload worker forever.
const PUT_STALL_BASE: Duration = Duration::from_secs(60);
const PUT_MIN_RATE: u64 = 16 * 1024;
/// Hard bound on collection-diff pages one reconciliation lookup will walk.
const MAX_DIFF_PAGES: usize = 32;

/// `POST /collections` payload, already secretbox-encrypted by the caller:
/// the collection key under the master key and the album name under the
/// collection key (`collection.ts:89-105` at ref `82415edd`).
pub(crate) struct CreateCollectionRequest {
    pub encrypted_key: Vec<u8>,
    pub key_nonce: Vec<u8>,
    pub encrypted_name: Vec<u8>,
    pub name_nonce: Vec<u8>,
}

/// Desktop client package header (`web/packages/base/app.ts:50-53`).
pub const CLIENT_PACKAGE: &str = "io.ente.photos.desktop";
/// Largest accepted single-object PUT body. The runner's multipart threshold bounds real
/// bodies far below this; the cap only guards the buffered read.
pub const MAX_SINGLE_PUT_BYTES: u64 = 32 * 1024 * 1024;

pub struct HttpTransport {
    client: reqwest::blocking::Client,
    base: String,
    token: SecretString,
    put_base: Duration,
    put_min_rate: u64,
}

impl HttpTransport {
    pub fn new(endpoint: &str, token: SecretString) -> Result<Self, TransportError> {
        Self::with_put_stall(endpoint, token, Duration::from_secs(30), PUT_STALL_BASE, PUT_MIN_RATE)
    }

    /// Transport with explicit connect/stall bounds (stall tests use tiny values).
    pub fn with_put_stall(
        endpoint: &str,
        token: SecretString,
        connect: Duration,
        put_base: Duration,
        put_min_rate: u64,
    ) -> Result<Self, TransportError> {
        // Build the blocking client on a plain thread, never on the engine's
        // async loop: reqwest's blocking build spawns its own runtime thread
        // and its wait drops a blocking-pool handle, which panics when that
        // drop happens inside a runtime context (the runner constructs the
        // pump lazily from its async loop on the first upload command). The
        // client keeps serving pool workers unchanged afterwards, and its
        // drop (channel close + thread join) is safe from any context.
        let client = std::thread::Builder::new()
            .name("ente-upload-transport".to_string())
            .spawn(move || reqwest::blocking::Client::builder().connect_timeout(connect).build())
            .map_err(|_| TransportError::Transient)?
            .join()
            .map_err(|_| TransportError::Transient)?
            .map_err(|_| TransportError::Transient)?;
        Ok(Self {
            client,
            base: endpoint.trim_end_matches('/').to_owned(),
            token,
            put_base,
            put_min_rate: put_min_rate.max(1),
        })
    }

    fn put_stall_bound(&self, length: u64) -> Duration {
        self.put_base + Duration::from_secs(length / self.put_min_rate)
    }

    fn authed(&self, request: reqwest::blocking::RequestBuilder) -> reqwest::blocking::RequestBuilder {
        request
            .header("X-Auth-Token", self.token.deref())
            .header("X-Client-Package", CLIENT_PACKAGE)
            .timeout(REQUEST_TIMEOUT)
    }

    /// Authoritative reconciliation: walks the collection diff
    /// (`/collections/v2/diff`, `web/packages/new/photos/services/collection.ts:314-322`
    /// at ref `82415edd`) and reports the committed file id for `evidence` — by file
    /// id for a link, by object key for a create. `Ok(None)` means the full diff was
    /// read and nothing matched; every failure is `Err(Transient)` so callers never
    /// certify absence from an inconclusive check.
    pub fn committed_file(&self, evidence: &CommitEvidenceRecord) -> Result<Option<i64>, TransportError> {
        let object_key = evidence.object_key.as_ref().map(|key| key.deref().to_owned());
        if evidence.file_id.is_none() && object_key.is_none() {
            return Err(TransportError::Transient);
        }
        let mut since: i64 = 0;
        for _ in 0..MAX_DIFF_PAGES {
            let path = format!(
                "/collections/v2/diff?collectionID={}&sinceTime={since}",
                evidence.collection_id
            );
            let response = self
                .authed(self.client.get(self.url(&path)))
                .send()
                .map_err(|_| TransportError::Transient)?;
            ensure_ok(response.status(), false).map_err(|_| TransportError::Transient)?;
            let text = response.text().map_err(|_| TransportError::Transient)?;
            let parsed: serde_json::Value = serde_json::from_str(&text).map_err(|_| TransportError::Transient)?;
            let Some(diff) = parsed.get("diff").and_then(serde_json::Value::as_array) else {
                return Err(TransportError::Transient);
            };
            let mut page_max = since;
            for entry in diff {
                if let Some(updated) = entry.get("updationTime").and_then(serde_json::Value::as_i64) {
                    page_max = page_max.max(updated);
                }
                let deleted = entry
                    .get("isDeleted")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
                    || entry
                        .pointer("/metadata/encryptedData")
                        .and_then(serde_json::Value::as_str)
                        == Some("-");
                if deleted {
                    continue;
                }
                let id = entry.get("id").and_then(serde_json::Value::as_i64);
                if let (Some(want), Some(id)) = (evidence.file_id, id)
                    && want == id
                {
                    return Ok(Some(id));
                }
                if let (Some(key), Some(id)) = (&object_key, id)
                    && entry.pointer("/file/objectKey").and_then(serde_json::Value::as_str) == Some(key.as_str())
                {
                    return Ok(Some(id));
                }
            }
            since = page_max;
            if !parsed
                .get("hasMore")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                return Ok(None);
            }
        }
        Err(TransportError::Transient)
    }

    /// Creates an album collection (`collection.ts:89-117,158-168` at ref
    /// `82415edd`): `POST /collections` with the encrypted key/name pair and
    /// `type: "album"`, answering the new collection id. The 300 s API
    /// timeout in [`Self::authed`] is far too long for a picker interaction,
    /// so this one-shot call bounds itself at 30 s.
    pub(crate) fn create_collection(&self, request: &CreateCollectionRequest) -> Result<i64, TransportError> {
        let body = serde_json::json!({
            "encryptedKey": b64::encode(&request.encrypted_key),
            "keyDecryptionNonce": b64::encode(&request.key_nonce),
            "encryptedName": b64::encode(&request.encrypted_name),
            "nameDecryptionNonce": b64::encode(&request.name_nonce),
            "type": "album",
        });
        let response = self
            .authed(self.client.post(self.url("/collections")))
            .timeout(Duration::from_secs(30))
            .json(&body)
            .send()
            .map_err(|_| TransportError::Transient)?;
        ensure_ok(response.status(), false)?;
        let text = response.text().map_err(|_| TransportError::Transient)?;
        let parsed: serde_json::Value = serde_json::from_str(&text).map_err(|_| TransportError::Transient)?;
        parsed
            .pointer("/collection/id")
            .and_then(serde_json::Value::as_i64)
            .ok_or(TransportError::Transient)
    }

    fn public(&self, request: reqwest::blocking::RequestBuilder) -> reqwest::blocking::RequestBuilder {
        request.header("X-Client-Package", CLIENT_PACKAGE)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
}

impl std::fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTransport")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

/// Status mapping owned by the adapter (`upload-service.ts:1667-1685`): 401 authentication,
/// 402/426 quota, 413 unsupported, 429/5xx transient. A committing call (create/link) maps
/// network failure and 5xx to `Uncertain`, because the request may have landed.
fn ensure_ok(status: reqwest::StatusCode, committing: bool) -> Result<(), TransportError> {
    if status.is_success() {
        return Ok(());
    }
    Err(match status.as_u16() {
        401 => TransportError::Authentication,
        402 | 426 => TransportError::Quota,
        413 => TransportError::Unsupported,
        429 => TransportError::Transient,
        500..=599 if committing => TransportError::Uncertain,
        500..=599 => TransportError::Transient,
        400..=499 => TransportError::Rejected,
        _ => TransportError::Transient,
    })
}

fn object_json(descriptor: &ObjectDescriptor) -> serde_json::Value {
    serde_json::json!({
        "objectKey": descriptor.object_key.deref(),
        "decryptionHeader": descriptor.header.deref(),
        "size": descriptor.size,
    })
}

fn parse_object_url(body: &serde_json::Value) -> Result<UploadUrl, TransportError> {
    let object_key = body
        .get("objectKey")
        .and_then(serde_json::Value::as_str)
        .ok_or(TransportError::Transient)?;
    let url = body
        .get("url")
        .and_then(serde_json::Value::as_str)
        .ok_or(TransportError::Transient)?;
    Ok(UploadUrl {
        object_key: SecretString::new(object_key.to_owned()),
        url: SecretString::new(url.to_owned()),
    })
}

impl Transport for HttpTransport {
    fn upload_url(&self, request: UploadUrlRequest) -> Result<UploadUrl, TransportError> {
        if let Some(content_md5) = &request.content_md5 {
            // Checksum-protected uploads (`remote.ts:40-55`).
            let body = serde_json::json!({
                "contentLength": request.content_length,
                "contentMD5": content_md5.deref(),
            });
            let response = self
                .authed(self.client.post(self.url("/files/upload-url")))
                .json(&body)
                .send()
                .map_err(|_| TransportError::Transient)?;
            ensure_ok(response.status(), false)?;
            let text = response.text().map_err(|_| TransportError::Transient)?;
            let parsed: serde_json::Value = serde_json::from_str(&text).map_err(|_| TransportError::Transient)?;
            parse_object_url(&parsed)
        } else {
            // Pooled URLs when checksums are off (`remote.ts:21-35`,
            // `upload-service.ts:1338-1377`); one at a time here.
            let response = self
                .authed(self.client.get(self.url("/files/upload-urls?count=1")))
                .send()
                .map_err(|_| TransportError::Transient)?;
            ensure_ok(response.status(), false)?;
            let text = response.text().map_err(|_| TransportError::Transient)?;
            let parsed: serde_json::Value = serde_json::from_str(&text).map_err(|_| TransportError::Transient)?;
            let first = parsed
                .get("urls")
                .and_then(serde_json::Value::as_array)
                .and_then(|urls| urls.first())
                .ok_or(TransportError::Transient)?;
            parse_object_url(first)
        }
    }

    fn put(&self, url: &str, length: u64, body: &mut dyn Read) -> Result<(), TransportError> {
        if length > MAX_SINGLE_PUT_BYTES {
            return Err(TransportError::Unsupported);
        }
        let mut bytes = Vec::with_capacity(length as usize);
        body.take(length + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| TransportError::Transient)?;
        if bytes.len() as u64 != length {
            return Err(TransportError::Transient);
        }
        // Checksum-protected PUT (`remote.ts:158-169`): the Content-MD5 of the
        // exact buffered bytes, matching the MD5 the URL fetch declared.
        let content_md5 = ente_upload::content_md5_base64(&bytes);
        let response = self
            .public(self.client.put(url))
            .header("Content-MD5", content_md5)
            .timeout(self.put_stall_bound(length))
            .body(bytes)
            .send()
            .map_err(|_| TransportError::Transient)?;
        // An expired signed URL answers 403: the runner refreshes the URL and
        // replays the same spool ciphertext instead of failing the upload.
        if response.status().as_u16() == 403 {
            return Err(TransportError::Expired);
        }
        ensure_ok(response.status(), false)
    }

    fn create_file(&self, request: CreateFileRequest) -> Result<i64, TransportError> {
        let mut body = serde_json::json!({
            "collectionID": request.collection_id,
            "encryptedKey": request.encrypted_key.deref(),
            "keyDecryptionNonce": request.key_nonce.deref(),
            "file": object_json(&request.file),
            "thumbnail": object_json(&request.thumbnail),
            "metadata": {
                "encryptedData": b64::encode(&request.metadata.data),
                "decryptionHeader": request.metadata.header.deref(),
            },
        });
        if let Some(public) = &request.public_metadata {
            body["pubMagicMetadata"] = serde_json::json!({
                "version": public.version,
                "count": public.count,
                "data": b64::encode(&public.data),
                "header": public.header.deref(),
            });
        }
        let response = self
            .authed(self.client.post(self.url("/files")))
            .json(&body)
            .send()
            .map_err(|_| TransportError::Uncertain)?;
        ensure_ok(response.status(), true)?;
        let text = response.text().map_err(|_| TransportError::Uncertain)?;
        let parsed: serde_json::Value = serde_json::from_str(&text).map_err(|_| TransportError::Uncertain)?;
        // A 200 we cannot read still committed remotely; surface it as uncertain so the
        // runner reconciles instead of assuming absence.
        parsed
            .get("id")
            .and_then(serde_json::Value::as_i64)
            .ok_or(TransportError::Uncertain)
    }

    fn link_file(&self, request: LinkRequest) -> Result<(), TransportError> {
        let body = serde_json::json!({
            "collectionID": request.collection_id,
            "files": [{
                "id": request.file_id,
                "encryptedKey": request.encrypted_key.deref(),
                "keyDecryptionNonce": request.key_nonce.deref(),
            }],
        });
        let response = self
            .authed(self.client.post(self.url("/collections/add-files")))
            .json(&body)
            .send()
            .map_err(|_| TransportError::Uncertain)?;
        ensure_ok(response.status(), true)
    }
}
