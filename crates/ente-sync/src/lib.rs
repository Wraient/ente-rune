//! Headless Photos engine. One current-thread runtime; at most two blocking workers.
#![forbid(unsafe_code)]

pub mod auth;
mod media;
mod replica;
mod session;

use anyhow::{Context, Result};
use auth::{AuthEvent, AuthState};
use ente_accounts::{
    AccountsClient, AccountsClientConfig,
    login::{LoginFlow, LoginStep},
};
use ente_store::{Counts, File, Store};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};
use tokio::{
    sync::{Notify, mpsc, oneshot, watch},
    task::JoinSet,
};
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
    pub fn start(config: Config, waker: Arc<dyn Fn() + Send + Sync>) -> Result<Self> {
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
                runtime.block_on(run(config, receiver, stopped, worker_events.clone(), worker_generation))
            })();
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

#[derive(Clone)]
struct Pending {
    id: i64,
    /// Thumbnail generation; for a full file, the request number that names its output path.
    generation: u64,
    priority: u8,
    full: bool,
}
struct Completed {
    full: bool,
    id: i64,
    generation: u64,
    result: Result<Option<Payload>>,
}
enum Payload {
    Thumbnail(Vec<u8>),
    Full(PathBuf),
}

/// Thumbnails queued before a newer generation was requested are never delivered.
fn drain_current(queue: &mut VecDeque<Event>, generation: u64) -> Vec<Event> {
    queue
        .drain(..)
        .filter(|e| !matches!(e, Event::ThumbnailReady { generation: g, .. } if *g != generation))
        .collect()
}

/// Next runnable job. Full downloads are serialized: one runs, the latest one waits.
fn next_pending(pending: &mut Vec<Pending>, full_active: bool) -> Option<Pending> {
    let i = pending.iter().position(|p| !(p.full && full_active))?;
    Some(pending.remove(i))
}

/// Logout and account switches delete the cache directory, so it must not contain data.
fn ensure_separate_dirs(data: &Path, cache: &Path) -> Result<()> {
    let (data, cache) = (data.canonicalize()?, cache.canonicalize()?);
    if data.starts_with(&cache) {
        anyhow::bail!("data_dir must not be the cache_dir or inside it");
    }
    Ok(())
}

fn clear_local(store: &Mutex<Store>, cache: &Path) -> Result<()> {
    lock(store).clear()?;
    std::fs::remove_dir_all(cache)?;
    session::private_dir(cache)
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

async fn run(
    config: Config,
    mut commands: mpsc::Receiver<Command>,
    mut stopped: oneshot::Receiver<()>,
    events: Events,
    generation: Arc<AtomicU64>,
) -> Result<()> {
    session::private_dir(&config.data_dir)?;
    session::private_dir(&config.cache_dir)?;
    ensure_separate_dirs(&config.data_dir, &config.cache_dir)?;
    media::clear_full_staging(&config.cache_dir)?;
    trim_cache(&config.cache_dir, config.thumbnail_cache_bytes)?;
    // Photos are scoped to a single account. Logout clears this replica before switching.
    let store = Arc::new(Mutex::new(Store::open(config.data_dir.join("replica.sqlite3"))?));
    let vault = Arc::new(session::Vault::new(&config.data_dir, &config.endpoint)?);
    let loaded = {
        let vault = vault.clone();
        tokio::task::spawn_blocking(move || vault.load()).await?
    };
    let mut session = match loaded {
        Ok(s) => s.map(Arc::new),
        Err(e) => {
            events.error("resume", e);
            None
        }
    };
    if let Some(s) = &session {
        let owner = replica_owner(&config.endpoint, s.user_id);
        if let Err(e) = claim_replica(&store, &config.cache_dir, &owner) {
            events.error("resume replica", e);
            session = None;
        }
    }
    let mut state = if let Some(s) = &session {
        AuthState::SignedIn {
            user_id: s.user_id,
            resumed: true,
        }
    } else {
        AuthState::SignedOut
    };
    events.push(Event::AuthChanged(state.clone()));
    let client = Arc::new(AccountsClient::new(
        AccountsClientConfig::new("io.ente.rune").with_origin(&config.endpoint),
    )?);
    let mut flow = None;
    let mut pending: Vec<Pending> = Vec::new();
    let mut jobs: JoinSet<Completed> = JoinSet::new();
    let mut active: HashMap<tokio::task::Id, (Pending, tokio::task::AbortHandle)> = HashMap::new();
    let (full_stop, _) = watch::channel(false);
    let mut cache_since_trim = 0usize;
    let mut full_requests = 0u64;
    let mut sync_job: Option<tokio::task::JoinHandle<()>> = None;
    loop {
        pending.retain(|p| p.full || p.generation == generation.load(Ordering::Acquire));
        pending.sort_by_key(|p| std::cmp::Reverse(p.priority));
        while jobs.len() < 8 && lock(&events.queue).len() < 48 {
            let full_active = active.values().any(|(p, _)| p.full);
            let Some(p) = next_pending(&mut pending, full_active) else {
                break;
            };
            let Some(s) = session.clone() else { continue };
            let store = store.clone();
            let cache = config.cache_dir.clone();
            let current = generation.clone();
            let metadata = p.clone();
            let mut cancelled = full_stop.subscribe();
            let handle = tokio::runtime::Handle::current();
            let task = jobs.spawn(async move {
                let result = if p.full {
                    tokio::task::spawn_blocking(move || {
                        handle.block_on(async move {
                            if *cancelled.borrow() {
                                return Err(anyhow::anyhow!("full download cancelled"));
                            }
                            tokio::select! {
                                result=media::full_file(s,store,&cache,p.id,p.generation)=>result,
                                _=cancelled.changed()=>Err(anyhow::anyhow!("full download cancelled")),
                            }
                        })
                    })
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|r| r)
                    .map(|p| Some(Payload::Full(p)))
                } else {
                    media::thumbnail(s, store, cache, p.id, p.generation, current)
                        .await
                        .map(|v| v.map(Payload::Thumbnail))
                };
                Completed {
                    full: p.full,
                    id: p.id,
                    generation: p.generation,
                    result,
                }
            });
            active.insert(task.id(), (metadata, task));
        }
        let command = tokio::select! {
            _=&mut stopped=>break,
            _=events.drained.notified()=>continue,
            completed=jobs.join_next_with_id(),if !jobs.is_empty()=>{
                cache_since_trim+=finish_media(completed,&mut active,&events,&store,generation.load(Ordering::Acquire),&config.cache_dir);
                if cache_since_trim>=8*1024*1024 || (jobs.is_empty()&&pending.is_empty()) {if let Err(e)=trim_cache(&config.cache_dir,config.thumbnail_cache_bytes) {events.error("cache",e);} cache_since_trim=0;}
                continue;
            },
            command=commands.recv()=>command,
        };
        let Some(command) = command else { break };
        match command {
            Command::LoginStart { .. }
            | Command::SubmitPassword(_)
            | Command::SubmitEmailOtp(_)
            | Command::SubmitTotp(_) => {
                let previous = state.clone();
                let event = match &command {
                    Command::LoginStart { .. } => AuthEvent::Start,
                    Command::SubmitPassword(_) => AuthEvent::SubmitPassword,
                    Command::SubmitEmailOtp(_) => AuthEvent::SubmitEmailCode,
                    _ => AuthEvent::SubmitTotp,
                };
                let (next, effect) = auth::step(&state, event);
                if effect.is_none() {
                    events.error("auth", "input is not expected in the current auth step");
                    continue;
                }
                state = next;
                events.push(Event::AuthChanged(state.clone()));
                let c = client.clone();
                let handle = tokio::runtime::Handle::current();
                let old_flow = flow.take();
                // Upstream SRP/Argon execute synchronously within async methods.
                // Run the whole flow operation on the bounded blocking pool.
                let result =
                    tokio::task::spawn_blocking(move || handle.block_on(auth_command(c, old_flow, command))).await?;
                match result {
                    (new_flow, Ok(step)) => {
                        flow = new_flow;
                        let next = match step {
                            LoginStep::Password => AuthState::Password,
                            LoginStep::EmailCode => AuthState::EmailCode,
                            LoginStep::SecondFactor { totp, passkey } => AuthState::SecondFactor {
                                totp,
                                passkey_url: if passkey {
                                    flow.as_ref().and_then(|f| f.passkey_url(&client, "ente://app").ok())
                                } else {
                                    None
                                },
                            },
                            LoginStep::Complete(account) => {
                                // Persist the new account only once any previous replica and
                                // decrypted cache are gone, so a restart never pairs them.
                                let v = vault.clone();
                                let saved = match clear_local(&store, &config.cache_dir) {
                                    Ok(()) => tokio::task::spawn_blocking(move || v.save(&account)).await?,
                                    Err(e) => Err(e.context("clear previous account data")),
                                };
                                match saved {
                                    Ok((s, fallback)) => {
                                        let id = s.user_id;
                                        // Unrecorded owners are wiped on the next start.
                                        let owner = replica_owner(&config.endpoint, id);
                                        if let Err(e) = lock(&store).set_owner(&owner) {
                                            events.error("record replica owner", e);
                                        }
                                        session = Some(Arc::new(s));
                                        events.push(Event::SessionStorage {
                                            file_fallback: fallback,
                                        });
                                        AuthState::SignedIn {
                                            user_id: id,
                                            resumed: false,
                                        }
                                    }
                                    Err(e) => {
                                        events.error("save session", e);
                                        AuthState::SignedOut
                                    }
                                }
                            }
                        };
                        state = match next {
                            AuthState::SignedIn { user_id, resumed } => {
                                auth::step(&state, AuthEvent::Authenticated { user_id, resumed }).0
                            }
                            next => auth::step(&state, AuthEvent::Challenge(next)).0,
                        };
                    }
                    (new_flow, Err(e)) => {
                        flow = new_flow;
                        state = previous;
                        events.error("auth", e);
                    }
                }
                events.push(Event::AuthChanged(state.clone()));
            }
            Command::Passkey => events.push(Event::Unsupported {
                url: match &state {
                    AuthState::SecondFactor { passkey_url, .. } => passkey_url.clone(),
                    _ => None,
                },
            }),
            Command::Sync => {
                if sync_job.as_ref().is_some_and(|j| !j.is_finished()) {
                    continue;
                }
                let Some(s) = session.clone() else {
                    events.error("sync", "login required");
                    continue;
                };
                let store = store.clone();
                let events = events.clone();
                sync_job = Some(tokio::spawn(async move {
                    if let Err(e) = replica::sync(s, store, &events).await {
                        events.error("sync", e);
                    }
                }));
            }
            Command::LoadTimeline { limit, offset } => {
                if session.is_none() {
                    events.error("timeline", "login required");
                    continue;
                }
                match lock(&store).timeline(limit.min(1000), offset) {
                    Ok(files) => events.push(Event::Timeline(files)),
                    Err(e) => events.error("timeline", e),
                }
            }
            Command::RequestThumbnails {
                ids,
                priority,
                generation: requested,
            } => {
                if session.is_none() {
                    events.error("thumbnail", "login required");
                    continue;
                }
                if requested != generation.load(Ordering::Acquire) {
                    continue;
                }
                // Drop stale in-flight futures; CPU jobs already executing remain bounded.
                pending.retain(|p| p.full || p.generation == requested);
                for (p, task) in active.values() {
                    if !p.full && p.generation != requested {
                        task.abort();
                    }
                }
                for id in ids.into_iter().take(256) {
                    if pending.len() >= 256 {
                        break;
                    }
                    if !pending.iter().any(|p| p.id == id && !p.full)
                        && !active
                            .values()
                            .any(|(p, _)| p.id == id && !p.full && p.generation == requested)
                    {
                        pending.push(Pending {
                            id,
                            generation: requested,
                            priority,
                            full: false,
                        });
                    }
                }
            }
            Command::CancelThumbnails { generation: requested } => {
                if requested != generation.load(Ordering::Acquire) {
                    continue;
                }
                pending.retain(|p| p.full || p.generation == requested);
                for (p, task) in active.values() {
                    if !p.full && p.generation != requested {
                        task.abort();
                    }
                }
            }
            Command::RequestFullFile { id } => {
                if session.is_none() {
                    events.error("download", "login required");
                    continue;
                }
                pending.retain(|p| !p.full);
                if !active.values().any(|(p, _)| p.full && p.id == id) {
                    full_requests += 1;
                    pending.push(Pending {
                        id,
                        generation: full_requests,
                        priority: 255,
                        full: true,
                    });
                }
            }
            Command::Logout => {
                full_stop.send_replace(true);
                if let Some(job) = sync_job.take() {
                    job.abort();
                    let _ = job.await;
                }
                for (p, task) in active.values() {
                    if !p.full {
                        task.abort();
                    }
                }
                while jobs.join_next().await.is_some() {}
                pending.clear();
                active.clear();
                full_stop.send_replace(false);
                flow = None;
                lock(&events.queue).clear();
                if let Some(s) = session.take() {
                    // Revoke server session, but always clear local state on network failure.
                    if let Err(e) = s
                        .api
                        .post("/users/logout")
                        .json(&serde_json::json!({}))
                        .send()
                        .await
                        .and_then(ente_core::http::Response::error_for_status)
                    {
                        events.error("revoke session", e);
                    }
                }
                if let Err(e) = lock(&store).clear() {
                    events.error("logout replica", e);
                }
                if let Err(e) = std::fs::remove_dir_all(&config.cache_dir) {
                    events.error("logout cache", e);
                }
                if let Err(e) = session::private_dir(&config.cache_dir) {
                    events.error("logout cache directory", e);
                }
                let v = vault.clone();
                if let Err(e) = tokio::task::spawn_blocking(move || v.clear()).await? {
                    events.error("logout storage", e);
                }
                state = auth::step(&state, AuthEvent::Logout).0;
                events.push(Event::AuthChanged(state.clone()));
            }
        }
    }
    if let Some(job) = sync_job {
        job.abort();
        let _ = job.await;
    }
    full_stop.send_replace(true);
    jobs.abort_all();
    while jobs.join_next().await.is_some() {}
    Ok(())
}

fn finish_media(
    completed: Option<std::result::Result<(tokio::task::Id, Completed), tokio::task::JoinError>>,
    active: &mut HashMap<tokio::task::Id, (Pending, tokio::task::AbortHandle)>,
    events: &Events,
    store: &Mutex<Store>,
    generation: u64,
    cache: &Path,
) -> usize {
    match completed {
        Some(Ok((task_id, c))) => {
            active.remove(&task_id);
            if !c.full && c.generation != generation {
                return 0;
            }
            match c.result {
                Ok(Some(Payload::Thumbnail(jpeg))) => publish_thumbnail(events, store, c.id, c.generation, jpeg),
                Ok(Some(Payload::Full(path))) => {
                    publish_full(events, store, cache, c.id, path);
                    0
                }
                Err(e) => {
                    events.error("media", e);
                    0
                }
                _ => 0,
            }
        }
        Some(Err(e)) => {
            active.remove(&e.id());
            if !e.is_cancelled() {
                events.error("media worker", e);
            }
            0
        }
        None => 0,
    }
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

async fn auth_command(
    client: Arc<AccountsClient>,
    mut flow: Option<LoginFlow>,
    command: Command,
) -> (Option<LoginFlow>, Result<LoginStep>) {
    let result = match command {
        Command::LoginStart { email } => match LoginFlow::start(&client, email).await {
            Ok((f, step)) => {
                flow = Some(f);
                Ok(step)
            }
            Err(e) => Err(e.into()),
        },
        command => match flow.as_mut() {
            Some(f) => match command {
                Command::SubmitPassword(password) => f.submit_password(&client, &password).await.map_err(Into::into),
                Command::SubmitEmailOtp(code) | Command::SubmitTotp(code) => {
                    f.submit_code(&client, &code).await.map_err(Into::into)
                }
                _ => unreachable!(),
            },
            None => Err(anyhow::anyhow!("login has not started")),
        },
    };
    (flow, result)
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
