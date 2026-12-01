//! Headless Photos engine. One current-thread runtime; at most two blocking workers.
#![forbid(unsafe_code)]

pub mod auth;
mod engine;
mod media;
mod replica;
mod runner;
mod session;

use anyhow::{Context, Result};
use auth::AuthState;
use ente_store::{Counts, File, Store};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};
use tokio::sync::{Notify, mpsc, oneshot};
use zeroize::Zeroizing;

#[derive(Clone, Debug)]
pub struct Config {
    pub endpoint: String,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub thumbnail_cache_bytes: u64,
}

impl Config {
    pub fn standard() -> Result<Self> {
        let dirs =
            directories::ProjectDirs::from("io", "ente", "ente-rune").context("application directories unavailable")?;
        Ok(Self {
            endpoint: "https://api.ente.io".into(),
            data_dir: dirs.data_local_dir().into(),
            cache_dir: dirs.cache_dir().into(),
            thumbnail_cache_bytes: 512 * 1024 * 1024,
        })
    }
}

// No Debug implementation: commands may carry credentials.
pub enum Command {
    LoginStart {
        email: String,
    },
    SubmitPassword(Zeroizing<String>),
    SubmitEmailOtp(Zeroizing<String>),
    SubmitTotp(Zeroizing<String>),
    Passkey,
    Logout,
    Sync,
    LoadTimeline {
        limit: usize,
        offset: usize,
    },
    RequestThumbnails {
        ids: Vec<i64>,
        priority: u8,
        generation: u64,
    },
    CancelThumbnails {
        generation: u64,
    },
    RequestFullFile {
        id: i64,
    },
}

/// A `FullFileReady` path stays valid until the next `FullFileReady` is published; each request
/// writes its own path, so a repeated request for the same id never touches a delivered one.
#[derive(Debug)]
pub enum Event {
    AuthChanged(AuthState),
    SessionStorage { file_fallback: bool },
    SyncProgress(Counts),
    SyncDone(Counts),
    Timeline(Vec<File>),
    ThumbnailReady { id: i64, generation: u64, jpeg: Vec<u8> },
    FullFileReady { id: i64, path: PathBuf },
    Unsupported { url: Option<String> },
    Error { operation: &'static str, message: String },
}

/// Every store write is one SQLite transaction and every queue edit is a single call, so a
/// panicked holder leaves nothing half-written: recover the guard instead of panicking again.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
struct Events {
    queue: Arc<Mutex<VecDeque<Event>>>,
    waker: Arc<dyn Fn() + Send + Sync>,
    drained: Arc<Notify>,
}
impl Events {
    fn push(&self, event: Event) {
        let mut queue = lock(&self.queue);
        // Progress is replaceable; never accumulate one event per replica page.
        if matches!(&event, Event::SyncProgress(_)) {
            queue.retain(|e| !matches!(e, Event::SyncProgress(_)));
        }
        if queue.len() >= 64 {
            if let Some(i) = queue
                .iter()
                .position(|e| matches!(e, Event::ThumbnailReady { .. } | Event::SyncProgress(_)))
            {
                queue.remove(i);
            } else {
                queue.pop_front();
            }
        }
        queue.push_back(event);
        drop(queue);
        (self.waker)();
    }
    fn error(&self, operation: &'static str, error: impl std::fmt::Display) {
        self.push(Event::Error {
            operation,
            message: error.to_string(),
        });
    }
}

pub struct Engine {
    commands: mpsc::Sender<Command>,
    events: Events,
    generation: Arc<AtomicU64>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Engine {
    /// Returns immediately. Startup and resume results arrive through events.
    /// Fails with [`AlreadyRunning`] while another engine owns `config.data_dir` or
    /// `config.cache_dir`.
    pub fn start(config: Config, waker: Arc<dyn Fn() + Send + Sync>) -> Result<Self> {
        session::private_dir(&config.data_dir)?;
        session::private_dir(&config.cache_dir)?;
        ensure_separate_dirs(&config.data_dir, &config.cache_dir)?;
        let owner = (lock_dir(&config.data_dir)?, lock_dir(&config.cache_dir)?);
        let (commands, receiver) = mpsc::channel(32);
        let (stop, stopped) = oneshot::channel();
        let events = Events {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            waker,
            drained: Arc::new(Notify::new()),
        };
        let generation = Arc::new(AtomicU64::new(0));
        let worker_events = events.clone();
        let worker_generation = generation.clone();
        let thread = thread::Builder::new().name("ente-sync".into()).spawn(move || {
            let result = (|| -> Result<_> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .max_blocking_threads(2)
                    .thread_name("ente-crypto")
                    .build()?;
                runtime.block_on(runner::run(
                    config,
                    receiver,
                    stopped,
                    worker_events.clone(),
                    worker_generation,
                ))
            })();
            // Released only after every task that touches the replica or cache has stopped.
            drop(owner);
            if let Err(error) = result {
                worker_events.error("engine", error);
            }
        })?;
        Ok(Self {
            commands,
            events,
            generation,
            stop: Some(stop),
            thread: Some(thread),
        })
    }
    /// Nonblocking bounded channel. A full queue is reported to the caller.
    pub fn send(&self, mut command: Command) -> Result<()> {
        if let Command::RequestThumbnails { ids, .. } = &mut command {
            ids.truncate(256);
        }
        let permit = self
            .commands
            .try_reserve()
            .map_err(|_| anyhow::anyhow!("engine command queue full or closed"))?;
        let generation = match &command {
            Command::RequestThumbnails { generation, .. } | Command::CancelThumbnails { generation } => {
                Some(*generation)
            }
            _ => None,
        };
        if let Some(generation) = generation {
            // Cancellation takes effect immediately, even while auth/sync is busy.
            self.generation.fetch_max(generation, Ordering::AcqRel);
        }
        permit.send(command);
        Ok(())
    }
    pub fn drain_events(&self) -> Vec<Event> {
        let current = self.generation.load(Ordering::Acquire);
        let events = drain_current(&mut lock(&self.events.queue), current);
        self.events.drained.notify_one();
        events
    }
    /// Wait for shutdown outside the UI render path (useful for restart probes).
    pub fn shutdown(mut self) -> Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().map_err(|_| anyhow::anyhow!("engine thread panicked"))?;
        }
        Ok(())
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

/// Thumbnails queued before a newer generation was requested are never delivered.
fn drain_current(queue: &mut VecDeque<Event>, generation: u64) -> Vec<Event> {
    queue
        .drain(..)
        .filter(|e| !matches!(e, Event::ThumbnailReady { generation: g, .. } if *g != generation))
        .collect()
}

/// Another engine (in this or another process) owns the data directory. A desktop app
/// can treat this like Electron's `requestSingleInstanceLock` failing.
#[derive(Debug)]
pub struct AlreadyRunning;
impl std::fmt::Display for AlreadyRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another engine already owns this data directory")
    }
}
impl std::error::Error for AlreadyRunning {}

const LOCK_FILE: &str = "engine.lock";

/// One engine per profile: the replica, cache and credentials have a single owner. Both the
/// data and the cache directory are locked, so profiles cannot share decrypted thumbnails.
/// The OS releases this advisory lock when the file is closed, including when the process dies.
fn lock_dir(dir: &Path) -> Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(AlreadyRunning.into()),
        Err(std::fs::TryLockError::Error(e)) => Err(anyhow::Error::from(e).context("lock engine directory")),
    }
}

/// Logout and account switches empty the cache directory, so it must not contain data.
fn ensure_separate_dirs(data: &Path, cache: &Path) -> Result<()> {
    let (data, cache) = (data.canonicalize()?, cache.canonicalize()?);
    if data.starts_with(&cache) {
        anyhow::bail!("data_dir must not be the cache_dir or inside it");
    }
    Ok(())
}

fn clear_local(store: &Mutex<Store>, cache: &Path) -> Result<()> {
    lock(store).clear()?;
    clear_cache(cache)
}

/// Empties the cache but keeps its lock file: removing a locked file would let a second
/// engine lock a new one.
fn clear_cache(cache: &Path) -> Result<()> {
    session::private_dir(cache)?;
    for entry in std::fs::read_dir(cache)? {
        let entry = entry?;
        if entry.file_name() == LOCK_FILE {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn replica_owner(endpoint: &str, user_id: i64) -> String {
    format!("{endpoint}#{user_id}")
}

/// Wipes a replica and thumbnail cache that belong to another endpoint or account (or to
/// an unknown one, from before owners were recorded) before this session uses them.
fn claim_replica(store: &Mutex<Store>, cache: &Path, owner: &str) -> Result<bool> {
    if lock(store).owner()?.as_deref() == Some(owner) {
        return Ok(false);
    }
    clear_local(store, cache)?;
    lock(store).set_owner(owner)?;
    Ok(true)
}

/// Sync can delete, hide or archive a file while its thumbnail is fetched or decrypted, so
/// visibility is checked again on the engine thread right before the event is queued.
fn publish_thumbnail(events: &Events, store: &Mutex<Store>, id: i64, generation: u64, jpeg: Vec<u8>) -> usize {
    match lock(store).is_visible(id) {
        Ok(true) => {
            let size = jpeg.len();
            events.push(Event::ThumbnailReady { id, generation, jpeg });
            size
        }
        Ok(false) => 0,
        Err(e) => {
            events.error("media", e);
            0
        }
    }
}

/// Publishing a full file releases the previous one: its undrained event is retracted
/// before its file is deleted, so every delivered path exists until the next request.
/// Like thumbnails, a file that sync deleted, hid or archived during the download is not
/// published; its decrypted copy is deleted so no plaintext of it stays in the cache.
fn publish_full(events: &Events, store: &Mutex<Store>, cache: &Path, id: i64, path: PathBuf) {
    match lock(store).is_visible(id) {
        Ok(true) => {}
        visible => {
            if let Err(e) = visible {
                events.error("media", e);
            }
            if let Err(e) = std::fs::remove_file(&path) {
                events.error("media", e);
            }
            return;
        }
    }
    lock(&events.queue).retain(|e| !matches!(e, Event::FullFileReady { .. }));
    if let Err(e) = media::remove_full_except(cache, &path) {
        events.error("media", e);
    }
    events.push(Event::FullFileReady { id, path });
}

fn trim_cache(path: &std::path::Path, budget: u64) -> Result<()> {
    let mut entries = std::fs::read_dir(path)?
        .filter_map(std::result::Result::ok)
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            (e.path().extension()?.to_str()? == "jpg").then(|| (e.path(), m.len(), m.modified().ok()))
        })
        .collect::<Vec<_>>();
    let mut size: u64 = entries.iter().map(|e| e.1).sum();
    entries.sort_by_key(|e| e.2);
    for (path, len, _) in entries {
        if size <= budget {
            break;
        }
        std::fs::remove_file(path)?;
        size -= len;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
