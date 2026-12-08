use crate::lock;
use crate::session::{Client, private_write};
use anyhow::{Context, Result, bail};
use ente_collections::client::{Collection, File};
use ente_core::{
    Session, b64,
    crypto::{Header, Key, blob},
};
use ente_store::Store;
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError, RwLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

const MAX_THUMB_BYTES: usize = 4 * 1024 * 1024;

pub fn envelope(store: &Mutex<Store>, session: &Session, id: i64) -> Result<(File, Key)> {
    let (file, collection) = lock(store).file_envelope(id)?.context("file is not in replica")?;
    let remote: File = serde_json::from_str(&file)?;
    let collection: Collection = serde_json::from_str(&collection)?;
    let key = remote.open_key(&collection.open_key(session)?)?;
    Ok((remote, key))
}

/// Orders thumbnail cache writes against cache wipes. A write already on a blocking worker
/// outlives its aborted task, so each write holds a read guard and is dropped when a wipe
/// (logout, account switch) happened after its job started; a wipe waits for running writes.
#[derive(Clone, Default)]
pub struct CacheGate(Arc<CacheGateInner>);

#[derive(Default)]
struct CacheGateInner {
    epoch: RwLock<u64>,
    /// Bytes completed writes left uncounted. Every completed write lands here exactly
    /// once, however its task ended (delivered, stale, or aborted mid-flight with no one
    /// left to report it), so the runner's trim budget tracks the disk. Reset by `wipe`,
    /// which holds the write lock, so no write is in flight while it is zeroed.
    unclaimed: AtomicUsize,
}

impl CacheGate {
    pub fn epoch(&self) -> u64 {
        *self.0.epoch.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn write(&self, epoch: u64, path: &Path, bytes: &[u8]) -> Result<bool> {
        // The read guard is held across the whole open/write/rename below (`current` is
        // a named binding, so it lives until the end of this scope): `wipe` waits for an
        // in-flight write instead of clearing the cache under it.
        let current = self.0.epoch.read().unwrap_or_else(PoisonError::into_inner);
        if *current != epoch {
            return Ok(false);
        }
        private_write(path, bytes)?;
        self.0.unclaimed.fetch_add(bytes.len(), Ordering::Relaxed);
        Ok(true)
    }

    /// Bytes completed writes left uncounted; resets to zero.
    pub fn take_unclaimed(&self) -> usize {
        self.0.unclaimed.swap(0, Ordering::AcqRel)
    }

    pub fn wipe<R>(&self, wipe: impl FnOnce() -> R) -> R {
        let mut epoch = self.0.epoch.write().unwrap_or_else(PoisonError::into_inner);
        *epoch += 1;
        self.0.unclaimed.store(0, Ordering::Release);
        wipe()
    }
}

/// The thumbnail cache directory as seen by one job: writes land only in the epoch it started in.
pub struct ThumbnailCache {
    pub dir: PathBuf,
    pub gate: CacheGate,
    pub epoch: u64,
}

pub async fn thumbnail(
    session: Arc<Client>,
    store: Arc<Mutex<Store>>,
    cache: ThumbnailCache,
    id: i64,
    generation: u64,
    current: Arc<AtomicU64>,
) -> Result<Option<Vec<u8>>> {
    if current.load(Ordering::Acquire) != generation {
        return Ok(None);
    }
    // A file deleted from every album must not be served, even from the cache. Archived
    // and hidden files stay fetchable: the Archive and Hidden views request their tiles.
    if !lock(&store).is_available(id)? {
        return Ok(None);
    }
    let path = cache.dir.join(format!("{id}.jpg"));
    // Disk I/O runs on the bounded blocking pool, never on the engine's only runtime thread.
    let cached = {
        let path = path.clone();
        tokio::task::spawn_blocking(move || std::fs::read(path)).await?
    };
    if let Ok(bytes) = cached {
        return Ok(Some(bytes));
    }
    let (remote, key) = envelope(&store, &session, id)?;
    let thumb = remote.extra.get("thumbnail").context("missing thumbnail attributes")?;
    let header = Header::try_from_slice(&b64::decode(
        thumb
            .get("decryptionHeader")
            .and_then(serde_json::Value::as_str)
            .context("missing thumbnail header")?,
    )?)?;
    let encrypted = ente_core::http::retry_if(
        ente_core::http::RetryProfile::Interactive,
        || fetch_thumbnail(&session, id),
        |error: &anyhow::Error| {
            error
                .downcast_ref::<ente_core::http::Error>()
                .is_some_and(ente_core::http::Error::is_retryable)
        },
    )
    .await?;
    if current.load(Ordering::Acquire) != generation {
        return Ok(None);
    }
    let bytes = tokio::task::spawn_blocking(move || blob::decrypt(&encrypted, &header, &key)).await??;
    if current.load(Ordering::Acquire) != generation {
        return Ok(None);
    }
    let (written, bytes) = tokio::task::spawn_blocking(move || {
        let written = cache.gate.write(cache.epoch, &path, &bytes)?;
        anyhow::Ok((written, bytes))
    })
    .await??;
    // The cache was wiped, or the UI moved on, while the write was fsynced.
    if !written || current.load(Ordering::Acquire) != generation {
        return Ok(None);
    }
    Ok(Some(bytes))
}

/// Output and staging paths of one full-file request. Every request gets its own pair, so a
/// repeated request for the same file never overwrites or deletes a path already delivered.
pub fn full_paths(cache: &Path, id: i64, request: u64) -> (PathBuf, PathBuf) {
    (
        cache.join(format!("{id}-{request}.full")),
        cache.join(format!("{id}-{request}.full.part")),
    )
}

pub async fn full_file(
    session: Arc<Client>,
    store: Arc<Mutex<Store>>,
    cache: &Path,
    id: i64,
    request: u64,
) -> Result<PathBuf> {
    // The legacy full-file lane is the timeline's: a trash-only or hidden file must not be
    // decrypted to staging just to be refused at publication.
    if !lock(&store).is_visible(id)? {
        bail!("file is not in the timeline");
    }
    let (remote, key) = envelope(&store, &session, id)?;
    let header = Header::try_from_slice(&b64::decode(&remote.file.decryption_header)?)?;
    let (path, staging) = full_paths(cache, id, request);
    let _cleanup = StagingCleanup(staging.clone());
    let result = ente_photos::files::download(&session, id, &key, &header, || {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&staging)
    })
    .await;
    match result {
        Ok(file) => {
            file.sync_all()?;
            drop(file);
            // Older results are removed by the engine when this one is published.
            std::fs::rename(&staging, &path)?;
            Ok(path)
        }
        Err(error) => {
            let _ = std::fs::remove_file(staging);
            Err(error.into())
        }
    }
}

/// Whether retrying an admitted full-file download could succeed. Network failures are
/// retryable; a decode, base64, metadata or key error means the stored bytes cannot be
/// decrypted and will fail identically, and a local write failure is not a network retry
/// either. Electron shows its failed state with Retry for every fetch error
/// (`photoswipe-core.ts:1097-1155` at 82415edd: `failed` drives `retry.hidden`); this is the
/// stricter native equivalent, because a retried corrupt file can never recover.
pub(crate) fn download_retryable(error: &anyhow::Error) -> bool {
    let Some(failure) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<ente_photos::files::Error>())
    else {
        return false;
    };
    match failure {
        ente_photos::files::Error::Http(e) => e.is_retryable() || e.is_connect() || e.is_timeout(),
        ente_photos::files::Error::DownloadApiUnavailable(_)
        | ente_photos::files::Error::Crypto(_)
        | ente_photos::files::Error::Base64(_)
        | ente_photos::files::Error::Io(_)
        | ente_photos::files::Error::Collections(_)
        | ente_photos::files::Error::Metadata(_) => false,
    }
}

async fn fetch_thumbnail(session: &Client, id: i64) -> Result<Vec<u8>> {
    let response = if session.production {
        // Same authenticated edge proxy as the Photos web client.
        session.thumbnails.get("/").query(&[("fileID", id)]).send().await?
    } else {
        #[derive(Deserialize)]
        struct SignedUrl {
            url: String,
        }
        let signed: SignedUrl = session
            .api
            .get(&format!("/files/thumbnail/v3/{id}"))
            .send()
            .await?
            .error_for_code()
            .await?
            .json()
            .await?;
        session.api.http().get(&signed.url).send().await?
    };
    let response = response.error_for_status()?;
    let mut encrypted = Vec::new();
    use futures_util::StreamExt;
    let mut stream = std::pin::pin!(response.bytes_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if encrypted.len() + chunk.len() > MAX_THUMB_BYTES {
            bail!("thumbnail exceeds 4 MiB limit");
        }
        encrypted.extend_from_slice(&chunk);
    }
    Ok(encrypted)
}

pub fn remove_full_except(cache: &Path, keep: &Path) -> Result<()> {
    for entry in std::fs::read_dir(cache)? {
        let path = entry?.path();
        if path != keep && path.extension().is_some_and(|ext| ext == "full") {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Full-size plaintext is transient; thumbnails alone survive engine restarts. Sweeps the
/// cache root and each owner's subdirectory.
pub fn clear_full_staging(cache: &Path) -> Result<()> {
    clear_full_staging_with(cache, &|_| {})
}

pub(crate) fn clear_full_staging_with(cache: &Path, before_remove: &impl Fn(&Path)) -> Result<()> {
    clear_full_staging_in(cache, before_remove)?;
    // A pending viewer deletion whose file a wipe or an external delete already
    // removed has no walk entry to visit; reconcile it here.
    crate::viewer_execution::reconcile_absent(cache);
    Ok(())
}

fn clear_full_staging_in(cache: &Path, before_remove: &impl Fn(&Path)) -> Result<()> {
    for entry in std::fs::read_dir(cache)? {
        let entry = entry?;
        // The cleanup worker can unlink an entry after read_dir yields it; a
        // missing entry reports NotFound from type lookup just like from
        // removal below. Skip it, keep propagating other errors.
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if file_type.is_dir() {
            clear_full_staging_in(&entry.path(), before_remove)?;
        } else if entry.path().extension().is_some_and(|ext| {
            ext == "full"
                || ext == "part"
                || ext == "tmp"
                || (ext == "viewer" && !crate::viewer_execution::leased(&entry.path()))
        }) {
            let path = entry.path();
            let viewer = path.extension().is_some_and(|ext| ext == "viewer");
            let identity = if viewer { path.canonicalize().ok() } else { None };
            before_remove(&path);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            if viewer {
                // The sweep may have reclaimed a failed or queued cleanup job;
                // either way the file is gone, so its pending charge is released.
                if let Some(identity) = identity {
                    crate::viewer_execution::reclaimed(&identity);
                }
                crate::viewer_execution::reclaimed(&path);
            }
        }
    }
    Ok(())
}

// Dropping a cancelled full-file future must also remove its plaintext staging file.
struct StagingCleanup(PathBuf);
impl Drop for StagingCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
