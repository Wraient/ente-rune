//! Full-file fetch; invoked on the engine's bounded blocking pool so filesystem
//! writes and streaming decryption never block its command dispatcher.
use crate::{
    lock, media,
    session::Client,
    viewer_execution::{FetchProgress, FetchedFile, ViewerFailure},
};
use ente_core::{
    b64,
    crypto::{Header, stream::DecryptingWriter},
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

pub(crate) async fn fetch(
    session: Arc<Client>,
    store: Arc<Mutex<Store>>,
    cache: PathBuf,
    ticket: crate::ViewerTicket,
    progress: watch::Sender<FetchProgress>,
    limit: u64,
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
    lease = FetchedFile::new(&path).map_err(error)?;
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
    if matches!(response.status(), 404 | 410) {
        return Err(ViewerFailure::Permanent);
    }
    let signed: SignedUrl = response
        .error_for_code()
        .await
        .map_err(error)?
        .json()
        .await
        .map_err(error)?;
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
        decryptor.write(&chunk).map_err(error)?;
        progress.send_replace(FetchProgress::Downloading { loaded, total });
    }
    progress.send_replace(FetchProgress::Decrypting);
    let output = decryptor.finish().map_err(error)?;
    output.sync_all().map_err(error)?;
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
