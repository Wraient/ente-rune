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
    CreateFileRequest, LinkRequest, ObjectDescriptor, Transport, TransportError, UploadUrl, UploadUrlRequest,
};
use std::{io::Read, ops::Deref, time::Duration};

/// Desktop client package header (`web/packages/base/app.ts:50-53`).
pub const CLIENT_PACKAGE: &str = "io.ente.photos.desktop";
/// Largest accepted single-object PUT body. The runner's multipart threshold bounds real
/// bodies far below this; the cap only guards the buffered read.
pub const MAX_SINGLE_PUT_BYTES: u64 = 32 * 1024 * 1024;

pub struct HttpTransport {
    client: reqwest::blocking::Client,
    base: String,
    token: SecretString,
}

impl HttpTransport {
    pub fn new(endpoint: &str, token: SecretString) -> Result<Self, TransportError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|_| TransportError::Transient)?;
        Ok(Self {
            client,
            base: endpoint.trim_end_matches('/').to_owned(),
            token,
        })
    }

    fn authed(&self, request: reqwest::blocking::RequestBuilder) -> reqwest::blocking::RequestBuilder {
        request
            .header("X-Auth-Token", self.token.deref())
            .header("X-Client-Package", CLIENT_PACKAGE)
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
        let response = self
            .public(self.client.put(url))
            .body(bytes)
            .send()
            .map_err(|_| TransportError::Transient)?;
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
