//! Executes the engine: feeds commands and task completions to the pure machines
//! (`auth::step`, `engine::Scheduler::step`) and performs the effects they return.
use crate::auth_admission::{self, AdmissionEffect, AdmissionEvent, AdmissionState};
use crate::auth_execution::{Answer, AuthCommand, AuthOutcome, AuthTicket, Fence, FlowState, TokioClock};
use crate::auth_worker::{self, AuthDone, AuthEnv, CommitBarrier, NoBarrier};
use crate::engine::{EngineEffect, EngineEvent, Job, Media, Scheduler, Ticket};
use crate::session::{Client, Vault};
use crate::{
    Command, Config, Event, Events, Operation, auth, claim_replica, clear_cache, enter_owner_cache, lock, media,
    owner_cache, publish_full, publish_thumbnail, replica, replica_owner, trim_cache,
};
use anyhow::Result;
use auth::{AuthEvent, AuthState};
use ente_accounts::{AccountsClient, AccountsClientConfig};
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

struct AuthJob {
    fence: Arc<Fence>,
    abort: task::AbortHandle,
    previous: AuthState,
}

enum Wake {
    Stop,
    Drained,
    Media(std::result::Result<(task::Id, Completed), JoinError>),
    Sync(std::result::Result<(task::Id, ()), JoinError>),
    Command(Option<Command>),
    Auth(std::result::Result<AuthDone, JoinError>),
}

pub(crate) struct Runner {
    config: Config,
    store: Arc<Mutex<Store>>,
    vault: Arc<Vault>,
    events: Events,
    generation: Arc<AtomicU64>,
    client: Arc<AccountsClient>,
    auth: AuthState,
    flow: FlowState,
    worker_generation: u64,
    auth_tasks: JoinSet<AuthDone>,
    clock: Arc<dyn crate::Clock>,
    // Execution handle registry. Phase lives in the fence; identity history in admission.
    auth_job: Option<AuthJob>,
    auth_blocking: Arc<tokio::sync::Semaphore>,
    barrier: Arc<dyn CommitBarrier>,
    admission: AdmissionState,
    scheduler: Scheduler<Arc<Client>>,
    media: JoinSet<Completed>,
    tasks: HashMap<task::Id, Task>,
    sync: JoinSet<()>,
    sync_attempts: HashMap<task::Id, u64>,
    gate: media::CacheGate,
    /// A publish-before-owner reorder has no external symptom yet, so tests probe here.
    #[cfg(test)]
    owner_probe: Option<Arc<dyn Fn(&'static str) + Send + Sync>>,
    viewer: crate::viewer::ViewerRunner,
}

pub(crate) async fn run(
    config: Config,
    mut commands: mpsc::Receiver<Command>,
    mut stopped: oneshot::Receiver<()>,
    events: Events,
    generation: Arc<AtomicU64>,
    worker_generation: u64,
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
    let mut runner = Runner::new(config, vault, events, generation, worker_generation)?;
    runner.resume().await?;
    loop {
        let current = runner.generation.load(Ordering::Acquire);
        let backlog = lock(&runner.events.queue).len();
        runner.apply(EngineEvent::Pump { current, backlog }).await;
        let wake = tokio::select! {
            _ = &mut stopped => Wake::Stop,
            () = runner.events.drained.notified() => Wake::Drained,
            Some(done) = runner.media.join_next_with_id() => Wake::Media(done),
            Some(done) = runner.auth_tasks.join_next() => Wake::Auth(done),
            Some(done) = runner.sync.join_next_with_id() => Wake::Sync(done),
            command = commands.recv() => Wake::Command(command),
        };
        match wake {
            Wake::Stop | Wake::Command(None) => break,
            Wake::Drained => {}
            Wake::Auth(done) => runner.auth_finished(done).await,
            Wake::Media(done) => runner.media_finished(done).await,
            Wake::Sync(done) => {
                let id = match &done {
                    Ok((id, ())) => *id,
                    Err(e) => e.id(),
                };
                if let Err(e) = done
                    && !e.is_cancelled()
                {
                    runner.events.error(Operation::SyncWorker, e);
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
    fn new(
        config: Config,
        vault: Arc<Vault>,
        events: Events,
        generation: Arc<AtomicU64>,
        worker_generation: u64,
    ) -> Result<Self> {
        Self::new_with_viewer(
            config,
            vault,
            events,
            generation,
            worker_generation,
            crate::viewer::ViewerRunner::new,
        )
    }
    fn new_with_viewer(
        config: Config,
        vault: Arc<Vault>,
        events: Events,
        generation: Arc<AtomicU64>,
        worker_generation: u64,
        viewer: impl FnOnce(Events, Arc<dyn crate::Clock>) -> crate::viewer::ViewerRunner,
    ) -> Result<Self> {
        // Photos are scoped to a single account. Logout clears this replica before switching.
        let store = Arc::new(Mutex::new(Store::open(config.data_dir.join("replica.sqlite3"))?));
        let client = Arc::new(AccountsClient::new(
            AccountsClientConfig::new("io.ente.rune").with_origin(&config.endpoint),
        )?);
        let clock: Arc<dyn crate::Clock> = Arc::new(TokioClock);
        Ok(Self {
            config,
            store,
            vault,
            viewer: viewer(events.clone(), clock.clone()),
            events,
            generation,
            client,
            auth: AuthState::SignedOut,
            flow: FlowState::Empty,
            worker_generation,
            auth_tasks: JoinSet::new(),
            clock,
            auth_job: None,
            barrier: Arc::new(NoBarrier),
            admission: AdmissionState::Initial,
            auth_blocking: Arc::new(tokio::sync::Semaphore::new(1)),
            scheduler: Scheduler::new(None),
            media: JoinSet::new(),
            tasks: HashMap::new(),
            sync: JoinSet::new(),
            sync_attempts: HashMap::new(),
            gate: media::CacheGate::default(),
            #[cfg(test)]
            owner_probe: None,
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
                self.events.error(Operation::LogoutStorage, e);
                self.auth = AuthState::SignOutFailed;
            }
            self.events.push(Event::AuthChanged(self.auth.clone()));
            return Ok(());
        }
        let loaded = {
            let vault = self.vault.clone();
            tokio::task::spawn_blocking(move || vault.load_with_backend()).await?
        };
        let mut session = match loaded {
            Ok(s) => s.map(|(client, backend)| (Arc::new(client), backend)),
            Err(e) => {
                self.events.error(Operation::Resume, e);
                None
            }
        };
        if let Some((s, _)) = &session {
            let owner = replica_owner(&self.config.endpoint, s.user_id);
            match claim_replica(&self.store, &self.config.cache_dir, &owner) {
                Ok(_) => {
                    if let Err(e) = self.trim(s.user_id).await {
                        self.events.error(Operation::Cache, e);
                    }
                }
                Err(e) => {
                    self.events.error(Operation::ResumeReplica, e);
                    session = None;
                }
            }
        }
        if let Some((s, backend)) = session {
            self.retire_auth().await;
            self.flow = FlowState::Empty;
            self.auth = AuthState::SignedIn {
                user_id: s.user_id,
                resumed: true,
            };
            self.apply(EngineEvent::SignedIn(s)).await;
            self.events.push(Event::AuthChanged(self.auth.clone()));
            // The UI leaves `Booting` on `AuthChanged` and records the storage
            // backend from this event; the reverse order would be dropped while the UI
            // still shows the boot screen.
            self.events.push(Event::SessionStorage(backend));
        } else {
            self.events.push(Event::AuthChanged(self.auth.clone()));
        }
        Ok(())
    }

    async fn command(&mut self, command: Command) -> Result<()> {
        let current = self.generation.load(Ordering::Acquire);
        match command {
            Command::Viewer(command) => {
                let session = self.scheduler.session().cloned();
                self.viewer.command(
                    command,
                    session,
                    self.store.clone(),
                    self.config.cache_dir.clone(),
                    &self.config.endpoint,
                    self.worker_generation,
                );
            }
            Command::Auth {
                ticket,
                deadline,
                command,
            } => self.start_auth(ticket, deadline, command).await,
            Command::RetireAuth { ticket } => {
                if self.auth_job.as_ref().is_some_and(|job| job.fence.ticket == ticket) {
                    self.retire_auth().await;
                }
            }
            Command::Sync => self.apply(EngineEvent::SyncRequested).await,
            Command::LoadTimeline { limit, offset } => {
                if self.scheduler.session().is_none() {
                    self.events.error(Operation::Timeline, "login required");
                    return Ok(());
                }
                match lock(&self.store).timeline(limit.min(1000), offset) {
                    Ok(files) => self.events.push(Event::Timeline(files)),
                    Err(e) => self.events.error(Operation::Timeline, e),
                }
            }
            Command::RequestThumbnails {
                requests,
                priority,
                generation,
            } => {
                let event = EngineEvent::Thumbnails {
                    requests,
                    priority,
                    generation,
                    current,
                };
                self.apply(event).await;
            }
            Command::CancelThumbnails { requests, generation } => {
                self.apply(EngineEvent::CancelThumbnails {
                    requests,
                    generation,
                    current,
                })
                .await;
            }
            Command::RequestFullFile { id } => self.apply(EngineEvent::FullFile { id }).await,
            Command::Logout => self.apply(EngineEvent::SignOut).await,
        }
        Ok(())
    }

    async fn retire_auth(&mut self) -> bool {
        let Some(job) = self.auth_job.take() else {
            return true;
        };
        let fence = job.fence.clone();
        let retired = fence.retire().await;
        if retired {
            job.abort.abort();
            if self.auth == AuthState::Busy {
                self.auth = job.previous.clone();
            }
        } else {
            self.auth_job = Some(job);
        }
        retired
    }

    async fn start_auth(&mut self, ticket: AuthTicket, deadline: tokio::time::Instant, command: AuthCommand) {
        if ticket.generation != self.worker_generation
            || ticket.attempt == 0
            || auth_admission::step(&mut self.admission, AdmissionEvent::Request(ticket))
                .iter()
                .any(|e| matches!(e, AdmissionEffect::Stale))
        {
            self.refuse(ticket, crate::AuthRefusal::Stale);
            return;
        }
        if self.auth_tasks.len() >= 2 || self.auth_blocking.available_permits() == 0 {
            self.refuse(ticket, crate::AuthRefusal::Busy);
            return;
        }
        let event = match &command {
            AuthCommand::LoginStart { .. } => AuthEvent::Start,
            AuthCommand::Password(_) => AuthEvent::SubmitPassword,
            AuthCommand::Code(_) => {
                if self.auth == AuthState::EmailCode {
                    AuthEvent::SubmitEmailCode
                } else {
                    AuthEvent::SubmitTotp
                }
            }
            AuthCommand::Resend => AuthEvent::Resend,
            AuthCommand::PollPasskey | AuthCommand::PasskeyDeepLink(_) => AuthEvent::PollPasskey,
            AuthCommand::StartAccountRecovery
            | AuthCommand::StartTwoFactorRecovery
            | AuthCommand::Recovery(_)
            | AuthCommand::Logout => AuthEvent::Auxiliary,
        };
        let (next, effect) = auth::step(&self.auth, event);
        if effect.is_none() {
            self.refuse(ticket, crate::AuthRefusal::UnexpectedInput);
            return;
        }
        // A durable winner still owes its success; do not replace its publication slot.
        if !self.retire_auth().await {
            self.refuse(ticket, crate::AuthRefusal::Busy);
            return;
        }
        let previous = self.auth.clone();
        self.auth = next;
        let fence = Arc::new(Fence::new(
            ticket,
            deadline,
            self.clock.clone(),
            matches!(command, AuthCommand::PollPasskey),
        ));
        let env = Arc::new(AuthEnv {
            client: self.client.clone(),
            vault: self.vault.clone(),
            store: self.store.clone(),
            gate: self.gate.clone(),
            config: self.config.clone(),
            barrier: self.barrier.clone(),
            blocking: self.auth_blocking.clone(),
        });
        let session = self.flow.snapshot();
        let abort = self
            .auth_tasks
            .spawn(auth_worker::execute(env, fence.clone(), session, command));
        self.auth_job = Some(AuthJob { fence, abort, previous });
    }

    fn refuse(&self, ticket: AuthTicket, reason: crate::AuthRefusal) {
        self.events.push(Event::AuthResult {
            ticket,
            outcome: AuthOutcome::Refused(reason),
        });
    }

    async fn auth_finished(&mut self, done: std::result::Result<AuthDone, JoinError>) {
        let fence = match done {
            Ok(done) => done.fence,
            Err(error) => {
                let Some(job) = &self.auth_job else {
                    return;
                };
                if job.abort.id() != error.id() {
                    return;
                }
                let fence = job.fence.clone();
                fence.fail().await;
                fence
            }
        };
        let Some(job) = &self.auth_job else {
            return;
        };
        if fence.ticket.generation != self.worker_generation || !Arc::ptr_eq(&job.fence, &fence) {
            return;
        }
        let previous = job.previous.clone();
        let answer = fence.take().await;
        self.auth_job = None;
        let Some(answer) = answer else {
            return;
        };
        let ticket = fence.ticket;
        let outcome = match answer {
            Answer::Challenge(state, flow) => {
                self.flow = FlowState::Ready(flow);
                self.auth = auth::step(&self.auth, AuthEvent::Challenge(state.clone())).0;
                AuthOutcome::Challenge(state)
            }
            Answer::Pending(flow) => {
                self.flow = FlowState::Ready(flow);
                self.auth = auth::step(&self.auth, AuthEvent::Challenge(previous.clone())).0;
                AuthOutcome::PasskeyPending
            }
            Answer::Resent => {
                self.auth = auth::step(&self.auth, AuthEvent::Challenge(previous.clone())).0;
                AuthOutcome::ResendSent
            }
            Answer::Outcome(outcome) => {
                self.auth = auth::step(&self.auth, AuthEvent::Challenge(previous)).0;
                outcome
            }
            Answer::SignedIn(client, storage) => {
                let user_id = client.user_id;
                self.flow = FlowState::Empty;
                // The only writer of the replica owner and owner cache after a save: `save`
                // wiped the replica, nothing else runs before this pass, and sync starts only
                // after `apply` below. Runs on the blocking pool, not `claim_replica` (the
                // just-wiped owner `None` is foreign to it, so it would clear and compact again
                // every login). A worker panic after the save must not publish a session whose
                // cache writes all fail; report and publish; the next start claims the replica.
                let owner = replica_owner(&self.config.endpoint, user_id);
                let store = self.store.clone();
                let cache = self.config.cache_dir.clone();
                match tokio::task::spawn_blocking(move || {
                    let owner_result = lock(&store).set_owner(&owner).map_err(anyhow::Error::from);
                    let cache_result = enter_owner_cache(&cache, &owner).map(|_| ());
                    (owner_result, cache_result)
                })
                .await
                {
                    Ok((owner_result, cache_result)) => {
                        for e in [owner_result, cache_result].into_iter().filter_map(Result::err) {
                            self.events.error(Operation::RecordReplicaOwner, e);
                        }
                    }
                    Err(e) => self.events.error(
                        Operation::RecordReplicaOwner,
                        anyhow::anyhow!("replica owner task failed: {e}"),
                    ),
                }
                self.apply(EngineEvent::SignedIn(client)).await;
                self.events.push(Event::AuthResult {
                    ticket,
                    outcome: AuthOutcome::SignedIn { user_id, storage },
                });
                self.finish_login(user_id, storage);
                return;
            }
        };
        self.events.push(Event::AuthResult { ticket, outcome });
    }

    /// The login Complete arm delegates all auth/storage publication here. Tested
    /// through a fixture runner so reversing the real emission order is observable.
    fn finish_login(&mut self, user_id: i64, storage: crate::CredentialStorage) {
        self.auth = auth::step(
            &self.auth,
            AuthEvent::Authenticated {
                user_id,
                resumed: false,
            },
        )
        .0;
        self.events.push(Event::AuthChanged(self.auth.clone()));
        self.events.push(Event::SessionStorage(storage));
    }

    async fn apply(&mut self, event: EngineEvent<Arc<Client>>) {
        #[cfg(test)]
        if let (EngineEvent::SignedIn(_), Some(probe)) = (&event, &self.owner_probe) {
            probe("publish");
        }
        let effects = self.scheduler.step(event);
        self.perform(effects).await;
    }

    async fn perform(&mut self, effects: Vec<Effect>) {
        let mut queue = VecDeque::from(effects);
        while let Some(effect) = queue.pop_front() {
            match effect {
                EngineEffect::LoginRequired(operation) => self.events.error(operation, "login required"),
                EngineEffect::StartSync { attempt, session } => {
                    #[cfg(test)]
                    if let Some(probe) = &self.owner_probe {
                        probe("start-sync");
                    }
                    let store = self.store.clone();
                    let events = self.events.clone();
                    let handle = self.sync.spawn(async move {
                        if let Err(e) = replica::sync(session, store, &events).await {
                            events.error(Operation::Sync, e);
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
                EngineEffect::Overloaded {
                    generation,
                    requests,
                    watermark,
                } => {
                    self.events.push(Event::ThumbnailsOverloaded {
                        generation,
                        requests,
                        overflowed: false,
                        watermark,
                    });
                }
                EngineEffect::TrimCache => {
                    let Some(user_id) = self.scheduler.session().map(|s| s.user_id) else {
                        continue;
                    };
                    if let Err(e) = self.trim(user_id).await {
                        self.events.error(Operation::Cache, e);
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
                    self.events.error(Operation::MediaWorker, e);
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
        if let Some(job) = deliver {
            let failed = |message: String| Event::ThumbnailFailed {
                id: job.id,
                generation: job.generation,
                token: job.token,
                message,
            };
            match (job.media, result) {
                (_, Some(Ok(Some(Payload::Thumbnail(jpeg))))) => {
                    publish_thumbnail(&self.events, &self.store, job.id, job.generation, job.token, jpeg);
                }
                (_, Some(Ok(Some(Payload::Full(path))))) => {
                    publish_full(&self.events, &self.store, job.id, path);
                }
                // The UI can mark this tile failed and offer a retry.
                (Media::Thumbnail, Some(Err(e))) => self.events.push(failed(format!("{e:#}"))),
                (Media::Thumbnail, None) => self.events.push(failed("media worker stopped".into())),
                (Media::Full, Some(Err(e))) => self.events.error(Operation::Media, e),
                // Not visible, superseded or wiped: still a terminal answer for the tile (a
                // superseded generation's answer is dropped by `drain_events`).
                (Media::Thumbnail, Some(Ok(None))) => self.events.push(failed("thumbnail is not available".into())),
                (Media::Full, Some(Ok(None)) | None) => {}
            }
        }
        // Every completed cache write is counted exactly once here, however its task ended:
        // delivered, stale, or aborted while its blocking write still ran. (The published
        // size is not used: the gate already saw these bytes land on disk.)
        let bytes = self.gate.take_unclaimed();
        self.apply(EngineEvent::Published { bytes }).await;
    }

    /// All work has stopped. A durable record is written first, so an interrupted or failed
    /// logout is finished at the next start instead of resuming the session.
    async fn sign_out(&mut self, mut session: Option<Arc<Client>>) {
        self.viewer.close();
        let displaced = self.auth_job.as_ref().map(|job| job.fence.ticket);
        if !self.retire_auth().await
            && let Some(job) = self.auth_job.take()
        {
            self.barrier.logout_waiting();
            job.fence.wait_commit().await;
            if let Some(Answer::SignedIn(client, _)) = job.fence.take().await {
                session = Some(client);
            }
        }
        if let Some(ticket) = displaced {
            self.refuse(ticket, crate::AuthRefusal::Superseded);
        }
        self.barrier.logout_cleanup();
        self.flow = FlowState::Empty;
        lock(&self.events.queue).retain(|e| matches!(e, Event::AuthResult { .. }));
        // Without the record, a cleanup that failed or a process that died mid-revocation
        // would resume this session at the next start. Change nothing; `Logout` retries.
        if let Err(e) = self.vault.mark_signed_out() {
            self.events.error(
                Operation::Logout,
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
                self.events.error(Operation::RevokeSession, e);
            }
        }
        let event = match self.finish_sign_out().await {
            Ok(()) => AuthEvent::Logout,
            Err(e) => {
                self.events.error(Operation::LogoutStorage, e);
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
            self.events.error(Operation::LogoutReplica, e);
            complete = false;
        }
        // Waits for thumbnail writes still running on blocking workers; later ones are dropped.
        if let Err(e) = self.gate.wipe(|| clear_cache(&self.config.cache_dir)) {
            self.events.error(Operation::LogoutCache, e);
            complete = false;
        }
        let v = self.vault.clone();
        tokio::task::spawn_blocking(move || v.clear()).await??;
        if !complete {
            anyhow::bail!("decrypted local data could not be removed; sign-out is not complete");
        }
        // Compaction must not fail the logout: the replica and cache are already gone.
        if let Err(e) = lock(&self.store).compact() {
            log::warn!("replica compaction failed after logout: {e}");
        }
        // Without a keyring handle a saved keyring credential cannot be confirmed gone; the
        // record keeps blocking its resume until a new login replaces it. That is not a
        // failure: there is nothing more this engine can remove.
        if self.vault.keyring_available()
            && let Err(e) = self.vault.unmark_signed_out()
        {
            self.events.error(Operation::Logout, e);
        }
        Ok(())
    }

    async fn teardown(&mut self) {
        self.viewer.close();
        // Stop ends the consumer's generation, unlike logout. Drop its replies;
        // Engine's runtime drop awaits entered saves before releasing profile locks.
        // A replacement consumer reconciles their durable state through resume.
        self.retire_auth().await;
        self.auth_tasks.abort_all();
        while self.auth_tasks.join_next().await.is_some() {}
        self.sync.abort_all();
        while self.sync.join_next().await.is_some() {}
        for task in self.tasks.values_mut() {
            task.cancel.take();
        }
        self.media.abort_all();
        while self.media.join_next().await.is_some() {}
    }
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "auth_runner_tests.rs"]
mod auth_tests;
