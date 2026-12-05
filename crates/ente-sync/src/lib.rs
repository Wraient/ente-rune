//! Headless Photos engine. One current-thread runtime; at most two blocking workers.
#![forbid(unsafe_code)]

pub mod auth;
mod auth_admission;
mod auth_backend;
mod auth_execution;
mod auth_worker;
pub use auth_execution::{
    AuthCommand, AuthOutcome, AuthRefusal, AuthTicket, Clock, MAX_AUTH_PAYLOAD_BYTES, TokioClock,
};
mod engine;
mod media;
mod removal;
mod replica;
mod runner;
mod session;

pub use removal::RemovedFiles;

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

#[derive(Clone, Debug)]
pub struct Config {
    pub endpoint: String,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub thumbnail_cache_bytes: u64,
    /// Opt-in: when no OS keyring is available, save the session (token and keys) to a
    /// plaintext 0600 file in `data_dir`. Off by default: the session is then kept in memory
    /// only and [`Event::SessionStorage`] reports [`CredentialStorage::MemoryOnly`], so the
    /// UI can ask the user before enabling this.
    pub plaintext_session_fallback: bool,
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
            plaintext_session_fallback: false,
        })
    }
}

// No Debug implementation: commands may carry credentials.
pub enum Command {
    Auth {
        ticket: AuthTicket,
        deadline: tokio::time::Instant,
        command: AuthCommand,
    },
    RetireAuth {
        ticket: AuthTicket,
    },
    Logout,
    Sync,
    LoadTimeline {
        limit: usize,
        offset: usize,
    },
    RequestThumbnails {
        requests: Vec<ThumbRequest>,
        priority: u8,
        generation: u64,
    },
    CancelThumbnails {
        /// In-flight thumbnails to drop: one entry per dropped tile, keyed by the
        /// per-attempt token its admission minted. Retained tiles keep their fetch, so a
        /// `Rest` or scroll reversal never restarts visible downloads (issue #18). Stale
        /// generations are still rejected by `generation`.
        requests: Vec<ThumbRequest>,
        generation: u64,
    },
    RequestFullFile {
        id: i64,
    },
}

/// One thumbnail request: the tile plus the per-attempt token its gallery admission minted.
/// Answers echo the token, so a drop → re-admit at the same generation can never mistake
/// the old request's answer for the new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbRequest {
    pub id: i64,
    pub token: u64,
}

/// A `FullFileReady` path stays valid until the next `FullFileReady` is published; each request
/// writes its own path, so a repeated request for the same id never touches a delivered one.
#[derive(Debug)]
pub enum Event {
    AuthResult {
        ticket: AuthTicket,
        outcome: AuthOutcome,
    },
    AuthChanged(AuthState),
    /// Where a new login's session was saved.
    SessionStorage(CredentialStorage),
    SyncProgress(Counts),
    SyncDone(Counts),
    Timeline(Vec<File>),
    /// A committed replica stage made these files ineligible (at most 65,536 ids).
    FilesRemoved {
        generation: u64,
        files: RemovedFiles,
    },
    /// A later committed stage made previously removed ids visible again (at most 65,536).
    FilesRestored {
        generation: u64,
        ids: Vec<i64>,
    },
    ThumbnailReady {
        id: i64,
        generation: u64,
        token: u64,
        jpeg: Vec<u8>,
    },
    /// This requested thumbnail could not be fetched or decrypted; requesting it again retries.
    ThumbnailFailed {
        id: i64,
        generation: u64,
        token: u64,
        message: String,
    },
    /// These requested thumbnails were not queued because 256 thumbnails are already pending;
    /// nothing is dropped silently. Request them again once earlier ones arrive. Undrained
    /// notices merge into one with unique requests, at most 256; `overflowed` means more were
    /// rejected than listed, so re-request every thumbnail still wanted. `watermark` is the
    /// highest attempt token truncated batches cover: a truncated notice defers an unlisted
    /// attempt only when its token is within range, never a newer re-admission. A complete
    /// batch grows the range only for tokens the merge cap itself drops (rejected but
    /// unlisted); one that fits the cap never extends it.
    ThumbnailsOverloaded {
        generation: u64,
        requests: Vec<ThumbRequest>,
        overflowed: bool,
        watermark: u64,
    },
    FullFileReady {
        id: i64,
        path: PathBuf,
    },
    Error {
        operation: Operation,
        message: String,
    },
}

/// Which subsystem emitted [`Event::Error`], kept typed for state machines and printable for logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Engine,
    Resume,
    ResumeReplica,
    Cache,
    Timeline,
    Auth,
    RecordReplicaOwner,
    SaveSession,
    Sync,
    SyncWorker,
    Media,
    MediaWorker,
    Thumbnail,
    Download,
    Logout,
    RevokeSession,
    LogoutStorage,
    LogoutReplica,
    LogoutCache,
}

impl Operation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Engine => "engine",
            Self::Resume => "resume",
            Self::ResumeReplica => "resume replica",
            Self::Cache => "cache",
            Self::Timeline => "timeline",
            Self::Auth => "auth",
            Self::RecordReplicaOwner => "record replica owner",
            Self::SaveSession => "save session",
            Self::Sync => "sync",
            Self::SyncWorker => "sync worker",
            Self::Media => "media",
            Self::MediaWorker => "media worker",
            Self::Thumbnail => "thumbnail",
            Self::Download => "download",
            Self::Logout => "logout",
            Self::RevokeSession => "revoke session",
            Self::LogoutStorage => "logout storage",
            Self::LogoutReplica => "logout replica",
            Self::LogoutCache => "logout cache",
        }
    }
}

impl std::fmt::Display for Operation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialStorage {
    /// macOS Keychain, Windows Credential Manager or Linux Secret Service.
    Keyring,
    /// No keyring; saved to a plaintext file because `plaintext_session_fallback` is on.
    PlaintextFile,
    /// No keyring and no opt-in: signed in until the engine stops, then signed out.
    MemoryOnly,
}

/// Every store write is one SQLite transaction and every queue edit is a single call, so a
/// panicked holder leaves nothing half-written: recover the guard instead of panicking again.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock_with<T>(mutex: &Mutex<T>, on_lock: impl FnOnce()) -> MutexGuard<'_, T> {
    on_lock();
    lock(mutex)
}

#[derive(Clone)]
struct Events {
    queue: Arc<Mutex<VecDeque<Event>>>,
    waker: Arc<dyn Fn() + Send + Sync>,
    drained: Arc<Notify>,
}
impl Events {
    /// Ordinary backlog is bounded at 64 events; protected auth/media answers can
    /// take it above that (fewer than 128 including admitted commands). Answers to media requests (`ThumbnailReady`, `ThumbnailFailed`,
    /// the single `ThumbnailsOverloaded`, `FullFileReady`) are never evicted: each request
    /// must get one. They stay bounded on their own: no media job starts at `MAX_BACKLOG`
    /// (48) undrained events and at most `MAX_ACTIVE` (8) run, so fewer than 64 are queued.
    fn push(&self, mut event: Event) {
        let mut queue = lock(&self.queue);
        // Progress is replaceable and carries no ordering for the gallery: drop it first so
        // one stage's removal can still coalesce with the previous stage's (a timeline page
        // or restore, by contrast, is never skipped: a removal must stay behind a snapshot
        // queued earlier or the snapshot would resurrect the removed files).
        if matches!(&event, Event::FilesRemoved { .. } | Event::FilesRestored { .. }) {
            queue.retain(|e| !matches!(e, Event::SyncProgress(_)));
        }
        // Only the tail may absorb this payload, and only a payload of the same generation.
        // Anything queued after an older removal (a timeline page, another generation) is an
        // ordering fence: merging across it would deliver the removal before that event.
        if let Event::FilesRemoved { generation, files } = &mut event
            && let Some(Event::FilesRemoved {
                generation: tail_generation,
                files: tail,
            }) = queue.back_mut()
            && tail_generation == generation
        {
            removal::merge_removed(tail, std::mem::replace(files, RemovedFiles::Overflowed));
            drop(queue);
            wake(&self.waker);
            return;
        }
        if let Event::FilesRestored { generation, ids } = &mut event
            && let Some(Event::FilesRestored {
                generation: tail_generation,
                ids: tail,
            }) = queue.back_mut()
            && tail_generation == generation
        {
            // A restored batch is bounded by the producer's ledger; a merge that somehow
            // exceeds the cap keeps the oldest ids and leaves the rest to the reload.
            let _ = removal::merge_sorted_ids(tail, ids);
            drop(queue);
            wake(&self.waker);
            return;
        }
        // A later LoadTimeline supersedes an undrained answer: only the newest requested page
        // is owed, so N undrained requests keep one protected Timeline event, not N. Only one
        // undrained SyncDone is kept too: the latest completion replaces the older one.
        if let Event::Timeline(files) = &mut event
            && removal::supersede_timeline(&mut queue, files)
        {
            drop(queue);
            wake(&self.waker);
            return;
        }
        if matches!(&event, Event::SyncDone(_)) {
            removal::coalesce_sync_done(&mut queue);
        }
        // Alternating removals and restores cannot merge without changing their order, so an
        // over-long undrained run becomes one explicit overflow marker at its oldest position.
        if let Event::FilesRemoved { generation, .. } | Event::FilesRestored { generation, .. } = &event {
            removal::collapse_sync_notifications(&mut queue, *generation);
        }
        // Progress is replaceable; never accumulate one event per replica page.
        if matches!(&event, Event::SyncProgress(_)) {
            queue.retain(|e| !matches!(e, Event::SyncProgress(_)));
        }
        // The storage report belongs to the latest authentication state: at most one
        // is queued, so a resumed session can never lose it to a full event queue.
        if matches!(&event, Event::SessionStorage(_)) {
            queue.retain(|e| !matches!(e, Event::SessionStorage(_)));
        }
        // At most one overload notice is queued: one generation's notices merge, and an older
        // generation's notice is stale (generations only grow; `drain_events` drops it anyway).
        // Its requests are unique by (id, token) and at most `MAX_PENDING`; past that it only says `overflowed`.
        if let Event::ThumbnailsOverloaded {
            generation,
            requests,
            overflowed,
            watermark,
        } = &mut event
        {
            queue.retain(|e| !matches!(e, Event::ThumbnailsOverloaded { generation: g, .. } if g < generation));
            let queued = queue.iter_mut().find_map(|e| match e {
                Event::ThumbnailsOverloaded {
                    requests,
                    overflowed,
                    watermark,
                    ..
                } => Some((requests, overflowed, watermark)),
                _ => None,
            });
            let merged = queued.is_some();
            let (target, flag, cover) = match queued {
                Some((queued, flag, cover)) => {
                    queued.append(requests);
                    // A truncated batch may omit rejections, so its watermark extends the
                    // covered range. A complete batch lists every token it rejects, so it
                    // extends nothing — unless the merge cap below drops some of them.
                    if *overflowed {
                        *cover = (*cover).max(*watermark);
                    }
                    (queued, flag, cover)
                }
                None => (requests, overflowed, watermark),
            };
            let mut seen = std::collections::HashSet::new();
            target.retain(|r| seen.insert((r.id, r.token)));
            if target.len() > engine::MAX_PENDING {
                let dropped = target[engine::MAX_PENDING..].iter().map(|r| r.token).max();
                target.truncate(engine::MAX_PENDING);
                *flag = true;
                // Tokens dropped by the cap were rejected but are now unlisted: they need
                // coverage just like a truncated batch's omissions.
                if let Some(max_dropped) = dropped {
                    *cover = (*cover).max(max_dropped);
                }
            }
            if merged {
                drop(queue);
                wake(&self.waker);
                return;
            }
        }
        if queue.len() >= 64 {
            let terminal = |e: &Event| {
                matches!(
                    e,
                    Event::AuthResult { .. }
                        | Event::Timeline(_)
                        | Event::SyncDone(_)
                        | Event::FilesRemoved { .. }
                        | Event::FilesRestored { .. }
                        | Event::ThumbnailReady { .. }
                        | Event::ThumbnailFailed { .. }
                        | Event::ThumbnailsOverloaded { .. }
                        | Event::FullFileReady { .. }
                )
            };
            let is_auth = |e: &Event| matches!(e, Event::AuthChanged(_));
            // Ordinary responses (notably `Timeline`) must never evict the latest
            // authentication state: it is the only notification that login succeeded.
            // The storage report is protected the same way: it belongs to that state.
            // An incoming auth state replaces the oldest queued one, so an auth backlog
            // stays bounded; anything else coalesces older auth states away but keeps
            // the latest, even if the queue then exceeds its bound by that one event
            // (as it already can for never-evicted media answers).
            let is_storage = |e: &Event| matches!(e, Event::SessionStorage(_));
            let incoming_auth = is_auth(&event);
            let last_auth = queue.iter().rposition(&is_auth);
            let evict = (queue.iter().position(|e| matches!(e, Event::SyncProgress(_))))
                .or_else(|| queue.iter().position(|e| !terminal(e) && !is_auth(e) && !is_storage(e)))
                .or_else(|| {
                    queue
                        .iter()
                        .enumerate()
                        .position(|(i, e)| is_auth(e) && (incoming_auth || Some(i) != last_auth))
                });
            if let Some(i) = evict {
                queue.remove(i);
            }
        }
        if let Event::FilesRestored { ids, .. } = &mut event {
            ids.sort_unstable();
            ids.dedup();
        }
        queue.push_back(event);
        drop(queue);
        wake(&self.waker);
    }
    fn error(&self, operation: Operation, error: impl std::fmt::Display) {
        self.push(Event::Error {
            operation,
            message: error.to_string(),
        });
    }
}

/// A panicking host waker must not abort the engine: the event is already queued,
/// so the panic is logged and swallowed.
fn wake(waker: &Arc<dyn Fn() + Send + Sync>) {
    // reason: host UI wakers are foreign code; engine invariants must not depend on them.
    if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (waker)())) {
        log::warn!("event waker panicked; event remains queued");
        // The caught payload drops here; a panicking Drop would otherwise unwind
        // out of `push` and abort its caller. Dispose of it inside a second unwind
        // boundary, and forget any nested payload so it is never dropped outside
        // a boundary either.
        if let Err(nested) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(payload))) {
            std::mem::forget(nested);
        }
    }
}

/// Cloneable command/event side of a running engine. The shell keeps the [`Engine`] that
/// owns the worker and hands features this handle, so auth and media commands still reach
/// one runtime and one event queue. Dropping a handle never stops the engine.
#[derive(Clone)]
struct EngineCore {
    commands: mpsc::Sender<Command>,
    events: Events,
    generation: Arc<AtomicU64>,
    worker_generation: u64,
}

#[derive(Clone)]
pub struct EngineHandle {
    core: Arc<EngineCore>,
}

impl EngineHandle {
    pub fn worker_generation(&self) -> u64 {
        self.core.worker_generation
    }

    /// Nonblocking bounded channel. A full queue is reported to the caller.
    pub fn send(&self, command: Command) -> Result<()> {
        let core = &self.core;
        if let Command::Auth { command, .. } = &command
            && command.payload_bytes() > MAX_AUTH_PAYLOAD_BYTES
        {
            anyhow::bail!("auth payload exceeds the 8 KiB allocation budget");
        }
        // Bound protected auth answers: at most 16 already queued, 32 commands in
        // transit, and two supervisors. Media retains its separate scheduler budget.
        let queue = lock(&core.events.queue);
        if matches!(command, Command::Auth { .. })
            && queue.iter().filter(|e| matches!(e, Event::AuthResult { .. })).count() >= 16
        {
            anyhow::bail!("drain auth results before sending more requests");
        }
        if let Command::CancelThumbnails { generation, .. } = &command {
            // A newer generation still fences immediately even if the command queue is full:
            // stale answers are dropped at `drain_events`. A same-generation cancel that hits
            // a full queue is dropped, but that is only wasted bandwidth: answers carry the
            // per-attempt token, so the gallery ignores the orphaned old attempt, and a
            // re-request mints a new token that supersedes the orphan at the scheduler.
            core.generation.fetch_max(*generation, Ordering::AcqRel);
        }
        let permit = core
            .commands
            .try_reserve()
            .map_err(|_| anyhow::anyhow!("engine command queue full or closed"))?;
        if let Command::RequestThumbnails { generation, .. } = &command {
            core.generation.fetch_max(*generation, Ordering::AcqRel);
        }
        permit.send(command);
        drop(queue);
        Ok(())
    }

    pub fn drain_events(&self) -> Vec<Event> {
        self.drain_events_with(|| {})
    }

    fn drain_events_with(&self, on_lock: impl FnOnce()) -> Vec<Event> {
        let core = &self.core;
        // The generation is read under the queue lock: a newer generation's answer pushed
        // between the read and the lock would otherwise be dropped as stale.
        let events = {
            let mut queue = lock_with(&core.events.queue, on_lock);
            // Refusals are produced by this live worker in response to incorrectly
            // tagged requests: retain their echoed ticket so callers receive a terminal
            // rejection. Ordinary completions from retired generations remain stale.
            queue.retain(
                |e| !matches!(e, Event::AuthResult { ticket, .. } if ticket.generation != core.worker_generation && !matches!(e, Event::AuthResult {outcome: AuthOutcome::Refused(_),..})),
            );
            drain_current(&mut queue, core.generation.load(Ordering::Acquire))
        };
        core.events.drained.notify_one();
        events
    }
}

pub struct Engine {
    handle: EngineHandle,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

static NEXT_WORKER: AtomicU64 = AtomicU64::new(1);

impl Engine {
    /// Returns immediately. Startup and resume results arrive through events.
    /// Fails with [`AlreadyRunning`] while another engine owns `config.data_dir` or
    /// `config.cache_dir`.
    pub fn start(config: Config, waker: Arc<dyn Fn() + Send + Sync>) -> Result<Self> {
        session::private_dir(&config.data_dir)?;
        let data_lock = lock_dir(&config.data_dir)?;
        let cache_lock = (|| {
            session::private_dir(&config.cache_dir)?;
            ensure_separate_dirs(&config.data_dir, &config.cache_dir)?;
            lock_dir(&config.cache_dir)
        })();
        let cache_lock = match cache_lock {
            Ok(lock) => lock,
            Err(e) => {
                // An unfinished logout's credentials are removed even when the cache is
                // unusable: that cleanup needs only the (locked) data directory.
                if let Err(cleanup) = runner::finish_pending_credential_cleanup(&config) {
                    return Err(e.context(format!("pending logout cleanup also failed: {cleanup:#}")));
                }
                return Err(e);
            }
        };
        let owner = (data_lock, cache_lock);
        let (commands, receiver) = mpsc::channel(32);
        let (stop, stopped) = oneshot::channel();
        let events = Events {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            waker,
            drained: Arc::new(Notify::new()),
        };
        let generation = Arc::new(AtomicU64::new(0));
        let worker_generation = NEXT_WORKER.fetch_add(1, Ordering::Relaxed);
        let worker_events = events.clone();
        let media_generation = generation.clone();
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
                    media_generation,
                    worker_generation,
                ))
            })();
            // Released only after every task that touches the replica or cache has stopped.
            drop(owner);
            if let Err(error) = result {
                worker_events.error(Operation::Engine, error);
            }
        })?;
        Ok(Self {
            handle: EngineHandle {
                core: Arc::new(EngineCore {
                    commands,
                    events,
                    generation,
                    worker_generation,
                }),
            },
            stop: Some(stop),
            thread: Some(thread),
        })
    }
    pub fn worker_generation(&self) -> u64 {
        self.handle.worker_generation()
    }

    /// Cloneable command/event handle, so the shell can keep the owner and features can
    /// still send and drain through one runtime.
    pub fn handle(&self) -> EngineHandle {
        self.handle.clone()
    }

    #[cfg(test)]
    pub(crate) fn core(&self) -> &EngineCore {
        &self.handle.core
    }

    #[cfg(test)]
    pub(crate) fn drain_events_with(&self, on_lock: impl FnOnce()) -> Vec<Event> {
        self.handle.drain_events_with(on_lock)
    }

    /// A workerless engine for unit tests that exercise queue fencing only.
    #[cfg(test)]
    pub(crate) fn fixture(
        commands: mpsc::Sender<Command>,
        events: Events,
        generation: Arc<AtomicU64>,
        worker_generation: u64,
    ) -> Self {
        Self {
            handle: EngineHandle {
                core: Arc::new(EngineCore {
                    commands,
                    events,
                    generation,
                    worker_generation,
                }),
            },
            stop: None,
            thread: None,
        }
    }

    /// Nonblocking bounded channel. A full queue is reported to the caller.
    pub fn send(&self, command: Command) -> Result<()> {
        self.handle.send(command)
    }
    pub fn drain_events(&self) -> Vec<Event> {
        self.handle.drain_events()
    }
    /// Ends this consumer/worker generation and waits outside the UI render path.
    /// Shutdown is not logout: an entered save may finish without its old tagged
    /// reply. This consumes the Engine; a replacement reconciles via startup resume.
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

/// Thumbnail answers queued before a newer generation was requested are never delivered.
fn drain_current(queue: &mut VecDeque<Event>, generation: u64) -> Vec<Event> {
    queue
        .drain(..)
        .filter(|e| match e {
            Event::ThumbnailReady { generation: g, .. }
            | Event::ThumbnailFailed { generation: g, .. }
            | Event::ThumbnailsOverloaded { generation: g, .. } => *g == generation,
            _ => true,
        })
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
    clear_cache(cache)?;
    // Compaction must not fail the switch: the replica and cache are already gone.
    if let Err(e) = lock(store).compact() {
        log::warn!("replica compaction failed after account cleanup: {e}");
    }
    Ok(())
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

/// Decrypted media of one owner (endpoint and account) lives in its own subdirectory of the
/// cache, so a profile that shares the cache root can never serve another owner's file that
/// has the same id. The name is a hash, so the cache does not list endpoints or user ids.
fn owner_cache(root: &Path, owner: &str) -> Result<PathBuf> {
    let digest = ente_core::crypto::hash::hash(owner.as_bytes(), Some(16), None)?;
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Ok(root.join(format!("owner-{hex}")))
}

/// Creates this owner's cache directory and deletes everything else in the cache root
/// except the lock file: other owners' directories and files from older layouts.
fn enter_owner_cache(root: &Path, owner: &str) -> Result<PathBuf> {
    let dir = owner_cache(root, owner)?;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_name() == LOCK_FILE || entry.path() == dir {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    session::private_dir(&dir)?;
    Ok(dir)
}

/// Wipes a replica that belongs to another endpoint or account (or to an unknown one, from
/// before owners were recorded) before this session uses it, and every cache but this owner's.
/// Returns whether the replica was wiped.
fn claim_replica(store: &Mutex<Store>, cache: &Path, owner: &str) -> Result<bool> {
    let foreign = lock(store).owner()?.as_deref() != Some(owner);
    if foreign {
        clear_local(store, cache)?;
        lock(store).set_owner(owner)?;
    }
    enter_owner_cache(cache, owner)?;
    Ok(foreign)
}

/// Sync can delete, hide or archive a file while its thumbnail is fetched or decrypted, so
/// visibility is checked again on the engine thread right before the event is queued.
fn publish_thumbnail(events: &Events, store: &Mutex<Store>, id: i64, generation: u64, token: u64, jpeg: Vec<u8>) {
    match lock(store).is_visible(id) {
        Ok(true) => {
            events.push(Event::ThumbnailReady {
                id,
                generation,
                token,
                jpeg,
            });
        }
        Ok(false) => {
            events.push(Event::ThumbnailFailed {
                id,
                generation,
                token,
                message: "file is no longer visible".into(),
            });
        }
        Err(e) => {
            events.push(Event::ThumbnailFailed {
                id,
                generation,
                token,
                message: format!("{e:#}"),
            });
        }
    }
}

/// Publishing a full file releases the previous one: its undrained event is retracted
/// before its file is deleted, so every delivered path exists until the next request.
/// Like thumbnails, a file that sync deleted, hid or archived during the download is not
/// published; its decrypted copy is deleted so no plaintext of it stays in the cache.
fn publish_full(events: &Events, store: &Mutex<Store>, id: i64, path: PathBuf) {
    match lock(store).is_visible(id) {
        Ok(true) => {}
        visible => {
            if let Err(e) = visible {
                events.error(Operation::Media, e);
            }
            if let Err(e) = std::fs::remove_file(&path) {
                events.error(Operation::Media, e);
            }
            return;
        }
    }
    lock(&events.queue).retain(|e| !matches!(e, Event::FullFileReady { .. }));
    if let Some(cache) = path.parent()
        && let Err(e) = media::remove_full_except(cache, &path)
    {
        events.error(Operation::Media, e);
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
