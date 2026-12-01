//! Executes the engine: feeds commands and task completions to the pure machines
//! (`auth::step`, `engine::Scheduler::step`) and performs the effects they return.
use crate::engine::{EngineEffect, EngineEvent, Job, Media, Scheduler, Ticket};
use crate::session::{Client, Vault};
use crate::{
    Command, Config, Event, Events, auth, claim_replica, clear_cache, clear_local, enter_owner_cache, lock, media,
    owner_cache, publish_full, publish_thumbnail, replica, replica_owner, trim_cache,
};
use anyhow::Result;
use auth::{AuthEvent, AuthState};
use ente_accounts::{
    AccountsClient, AccountsClientConfig,
    login::{LoginFlow, LoginStep},
};
use ente_store::Store;
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{
    sync::{mpsc, oneshot},
    task::{self, JoinError, JoinSet},
};

type Effect = EngineEffect<Arc<Client>>;

struct Completed {
    ticket: Ticket,
    result: Result<Option<Payload>>,
}
enum Payload {
    Thumbnail(Vec<u8>),
    Full(PathBuf),
}
/// A running media job. Full downloads run on a blocking worker that `abort` cannot stop;
/// dropping `cancel` signals them instead, and they are always awaited.
struct Task {
    ticket: Ticket,
    abort: task::AbortHandle,
    cancel: Option<oneshot::Sender<()>>,
}

enum Wake {
    Stop,
    Drained,
    Media(std::result::Result<(task::Id, Completed), JoinError>),
    Sync(std::result::Result<(task::Id, ()), JoinError>),
    Command(Option<Command>),
}

pub(crate) struct Runner {
    config: Config,
    store: Arc<Mutex<Store>>,
    vault: Arc<Vault>,
    events: Events,
    generation: Arc<AtomicU64>,
    client: Arc<AccountsClient>,
    auth: AuthState,
    flow: Option<LoginFlow>,
    scheduler: Scheduler<Arc<Client>>,
    media: JoinSet<Completed>,
    tasks: HashMap<task::Id, Task>,
    sync: JoinSet<()>,
    sync_attempts: HashMap<task::Id, u64>,
    gate: media::CacheGate,
}

pub(crate) async fn run(
    config: Config,
    mut commands: mpsc::Receiver<Command>,
    mut stopped: oneshot::Receiver<()>,
    events: Events,
    generation: Arc<AtomicU64>,
) -> Result<()> {
    // `Engine::start` created both directories and checked they are separate.
    let vault = Arc::new(Vault::new(
        &config.data_dir,
        &config.endpoint,
        config.plaintext_session_fallback,
    )?);
    if vault.signed_out() {
        // An unfinished logout removes credentials before any cache step that could fail.
        // `resume` repeats this, reports its error and finishes the rest of the cleanup.
        let v = vault.clone();
        let _ = tokio::task::spawn_blocking(move || v.clear()).await?;
    }
    media::clear_full_staging(&config.cache_dir)?;
    let mut runner = Runner::new(config, vault, events, generation)?;
    runner.resume().await?;
    loop {
        let current = runner.generation.load(Ordering::Acquire);
        let backlog = lock(&runner.events.queue).len();
        runner.apply(EngineEvent::Pump { current, backlog }).await;
        let wake = tokio::select! {
            _ = &mut stopped => Wake::Stop,
            () = runner.events.drained.notified() => Wake::Drained,
            Some(done) = runner.media.join_next_with_id() => Wake::Media(done),
            Some(done) = runner.sync.join_next_with_id() => Wake::Sync(done),
            command = commands.recv() => Wake::Command(command),
        };
        match wake {
            Wake::Stop | Wake::Command(None) => break,
            Wake::Drained => {}
            Wake::Media(done) => runner.media_finished(done).await,
            Wake::Sync(done) => {
                let id = match &done {
                    Ok((id, ())) => *id,
                    Err(e) => e.id(),
                };
                if let Err(e) = done
                    && !e.is_cancelled()
                {
                    runner.events.error("sync worker", e);
                }
                if let Some(attempt) = runner.sync_attempts.remove(&id) {
                    runner.apply(EngineEvent::SyncFinished { attempt }).await;
                }
            }
            Wake::Command(Some(command)) => runner.command(command).await?,
        }
    }
    runner.teardown().await;
    Ok(())
}

/// Removes an unfinished logout's credentials using only the data directory. `Engine::start`
/// runs this (on the caller's thread) only when the cache directory is unusable, so a broken
/// cache never leaves credentials behind that a logout was meant to remove.
pub(crate) fn finish_pending_credential_cleanup(config: &Config) -> Result<()> {
    let vault = Vault::new(&config.data_dir, &config.endpoint, config.plaintext_session_fallback)?;
    if vault.signed_out() {
        vault.clear()?;
    }
    Ok(())
}

impl Runner {
    fn new(config: Config, vault: Arc<Vault>, events: Events, generation: Arc<AtomicU64>) -> Result<Self> {
        // Photos are scoped to a single account. Logout clears this replica before switching.
        let store = Arc::new(Mutex::new(Store::open(config.data_dir.join("replica.sqlite3"))?));
        let client = Arc::new(AccountsClient::new(
            AccountsClientConfig::new("io.ente.rune").with_origin(&config.endpoint),
        )?);
        Ok(Self {
            config,
            store,
            vault,
            events,
            generation,
            client,
            auth: AuthState::SignedOut,
            flow: None,
            scheduler: Scheduler::new(None),
            media: JoinSet::new(),
            tasks: HashMap::new(),
            sync: JoinSet::new(),
            sync_attempts: HashMap::new(),
            gate: media::CacheGate::default(),
        })
    }

    /// This account's directory in the cache root (see `owner_cache`).
    fn cache_of(&self, user_id: i64) -> Result<PathBuf> {
        owner_cache(&self.config.cache_dir, &replica_owner(&self.config.endpoint, user_id))
    }

    /// Trims this account's thumbnails to the budget on the blocking pool, never on the
    /// engine's only async thread.
    async fn trim(&self, user_id: i64) -> Result<()> {
        let dir = self.cache_of(user_id)?;
        let budget = self.config.thumbnail_cache_bytes;
        tokio::task::spawn_blocking(move || trim_cache(&dir, budget)).await?
    }

    /// A durable sign-out record means a logout did not finish: finish it, never resume.
    async fn resume(&mut self) -> Result<()> {
        if self.vault.signed_out() {
            if let Err(e) = self.finish_sign_out().await {
                self.events.error("logout storage", e);
                self.auth = AuthState::SignOutFailed;
            }
            self.events.push(Event::AuthChanged(self.auth.clone()));
            return Ok(());
        }
        let loaded = {
            let vault = self.vault.clone();
            tokio::task::spawn_blocking(move || vault.load()).await?
        };
        let mut session = match loaded {
            Ok(s) => s.map(Arc::new),
            Err(e) => {
                self.events.error("resume", e);
                None
            }
        };
        if let Some(s) = &session {
            let owner = replica_owner(&self.config.endpoint, s.user_id);
            match claim_replica(&self.store, &self.config.cache_dir, &owner) {
                Ok(_) => {
                    if let Err(e) = self.trim(s.user_id).await {
                        self.events.error("cache", e);
                    }
                }
                Err(e) => {
                    self.events.error("resume replica", e);
                    session = None;
                }
            }
        }
        if let Some(s) = session {
            self.auth = AuthState::SignedIn {
                user_id: s.user_id,
                resumed: true,
            };
            self.apply(EngineEvent::SignedIn(s)).await;
        }
        self.events.push(Event::AuthChanged(self.auth.clone()));
        Ok(())
    }

    async fn command(&mut self, command: Command) -> Result<()> {
        let current = self.generation.load(Ordering::Acquire);
        match command {
            Command::LoginStart { .. }
            | Command::SubmitPassword(_)
            | Command::SubmitEmailOtp(_)
            | Command::SubmitTotp(_) => self.login(command).await?,
            Command::Passkey => self.events.push(Event::Unsupported {
                url: match &self.auth {
                    AuthState::SecondFactor { passkey_url, .. } => passkey_url.clone(),
                    _ => None,
                },
            }),
            Command::Sync => self.apply(EngineEvent::SyncRequested).await,
            Command::LoadTimeline { limit, offset } => {
                if self.scheduler.session().is_none() {
                    self.events.error("timeline", "login required");
                    return Ok(());
                }
                match lock(&self.store).timeline(limit.min(1000), offset) {
                    Ok(files) => self.events.push(Event::Timeline(files)),
                    Err(e) => self.events.error("timeline", e),
                }
            }
            Command::RequestThumbnails {
                ids,
                priority,
                generation,
            } => {
                let event = EngineEvent::Thumbnails {
                    ids,
                    priority,
                    generation,
                    current,
                };
                self.apply(event).await;
            }
            Command::CancelThumbnails { generation } => {
                self.apply(EngineEvent::CancelThumbnails { generation, current }).await;
            }
            Command::RequestFullFile { id } => self.apply(EngineEvent::FullFile { id }).await,
            Command::Logout => self.apply(EngineEvent::SignOut).await,
        }
        Ok(())
    }

    async fn login(&mut self, command: Command) -> Result<()> {
        let previous = self.auth.clone();
        let event = match &command {
            Command::LoginStart { .. } => AuthEvent::Start,
            Command::SubmitPassword(_) => AuthEvent::SubmitPassword,
            Command::SubmitEmailOtp(_) => AuthEvent::SubmitEmailCode,
            _ => AuthEvent::SubmitTotp,
        };
        let (next, effect) = auth::step(&self.auth, event);
        if effect.is_none() {
            self.events
                .error("auth", "input is not expected in the current auth step");
            return Ok(());
        }
        self.auth = next;
        self.events.push(Event::AuthChanged(self.auth.clone()));
        let c = self.client.clone();
        let handle = tokio::runtime::Handle::current();
        let old_flow = self.flow.take();
        // Upstream SRP/Argon execute synchronously within async methods.
        // Run the whole flow operation on the bounded blocking pool.
        let (new_flow, result) =
            tokio::task::spawn_blocking(move || handle.block_on(auth_command(c, old_flow, command))).await?;
        self.flow = new_flow;
        let step = match result {
            Ok(step) => step,
            Err(e) => {
                self.auth = previous;
                self.events.error("auth", e);
                self.events.push(Event::AuthChanged(self.auth.clone()));
                return Ok(());
            }
        };
        let next = match step {
            LoginStep::Password => AuthState::Password,
            LoginStep::EmailCode => AuthState::EmailCode,
            LoginStep::SecondFactor { totp, passkey } => AuthState::SecondFactor {
                totp,
                passkey_url: if passkey {
                    (self.flow.as_ref()).and_then(|f| f.passkey_url(&self.client, "ente://app").ok())
                } else {
                    None
                },
            },
            LoginStep::Complete(account) => {
                // Persist the new account only once any previous replica and
                // decrypted cache are gone, so a restart never pairs them.
                let v = self.vault.clone();
                let saved = match self.gate.wipe(|| clear_local(&self.store, &self.config.cache_dir)) {
                    Ok(()) => tokio::task::spawn_blocking(move || v.save(&account)).await?,
                    Err(e) => Err(e.context("clear previous account data")),
                };
                match saved {
                    Ok((s, storage)) => {
                        let id = s.user_id;
                        // Unrecorded owners are wiped on the next start.
                        let owner = replica_owner(&self.config.endpoint, id);
                        if let Err(e) = lock(&self.store).set_owner(&owner) {
                            self.events.error("record replica owner", e);
                        }
                        if let Err(e) = enter_owner_cache(&self.config.cache_dir, &owner) {
                            self.events.error("cache", e);
                        }
                        self.apply(EngineEvent::SignedIn(Arc::new(s))).await;
                        self.events.push(Event::SessionStorage(storage));
                        AuthState::SignedIn {
                            user_id: id,
                            resumed: false,
                        }
                    }
                    Err(e) => {
                        self.events.error("save session", e);
                        AuthState::SignedOut
                    }
                }
            }
        };
        self.auth = match next {
            AuthState::SignedIn { user_id, resumed } => {
                auth::step(&self.auth, AuthEvent::Authenticated { user_id, resumed }).0
            }
            next => auth::step(&self.auth, AuthEvent::Challenge(next)).0,
        };
        self.events.push(Event::AuthChanged(self.auth.clone()));
        Ok(())
    }

    async fn apply(&mut self, event: EngineEvent<Arc<Client>>) {
        let effects = self.scheduler.step(event);
        self.perform(effects).await;
    }

    async fn perform(&mut self, effects: Vec<Effect>) {
        let mut queue = VecDeque::from(effects);
        while let Some(effect) = queue.pop_front() {
            match effect {
                EngineEffect::LoginRequired(operation) => self.events.error(operation, "login required"),
                EngineEffect::StartSync { attempt, session } => {
                    let store = self.store.clone();
                    let events = self.events.clone();
                    let handle = self.sync.spawn(async move {
                        if let Err(e) = replica::sync(session, store, &events).await {
                            events.error("sync", e);
                        }
                    });
                    self.sync_attempts.insert(handle.id(), attempt);
                }
                EngineEffect::StopSync => {
                    self.sync.abort_all();
                    while self.sync.join_next().await.is_some() {}
                    self.sync_attempts.clear();
                }
                EngineEffect::StartMedia { ticket, job, session } => self.start_media(ticket, job, session),
                EngineEffect::Abort(ticket) => {
                    if let Some(task) = self.tasks.values_mut().find(|t| t.ticket == ticket) {
                        match task.cancel.take() {
                            Some(cancel) => drop(cancel),
                            None => task.abort.abort(),
                        }
                    }
                }
                EngineEffect::DrainMedia => {
                    while self.media.join_next().await.is_some() {}
                    self.tasks.clear();
                }
                // Only `media_finished` has a payload to deliver; it handles this itself.
                EngineEffect::Deliver(_) => {}
                EngineEffect::Overloaded { generation, ids } => {
                    self.events.push(Event::ThumbnailsOverloaded {
                        generation,
                        ids,
                        overflowed: false,
                    });
                }
                EngineEffect::TrimCache => {
                    let Some(user_id) = self.scheduler.session().map(|s| s.user_id) else {
                        continue;
                    };
                    if let Err(e) = self.trim(user_id).await {
                        self.events.error("cache", e);
                    }
                }
                EngineEffect::SignedOut { session } => self.sign_out(session).await,
            }
        }
    }

    fn start_media(&mut self, ticket: Ticket, job: Job, session: Arc<Client>) {
        let store = self.store.clone();
        // Fails only if hashing fails; the job then reports the error as its result.
        let cache = self.cache_of(session.user_id);
        let (gate, epoch) = (self.gate.clone(), self.gate.epoch());
        let current = self.generation.clone();
        let (cancel, cancelled) = match job.media {
            Media::Full => {
                let (tx, rx) = oneshot::channel::<()>();
                (Some(tx), Some(rx))
            }
            Media::Thumbnail => (None, None),
        };
        let handle = tokio::runtime::Handle::current();
        let abort = self.media.spawn(async move {
            let result = match (cache, cancelled) {
                (Err(e), _) => Err(e),
                (Ok(cache), Some(cancelled)) => tokio::task::spawn_blocking(move || {
                    handle.block_on(async move {
                        // The sender is dropped (never sent) to cancel; either way stop.
                        tokio::select! {
                            biased;
                            _ = cancelled => Err(anyhow::anyhow!("full download cancelled")),
                            result = media::full_file(session, store, &cache, job.id, job.generation) => result,
                        }
                    })
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r)
                .map(|p| Some(Payload::Full(p))),
                (Ok(dir), None) => {
                    let thumbnails = media::ThumbnailCache { dir, gate, epoch };
                    media::thumbnail(session, store, thumbnails, job.id, job.generation, current)
                        .await
                        .map(|v| v.map(Payload::Thumbnail))
                }
            };
            Completed { ticket, result }
        });
        self.tasks.insert(abort.id(), Task { ticket, abort, cancel });
    }

    async fn media_finished(&mut self, done: std::result::Result<(task::Id, Completed), JoinError>) {
        let (ticket, result) = match done {
            Ok((id, completed)) => {
                self.tasks.remove(&id);
                (completed.ticket, Some(completed.result))
            }
            Err(e) => {
                let Some(task) = self.tasks.remove(&e.id()) else {
                    return;
                };
                if !e.is_cancelled() {
                    self.events.error("media worker", e);
                }
                (task.ticket, None)
            }
        };
        let current = self.generation.load(Ordering::Acquire);
        let deliver = (self
            .scheduler
            .step(EngineEvent::MediaFinished { ticket, current })
            .into_iter())
        .find_map(|effect| match effect {
            EngineEffect::Deliver(job) => Some(job),
            _ => None,
        });
        let mut bytes = 0;
        if let Some(job) = deliver {
            let failed = |message: String| Event::ThumbnailFailed {
                id: job.id,
                generation: job.generation,
                message,
            };
            match (job.media, result) {
                (_, Some(Ok(Some(Payload::Thumbnail(jpeg))))) => {
                    bytes = publish_thumbnail(&self.events, &self.store, job.id, job.generation, jpeg);
                }
                (_, Some(Ok(Some(Payload::Full(path))))) => {
                    publish_full(&self.events, &self.store, job.id, path);
                }
                // The UI can mark this tile failed and offer a retry.
                (Media::Thumbnail, Some(Err(e))) => self.events.push(failed(format!("{e:#}"))),
                (Media::Thumbnail, None) => self.events.push(failed("media worker stopped".into())),
                (Media::Full, Some(Err(e))) => self.events.error("media", e),
                // Not visible, superseded or wiped: still a terminal answer for the tile (a
                // superseded generation's answer is dropped by `drain_events`).
                (Media::Thumbnail, Some(Ok(None))) => self.events.push(failed("thumbnail is not available".into())),
                (Media::Full, Some(Ok(None)) | None) => {}
            }
        }
        self.apply(EngineEvent::Published { bytes }).await;
    }

    /// All work has stopped. A durable record is written first, so an interrupted or failed
    /// logout is finished at the next start instead of resuming the session.
    async fn sign_out(&mut self, session: Option<Arc<Client>>) {
        self.flow = None;
        lock(&self.events.queue).clear();
        // Without the record, a cleanup that failed or a process that died mid-revocation
        // would resume this session at the next start. Change nothing; `Logout` retries.
        if let Err(e) = self.vault.mark_signed_out() {
            self.events.error(
                "logout",
                e.context("could not record the sign-out; nothing was removed"),
            );
            if let Some(s) = session {
                self.scheduler.step(EngineEvent::SignOutAborted(s));
            }
            self.auth = auth::step(&self.auth, AuthEvent::SignOutFailed).0;
            self.events.push(Event::AuthChanged(self.auth.clone()));
            return;
        }
        if let Some(s) = session {
            // Revoke server session, but always clear local state on network failure.
            if let Err(e) = s
                .api
                .post("/users/logout")
                .json(&serde_json::json!({}))
                .send()
                .await
                .and_then(ente_core::http::Response::error_for_status)
            {
                self.events.error("revoke session", e);
            }
        }
        let event = match self.finish_sign_out().await {
            Ok(()) => AuthEvent::Logout,
            Err(e) => {
                self.events.error("logout storage", e);
                AuthEvent::SignOutFailed
            }
        };
        self.auth = auth::step(&self.auth, event).0;
        self.events.push(Event::AuthChanged(self.auth.clone()));
    }

    /// Clears the replica, cache and credentials. Errs only while credentials remain; the
    /// sign-out record is removed only once everything is gone, so a start retries the rest.
    /// Fails, keeping the record, while the replica or cache could not be removed, so the UI
    /// shows `SignOutFailed` and `Logout` retries.
    async fn finish_sign_out(&self) -> Result<()> {
        let mut complete = true;
        if let Err(e) = lock(&self.store).clear() {
            self.events.error("logout replica", e);
            complete = false;
        }
        // Waits for thumbnail writes still running on blocking workers; later ones are dropped.
        if let Err(e) = self.gate.wipe(|| clear_cache(&self.config.cache_dir)) {
            self.events.error("logout cache", e);
            complete = false;
        }
        let v = self.vault.clone();
        tokio::task::spawn_blocking(move || v.clear()).await??;
        if !complete {
            anyhow::bail!("decrypted local data could not be removed; sign-out is not complete");
        }
        // Without a keyring handle a saved keyring credential cannot be confirmed gone; the
        // record keeps blocking its resume until a new login replaces it. That is not a
        // failure: there is nothing more this engine can remove.
        if self.vault.keyring_available()
            && let Err(e) = self.vault.unmark_signed_out()
        {
            self.events.error("logout", e);
        }
        Ok(())
    }

    async fn teardown(&mut self) {
        self.sync.abort_all();
        while self.sync.join_next().await.is_some() {}
        for task in self.tasks.values_mut() {
            task.cancel.take();
        }
        self.media.abort_all();
        while self.media.join_next().await.is_some() {}
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::test_vault_with_session;
    use crate::tests::replica_with_file;
    use anyhow::Context;
    use ente_core::{
        Session,
        crypto::{Key, SecretKey},
        http::{Api, ApiConfig, Http},
    };

    const ORIGIN: &str = "https://test.invalid";

    fn client(user_id: i64) -> Result<Arc<Client>> {
        Ok(Arc::new(Client {
            session: Session::new(
                ApiConfig::new(ORIGIN.into()),
                user_id,
                Key::generate(),
                Key::generate(),
                SecretKey::try_from_slice(&[4; 32])?,
            )?,
            thumbnails: Api::new(Http::new()?, ApiConfig::new(ORIGIN.into())),
            production: false,
        }))
    }

    /// A signed-in runner whose replica holds file 33 and whose vault holds a session.
    fn signed_in_runner(dir: &std::path::Path) -> Result<Runner> {
        let config = Config {
            endpoint: ORIGIN.into(),
            data_dir: dir.join("data"),
            cache_dir: dir.join("cache"),
            thumbnail_cache_bytes: 1 << 20,
            plaintext_session_fallback: true,
        };
        crate::session::private_dir(&config.data_dir)?;
        crate::session::private_dir(&config.cache_dir)?;
        let vault = Arc::new(test_vault_with_session(&config.data_dir, ORIGIN, 7)?);
        let events = Events {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            waker: Arc::new(|| ()),
            drained: Arc::new(tokio::sync::Notify::new()),
        };
        let mut runner = Runner::new(config, vault, events, Arc::new(AtomicU64::new(0)))?;
        runner.store = Arc::new(Mutex::new(replica_with_file(33)?));
        enter_owner_cache(&runner.config.cache_dir, &replica_owner(ORIGIN, 7))?;
        runner.scheduler = Scheduler::new(Some(client(7)?));
        runner.auth = AuthState::SignedIn {
            user_id: 7,
            resumed: true,
        };
        Ok(runner)
    }

    fn drain(runner: &Runner) -> Vec<Event> {
        lock(&runner.events.queue).drain(..).collect()
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn sign_out_that_cannot_be_recorded_changes_nothing_and_can_be_retried() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let mut runner = signed_in_runner(dir.path())?;
        let thumb = runner.cache_of(7)?.join("33.jpg");
        crate::session::private_write(&thumb, b"jpeg")?;
        let data = runner.config.data_dir.clone();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o500))?;
        if std::fs::write(data.join("probe"), b"").is_ok() {
            return Ok(()); // Permissions are not enforced (running as root).
        }
        runner.apply(EngineEvent::SignOut).await;
        let events = drain(&runner);
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700))?;
        assert_eq!(runner.auth, AuthState::SignOutFailed);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::AuthChanged(AuthState::SignedOut))),
            "{events:?}"
        );
        // Nothing was half-cleaned: credentials, replica and cache are intact.
        assert_eq!(runner.vault.load()?.context("credentials removed")?.user_id, 7);
        assert_eq!(lock(&runner.store).counts()?.files, 1);
        assert!(thumb.exists());
        // The session is kept so that the retry can revoke it.
        assert!(matches!(
            runner.scheduler.step(EngineEvent::SignOut)[..],
            [EngineEffect::SignedOut { session: Some(_) }]
        ));
        // The retry (here without revocation, which needs the network) completes the logout.
        runner.sign_out(None).await;
        assert_eq!(runner.auth, AuthState::SignedOut);
        assert!(runner.vault.load()?.is_none());
        assert_eq!(lock(&runner.store).counts()?.files, 0);
        assert!(!thumb.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn sign_out_stays_retryable_until_decrypted_cache_is_removed() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let mut runner = signed_in_runner(dir.path())?;
        let owner = runner.cache_of(7)?;
        crate::session::private_write(&owner.join("33.jpg"), b"jpeg")?;
        std::fs::set_permissions(&owner, std::fs::Permissions::from_mode(0o500))?;
        if std::fs::write(owner.join("probe"), b"").is_ok() {
            return Ok(()); // Permissions are not enforced (running as root).
        }
        runner.sign_out(None).await;
        std::fs::set_permissions(&owner, std::fs::Permissions::from_mode(0o700))?;
        assert_eq!(runner.auth, AuthState::SignOutFailed);
        assert!(
            runner.vault.signed_out(),
            "sign-out record removed before cleanup finished"
        );
        assert!(runner.vault.load()?.is_none());
        runner.sign_out(None).await;
        assert_eq!(runner.auth, AuthState::SignedOut);
        assert!(!owner.exists());
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn failed_thumbnail_reports_its_id_and_generation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut runner = signed_in_runner(dir.path())?;
        // File 33's stored envelope ("{}") cannot be opened, so the fetch fails offline.
        runner.generation.store(4, Ordering::Release);
        runner
            .apply(EngineEvent::Thumbnails {
                ids: vec![33],
                priority: 1,
                generation: 4,
                current: 4,
            })
            .await;
        runner.apply(EngineEvent::Pump { current: 4, backlog: 0 }).await;
        let done = runner.media.join_next_with_id().await.context("no job started")?;
        runner.media_finished(done).await;
        let events = drain(&runner);
        assert!(
            events.iter().any(|e| matches!(
                e,
                Event::ThumbnailFailed {
                    id: 33,
                    generation: 4,
                    ..
                }
            )),
            "{events:?}"
        );
        Ok(())
    }
}
