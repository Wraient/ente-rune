//! Headless Photos engine. One current-thread runtime; at most two blocking workers.
#![forbid(unsafe_code)]

mod account;
pub mod auth;
mod auth_admission;
mod auth_backend;
mod auth_execution;
mod auth_worker;
pub use auth_execution::{
    AuthCommand, AuthFailureKind, AuthOutcome, AuthRefusal, AuthTicket, Clock, MAX_AUTH_PAYLOAD_BYTES, TokioClock,
};
mod engine;
mod events;
mod media;
mod mutate;
mod profile;
mod query;
mod removal;
mod replica;
mod runner;
mod search;
mod send_refused;
mod thumbs;
pub use thumbs::{ThumbOwner, ThumbRequest};
pub mod upload_runtime;
mod upload_source;
mod upload_store;
mod upload_transport;
pub use upload_source::{BasicMetadataReader, DiskSpool, FallbackThumbnailer, FileSource};
pub use upload_store::{CommitLookup, DuplicateEntry, DuplicateSeeder, UploadStore};
pub use upload_transport::{HttpTransport, MAX_SINGLE_PUT_BYTES};
mod upload;
pub use upload::{
    CreateAttempt, MAX_UPLOAD_FILES, SkipReason, UploadCommand, UploadFileInput, UploadRefusal, UploadReply,
    UploadSession, UploadStart,
};
mod upload_pump;
pub use upload_pump::{CollectionKeyResolver, PumpConfig, UploadPump};
mod session;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod viewer;
mod viewer_execution;
mod viewer_fetch;
pub use account::AccountRequest;
pub use ente_store::{
    FileType, MAX_SEARCH_SUGGESTIONS, MAX_SEARCH_TEXT_BYTES, SearchDate, SearchMatch, SearchResults, SearchSuggestion,
    SearchSuggestions,
};
pub use mutate::{LibraryVisibility, MutateFailure, MutateRefusal, MutateReply, MutateRequest, SourcedFile};
pub use query::{
    AlbumList, AlbumSection, AlbumSort, AlbumSummary, CollectionKind, FileDetails, FileKind, GeoPoint, MAX_ALBUM_BYTES,
    MAX_PAGE_BYTES, MAX_QUERY_PAGE, PseudoCollectionKind, PseudoCollectionSummary, Query, QueryAnswer, QueryFailure,
    QueryOwner, QueryRequest, QueryTicket, Share, ShareRole, TrashItem, TrashList,
};
pub use send_refused::{SendRefusal, SendRefused};
pub use viewer_execution::{FetchProgress, FetchedFile, ViewerAnswer, ViewerFailure, ViewerReply, ViewerTicket};

pub use profile::AlreadyRunning;
#[cfg(test)]
pub(crate) use profile::LOCK_FILE;
pub(crate) use profile::{
    claim_replica, clear_cache, clear_local, ensure_separate_dirs, enter_owner_cache, lock_dir, owner_cache,
    replica_owner,
};
pub use removal::RemovedFiles;

use anyhow::{Context, Result};
use auth::AuthState;
use ente_store::{Counts, File, Store};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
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
    /// A read over the replica. Handled by `query::execute` on the blocking pool.
    Query(QueryRequest),
    /// Placeholder for write commands; see `mutate.rs`.
    Mutate(MutateRequest),
    /// Account settings commands; see `account.rs`.
    Account(AccountRequest),
    Viewer(viewer::ViewerCommand),
    Logout,
    /// A diff sync over the replica. The gallery stamps its live tiles generation:
    /// staged removals belong to exactly that grid.
    Sync {
        generation: u64,
    },
    LoadTimeline {
        limit: usize,
        offset: usize,
    },
    RequestThumbnails {
        requests: Vec<ThumbRequest>,
        priority: u8,
        generation: u64,
        /// Which feature admitted these attempts; answers echo it and fences apply
        /// to this owner only.
        owner: ThumbOwner,
    },
    CancelThumbnails {
        /// In-flight thumbnails to drop: one entry per dropped tile, keyed by the
        /// per-attempt token its admission minted. Retained tiles keep their fetch, so a
        /// `Rest` or scroll reversal never restarts visible downloads (issue #18). Stale
        /// generations are still rejected by `generation`, scoped to `owner`.
        requests: Vec<ThumbRequest>,
        generation: u64,
        owner: ThumbOwner,
    },
    /// CPU-bound feature work (the viewer's Fit decode) on this runtime's blocking pool (PLAN D3),
    /// one at a time on auth's worker (one more waits). A refused or never-started job is dropped.
    Blocking(BlockingJob),
    /// Upload pump commands; see `upload.rs`. The runner's pump answers each
    /// command (signed-out commands get the terminal refusal).
    Upload(UploadCommand),
}

/// A job for [`Command::Blocking`]. The mutex only makes a refused command `Sync` (errors
/// carry it); the job runs once, uncontended.
pub struct BlockingJob(std::sync::Mutex<Box<dyn FnOnce() + Send>>);

impl BlockingJob {
    pub fn new(job: impl FnOnce() + Send + 'static) -> Self {
        Self(std::sync::Mutex::new(Box::new(job)))
    }
    pub(crate) fn run(self) {
        let job = self.0.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
        job();
    }
}

#[derive(Debug)]
pub enum Event {
    Viewer(ViewerReply),
    ViewerProgress {
        ticket: ViewerTicket,
        progress: FetchProgress,
    },
    ViewerWake {
        timer: u64,
        now: tokio::time::Instant,
    },
    /// One per-job upload reply; see `upload.rs`. Every admitted job gets exactly
    /// one terminal reply.
    Upload(UploadReply),
    /// One terminal answer to [`Command::Mutate`]; see `mutate.rs`.
    Mutate(MutateReply),
    /// One terminal answer to [`AccountRequest::VerifyPassword`]; see `account.rs`.
    PasswordVerified {
        attempt: u64,
        ok: bool,
    },
    AuthResult {
        ticket: AuthTicket,
        outcome: AuthOutcome,
    },
    AuthChanged(AuthState),
    /// Where a new login's session was saved.
    SessionStorage(CredentialStorage),
    SyncProgress(Counts),
    /// A sync committed at least one change; consumers reload from the replica.
    SyncDone(Counts),
    /// A sync finished successfully but every diff page was empty: nothing
    /// committed, so a settled consumer must not reload. The initial sync
    /// still answers with this so `Syncing` can settle (see gallery feed).
    SyncUnchanged(Counts),
    Timeline(Vec<File>),
    /// One tagged answer to [`Command::Query`]. The answer echoes the owner, ticket and query
    /// (section, page, collection), so two callers that happen to send equal tickets and equal
    /// queries can still identify their own answer. Every admitted request gets exactly one
    /// answer.
    QueryAnswer {
        owner: QueryOwner,
        ticket: QueryTicket,
        query: Query,
        result: std::result::Result<QueryAnswer, QueryFailure>,
    },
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
        /// The consumer that requested this attempt; each feature matches only its own.
        owner: ThumbOwner,
    },
    /// This requested thumbnail could not be fetched or decrypted; requesting it again retries.
    ThumbnailFailed {
        id: i64,
        generation: u64,
        token: u64,
        message: String,
        /// The consumer that requested this attempt; each feature matches only its own.
        owner: ThumbOwner,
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
        /// The consumer whose batch was rejected; notices never merge across owners.
        owner: ThumbOwner,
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
    MediaWorker,
    Thumbnail,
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
            Self::MediaWorker => "media worker",
            Self::Thumbnail => "thumbnail",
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
struct EngineCore {
    commands: mpsc::Sender<Command>,
    events: Events,
    worker_generation: u64,
    /// Hands out one [`QueryOwner`] per consumer; answers echo it.
    query_owners: AtomicU64,
    /// Hands out one [`ThumbOwner`] per thumbnail consumer (gallery, albums); answers echo it.
    thumb_owners: AtomicU64,
    /// Per-owner thumbnail generation fence: a fence by one consumer never moves another's.
    /// `send` raises the sender's entry; `drain_events` drops answers below it.
    thumb_generations: Mutex<HashMap<ThumbOwner, u64>>,
    /// Live/queued/reserved viewer plaintext files admitted through this handle.
    viewer_plaintext_bound: usize,
}

#[derive(Clone)]
pub struct EngineHandle {
    core: Arc<EngineCore>,
}

impl EngineHandle {
    pub fn worker_generation(&self) -> u64 {
        self.core.worker_generation
    }

    /// Allocates a fresh consumer identity for query requests. Each consumer keeps one and
    /// uses it for every request; the answer echoes it, so equal tickets and equal queries
    /// from different consumers stay distinguishable. Tickets are unique within an owner.
    pub fn query_owner(&self) -> QueryOwner {
        QueryOwner::from_engine(self.core.query_owners.fetch_add(1, Ordering::Relaxed))
    }

    /// Allocates a fresh thumbnail consumer identity. The gallery timeline and the albums
    /// overview each hold one; answers echo it, so equal generations and tokens from the
    /// two features stay distinguishable and a fence by one never drops the other's jobs.
    pub fn thumb_owner(&self) -> ThumbOwner {
        ThumbOwner::from_engine(self.core.thumb_owners.fetch_add(1, Ordering::Relaxed))
    }

    /// The current thumbnail fence for `owner`: what its next request generation must meet.
    /// Features send at this value and fence with one above it; the scheduler checks answers
    /// against the same per-owner fence, so consumers never supersede each other.
    pub fn thumbnail_generation(&self, owner: ThumbOwner) -> u64 {
        lock(&self.core.thumb_generations).get(&owner).copied().unwrap_or(0)
    }

    /// Nonblocking bounded channel. A refusal returns the command and a typed
    /// reason, so owned captures (e.g. a fetched plaintext lease) survive it.
    pub fn send(&self, mut command: Command) -> std::result::Result<(), SendRefused> {
        let core = &self.core;
        let auth_payload_too_large = matches!(
            &command,
            Command::Auth { command, .. } if command.payload_bytes() > MAX_AUTH_PAYLOAD_BYTES
        );
        if auth_payload_too_large {
            return Err(SendRefused {
                command,
                reason: SendRefusal::AuthPayloadTooLarge,
            });
        }
        // Bound protected auth answers; media has its own scheduler budget.
        let queue = lock(&core.events.queue);
        let auth_results_undrained = matches!(&command, Command::Auth { .. })
            && queue.iter().filter(|e| matches!(e, Event::AuthResult { .. })).count() >= 16;
        if auth_results_undrained {
            return Err(SendRefused {
                command,
                reason: SendRefusal::AuthResultsUndrained,
            });
        }
        let viewer_replies_undrained = matches!(
            &command,
            Command::Viewer(viewer::ViewerCommand::Fetch { .. } | viewer::ViewerCommand::Decode { .. })
        ) && queue.iter().filter(|e| matches!(e, Event::Viewer(_))).count() >= 4;
        if viewer_replies_undrained {
            return Err(SendRefused {
                command,
                reason: SendRefusal::ViewerRepliesUndrained,
            });
        }
        // Query answers are one per request and carry bounded pages, but an undrained
        // consumer must not grow the queue with more requests it will never read.
        let query_answers_undrained = matches!(&command, Command::Query(_))
            && queue.iter().filter(|e| matches!(e, Event::QueryAnswer { .. })).count() >= 16;
        if query_answers_undrained {
            return Err(SendRefused {
                command,
                reason: SendRefusal::QueryAnswersUndrained,
            });
        }
        // Undrained wakes are terminal and never evicted: without a bound,
        // firing timers with distinct ids and never draining would grow the
        // queue without limit. Cancel/Close must still pass to retire timers.
        let viewer_wakes_undrained = matches!(&command, Command::Viewer(viewer::ViewerCommand::WakeAt { .. }))
            && queue.iter().filter(|e| matches!(e, Event::ViewerWake { .. })).count() >= 8;
        if viewer_wakes_undrained {
            return Err(SendRefused {
                command,
                reason: SendRefusal::ViewerWakesUndrained,
            });
        }
        if let Command::CancelThumbnails { generation, owner, .. } = &command {
            // A newer generation still fences immediately even if the command queue is full:
            // stale answers are dropped by `drain_events`. A same-generation cancel that hits
            // a full queue is dropped, but that is only wasted bandwidth: answers carry the
            // per-attempt token, so the gallery ignores the orphaned old attempt, and a
            // re-request mints a new token that supersedes the orphan at the scheduler.
            // The fence is per owner: one consumer's fence never moves another's.
            thumbs::fence_thumb_generation(&core.thumb_generations, *owner, *generation);
        }
        let Ok(permit) = core.commands.try_reserve() else {
            return Err(SendRefused {
                command,
                reason: SendRefusal::QueueFullOrClosed,
            });
        };
        if !send_refused::reserve_fetch_plaintext(&mut command, core.viewer_plaintext_bound) {
            return Err(SendRefused {
                command,
                reason: SendRefusal::ViewerPlaintextBound,
            });
        }
        if let Command::RequestThumbnails { generation, owner, .. } = &command {
            thumbs::fence_thumb_generation(&core.thumb_generations, *owner, *generation);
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
        // A thumbnail fence is read under the queue lock: a newer generation's answer pushed
        // between the read and the lock would otherwise be dropped as stale.
        let events = {
            let mut queue = lock_with(&core.events.queue, on_lock);
            // Refusals are produced by this live worker in response to incorrectly
            // tagged requests: retain their echoed ticket so callers receive a terminal
            // rejection. Ordinary completions from retired generations remain stale.
            queue.retain(
                |e| !matches!(e, Event::AuthResult { ticket, .. } if ticket.generation != core.worker_generation && !matches!(e, Event::AuthResult {outcome: AuthOutcome::Refused(_),..})),
            );
            let fenced = lock(&core.thumb_generations);
            drain_current(&mut queue, &fenced)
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

/// Removes an unfinished logout's credentials using only the data directory, for
/// [`Engine::start`]; it runs on the caller's thread only when the cache directory is
/// unusable: a broken cache never leaves logout credentials behind.
pub(crate) fn finish_pending_credential_cleanup(config: &Config) -> Result<()> {
    let vault = session::Vault::new(&config.data_dir, &config.endpoint, config.plaintext_session_fallback)?;
    if vault.signed_out() {
        vault.clear()?;
    }
    Ok(())
}

impl Engine {
    /// Returns immediately. Startup and resume results arrive through events.
    /// Fails with [`AlreadyRunning`] while another engine owns `config.data_dir` or
    /// `config.cache_dir`.
    pub fn start(config: Config, waker: Arc<dyn Fn() + Send + Sync>) -> Result<Self> {
        session::private_dir(&config.data_dir)?;
        let data_lock = lock_dir(&config.data_dir)?;
        let cache_lock: Result<std::fs::File> = (|| {
            session::private_dir(&config.cache_dir)?;
            ensure_separate_dirs(&config.data_dir, &config.cache_dir)?;
            let lock = lock_dir(&config.cache_dir)?;
            // Only the cache owner may sweep: a second engine must not delete a live attempt.
            // A converter-only scratch problem must not block login/sync; opening skips a
            // sweep another owner is running, retries/logs stale cleanup, and the viewer's
            // locate reports a hard scratch error.
            let _ = ente_media::scratch::ScratchRoot::prepare(&config.cache_dir);
            Ok(lock)
        })();
        let cache_lock = match cache_lock {
            Ok(lock) => lock,
            Err(e) => {
                // An unfinished logout's credentials are removed even when the cache is
                // unusable: that cleanup needs only the (locked) data directory.
                if let Err(cleanup) = finish_pending_credential_cleanup(&config) {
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
        let worker_generation = NEXT_WORKER.fetch_add(1, Ordering::Relaxed);
        let worker_events = events.clone();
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
                worker_events.error(Operation::Engine, error);
            }
        })?;
        Ok(Self {
            handle: EngineHandle {
                core: Arc::new(EngineCore {
                    commands,
                    events,
                    worker_generation,
                    query_owners: AtomicU64::new(1),
                    thumb_owners: AtomicU64::new(1),
                    thumb_generations: Mutex::new(HashMap::new()),
                    viewer_plaintext_bound: send_refused::MAX_VIEWER_PLAINTEXT_FILES,
                }),
            },
            stop: Some(stop),
            thread: Some(thread),
        })
    }
    pub fn worker_generation(&self) -> u64 {
        self.handle.worker_generation()
    }

    /// Allocates a fresh consumer identity for query requests; see [`EngineHandle::query_owner`].
    pub fn query_owner(&self) -> QueryOwner {
        self.handle.query_owner()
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
    pub(crate) fn fixture(commands: mpsc::Sender<Command>, events: Events, worker_generation: u64) -> Self {
        Self::fixture_with_bound(commands, events, worker_generation, usize::MAX)
    }

    /// A workerless engine with an explicit viewer plaintext bound.
    #[cfg(test)]
    pub(crate) fn fixture_with_bound(
        commands: mpsc::Sender<Command>,
        events: Events,
        worker_generation: u64,
        viewer_plaintext_bound: usize,
    ) -> Self {
        Self {
            handle: EngineHandle {
                core: Arc::new(EngineCore {
                    commands,
                    events,
                    worker_generation,
                    query_owners: AtomicU64::new(1),
                    thumb_owners: AtomicU64::new(1),
                    thumb_generations: Mutex::new(HashMap::new()),
                    viewer_plaintext_bound,
                }),
            },
            stop: None,
            thread: None,
        }
    }

    /// Nonblocking bounded channel; a refusal returns the command and a typed reason.
    pub fn send(&self, command: Command) -> std::result::Result<(), SendRefused> {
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

/// Thumbnail answers queued before their owner's newer generation was requested are
/// never delivered. Generations fence per owner, so one consumer's fence never drops
/// another's answers.
fn drain_current(queue: &mut VecDeque<Event>, fenced: &HashMap<ThumbOwner, u64>) -> Vec<Event> {
    queue
        .drain(..)
        .filter(|e| match e {
            Event::ThumbnailReady { generation, owner, .. }
            | Event::ThumbnailFailed { generation, owner, .. }
            | Event::ThumbnailsOverloaded { generation, owner, .. } => {
                *generation == fenced.get(owner).copied().unwrap_or(0)
            }
            _ => true,
        })
        .collect()
}

/// Sync can delete a file while its thumbnail is fetched or decrypted, so availability is
/// checked again on the engine thread right before the event is queued. Archived, hidden and
/// trashed files stay available: their own views request those thumbnails.
fn publish_thumbnail(
    events: &Events,
    store: &Mutex<Store>,
    id: i64,
    generation: u64,
    token: u64,
    owner: ThumbOwner,
    jpeg: Vec<u8>,
) {
    match lock(store).is_available(id) {
        Ok(true) => {
            events.push(Event::ThumbnailReady {
                id,
                generation,
                token,
                jpeg,
                owner,
            });
        }
        Ok(false) => {
            events.push(Event::ThumbnailFailed {
                id,
                generation,
                token,
                message: "file is no longer available".into(),
                owner,
            });
        }
        Err(e) => {
            events.push(Event::ThumbnailFailed {
                id,
                generation,
                token,
                message: format!("{e:#}"),
                owner,
            });
        }
    }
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
