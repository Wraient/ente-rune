//! Full-file fetch; invoked on the engine's bounded blocking pool so filesystem
//! writes and streaming decryption never block its command dispatcher.
use crate::{
    lock, media,
    session::Client,
    viewer_execution::{FetchProgress, FetchedFile, PlaintextReservation, ViewerFailure},
};
use ente_core::{
    b64,
    crypto::{Error as CryptoError, Header, stream::DecryptingWriter},
};
use ente_store::Store;
use futures_util::StreamExt;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

// The codec accepts 128 MiB encoded inputs. One extra MiB accommodates
// secretstream framing; streaming plaintext never exceeds ciphertext length.
pub(crate) const MAX_FETCH_BYTES: u64 = ente_media::full::MAX_FULL_BYTES as u64 + 1024 * 1024;
// Signed download URLs are short JSON; nothing legitimate approaches this.
pub(crate) const MAX_LOOKUP_BYTES: u64 = 64 * 1024;

pub(crate) async fn fetch(
    session: Arc<Client>,
    store: Arc<Mutex<Store>>,
    cache: PathBuf,
    ticket: crate::ViewerTicket,
    progress: watch::Sender<FetchProgress>,
    limit: u64,
    reservation: Option<PlaintextReservation>,
) -> Result<FetchedFile, ViewerFailure> {
    fn error(_: impl std::fmt::Display) -> ViewerFailure {
        ViewerFailure::Transient
    }
    if !lock(&store).is_visible(ticket.file_id).map_err(error)? {
        return Err(ViewerFailure::Permanent);
    }
    let (remote, key) = media::envelope(&store, &session, ticket.file_id).map_err(error)?;
    let header = Header::try_from_slice(&b64::decode(&remote.file.decryption_header).map_err(error)?).map_err(error)?;
    // Distinct from legacy .full paths: its remove_full_except sweep cannot delete
    // a viewer payload while the dedicated decoder still reads it.
    let path = cache.join(format!(
        "{}-{}-{}.viewer",
        ticket.generation, ticket.attempt, ticket.file_id
    ));
    let lease;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let output = options.open(&path).map_err(error)?;
    // Admission's reserved slot becomes the live lease in one registry step. A
    // failed install returns the reservation so the rollback below can keep the
    // staging file charged until its removal is confirmed.
    lease = match FetchedFile::install(&path, reservation) {
        Ok(lease) => lease,
        Err(failed) => {
            // With no lease there is no drop path that owns this file: remove
            // it now. The reservation is released only once NotFound or a
            // successful unlink proves the file gone; an unknown removal error
            // transfers it to the startup-sweep set.
            drop(output);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => crate::viewer_execution::charge_orphan(&path, failed.reservation),
            }
            return Err(ViewerFailure::Transient);
        }
    };
    #[derive(serde::Deserialize)]
    struct SignedUrl {
        url: String,
    }
    let response = session
        .api
        .get(&format!("/files/download/v3/{}", ticket.file_id))
        .send()
        .await
        .map_err(error)?;
    // Check the status before touching the body, and never buffer an error
    // body: only the status decides here (gone vs retryable).
    let status = response.status();
    if !(200..300).contains(&status) {
        if matches!(status, 404 | 410) {
            return Err(ViewerFailure::Permanent);
        }
        return Err(ViewerFailure::Transient);
    }
    // `error_for_status` is the accessor that exposes the streaming body
    // (`SuccessResponse`); the status itself was already decided above.
    let success = response.error_for_status().map_err(error)?;
    // Bound the lookup body before parsing: a misbehaving API or proxy must
    // not grow memory here (the blob download has its own bound below).
    let mut lookup = Vec::new();
    let mut lookup_body = std::pin::pin!(success.bytes_stream());
    while let Some(chunk) = lookup_body.next().await {
        let chunk = chunk.map_err(error)?;
        if lookup.len() as u64 + chunk.len() as u64 > MAX_LOOKUP_BYTES {
            return Err(ViewerFailure::Permanent);
        }
        lookup.extend_from_slice(&chunk);
    }
    let signed: SignedUrl = serde_json::from_slice(&lookup).map_err(error)?;
    let response = session
        .api
        .http()
        .get(&signed.url)
        .send()
        .await
        .map_err(error)?
        .error_for_status()
        .map_err(error)?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());
    if total.is_some_and(|bytes| bytes > limit) {
        return Err(ViewerFailure::Permanent);
    }
    let mut body = std::pin::pin!(response.bytes_stream());
    let mut decryptor = DecryptingWriter::new(&header, &key, output);
    let mut loaded = 0u64;
    // Official web/packages/gallery/components/viewer/download-progress.ts:4-16
    // at 82415ed: preparing -> byte progress -> decrypting. Decryption here streams.
    progress.send_replace(FetchProgress::Downloading { loaded, total });
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(error)?;
        loaded = loaded.saturating_add(chunk.len() as u64);
        if loaded > limit {
            return Err(ViewerFailure::Permanent);
        }
        // Authenticated bytes that fail here are persistently corrupt: the
        // peer delivered a complete chunk whose tag does not verify, and no
        // retry will decrypt it. Transport and filesystem failures below stay
        // retryable.
        decryptor.write(&chunk).map_err(|e| match e {
            CryptoError::StreamPullFailed | CryptoError::StreamTrailingData => ViewerFailure::Permanent,
            _ => ViewerFailure::Transient,
        })?;
        progress.send_replace(FetchProgress::Downloading { loaded, total });
    }
    progress.send_replace(FetchProgress::Decrypting);
    // No sync_all: the decoder reads through this process's page cache, and
    // forcing a short-lived plaintext to the device only makes it likelier to
    // outlive its deletion on flash (cross-model review of #46).
    decryptor.finish().map_err(|e| match e {
        // A declared-length body that fails authentication or lacks its final
        // tag is persistently corrupt. A shorter body may be a transport cut
        // and stays retryable, as do I/O errors.
        CryptoError::StreamPullFailed | CryptoError::StreamTruncated if total == Some(loaded) => {
            ViewerFailure::Permanent
        }
        _ => ViewerFailure::Transient,
    })?;
    // Publish-time gate on the blocking worker (never the dispatcher): sync may
    // have hidden or removed the file while this fetch streamed. A rejection
    // drops the lease with the file; a store error stays retryable.
    match lock(&store).is_visible(ticket.file_id) {
        Ok(true) => {}
        Ok(false) => return Err(ViewerFailure::Permanent),
        Err(_) => return Err(ViewerFailure::Transient),
    }
    Ok(lease)
}
