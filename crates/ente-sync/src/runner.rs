//! Executes the engine: feeds commands and task completions to the pure machines
//! (`auth::step`, `engine::Scheduler::step`) and performs the effects they return.
use crate::auth_admission::{self, AdmissionEffect, AdmissionEvent, AdmissionState};
use crate::auth_execution::{Answer, AuthCommand, AuthOutcome, AuthTicket, Fence, FlowState, TokioClock};
use crate::auth_worker::{self, AuthDone, AuthEnv, CommitBarrier, NoBarrier};
use crate::engine::{EngineEffect, EngineEvent, Job, Scheduler, Ticket};
use crate::session::{Client, FenceReason, Vault};
use crate::{
    Command, Config, Event, Events, Operation, auth, claim_replica, clear_cache, enter_owner_cache, lock, media,
    owner_cache, publish_thumbnail, replica, replica_owner, trim_cache,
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

#[path = "runner_queries.rs"]
mod query_plumbing;
#[path = "runner_types.rs"]
mod types;
#[path = "runner_upload.rs"]
mod upload_plumbing;
#[path = "runner_viewer.rs"]
mod viewer_plumbing;
use types::{AuthJob, Completed, Payload, Task};

enum Wake {
    Stop,
    Drained,
    Media(std::result::Result<(task::Id, Completed), JoinError>),
    Sync(std::result::Result<(task::Id, ()), JoinError>),
    Query(std::result::Result<(task::Id, crate::query::QueryDone), JoinError>),
    Command(Option<Command>),
    Auth(std::result::Result<AuthDone, JoinError>),
    Upload,
}
pub(crate) struct Runner {
    config: Config,
    store: Arc<Mutex<Store>>,
    vault: Arc<Vault>,
    events: Events,
    /// Gallery generation the running/next sync's removals belong to, taken from
    /// `Command::Sync` (the gallery stamps its live tiles generation). A mid-sync Clear
    /// moves the gallery past it, so the gallery ignores the stale removals and the
    /// sync's reload refills the grid.
    sync_epoch: u64,
    client: Arc<AccountsClient>,
    auth: AuthState,
    flow: FlowState,
    worker_generation: u64,
    auth_tasks: JoinSet<AuthDone>,
    clock: Arc<dyn crate::Clock>,
    // Execution handle registry. Phase lives in the fence; identity history in admission.
    auth_job: Option<AuthJob>,
    /// The pool worker auth and feature jobs share; the other stays free (logout's sign-out record).
    auth_blocking: Arc<tokio::sync::Semaphore>,
    /// Two `Command::Blocking` jobs, running or waiting for `auth_blocking`, so captures stay bounded.
    feature_blocking: Arc<tokio::sync::Semaphore>,
    barrier: Arc<dyn CommitBarrier>,
    admission: AdmissionState,
    scheduler: Scheduler<Arc<Client>>,
    media: JoinSet<Completed>,
    tasks: HashMap<task::Id, Task>,
    sync: JoinSet<()>,
    sync_attempts: HashMap<task::Id, u64>,
    /// Replica read queries on the blocking pool; retired attempts are dropped at completion.
    queries: JoinSet<crate::query::QueryDone>,
    query_tasks: HashMap<task::Id, (crate::query::QueryOwner, crate::query::QueryTicket, crate::query::Query)>,
    /// Bumped on sign-out/teardown so blocking reads stop at their next checkpoint.
    query_epoch: Arc<AtomicU64>,
    /// Held by a blocking read, acquired before spawn_blocking; bounds raw query work even
    /// after an async wrapper is aborted.
    query_permits: Arc<tokio::sync::Semaphore>,
    /// Reported removals for the current gallery generation, kept across sync retries.
    removal_ledger: Arc<Mutex<replica::RemovalLedger>>,
    gate: media::CacheGate,
    /// A publish-before-owner reorder has no external symptom yet, so tests probe here.
    #[cfg(test)]
    owner_probe: Option<Arc<dyn Fn(&'static str) + Send + Sync>>,
    viewer: crate::viewer::ViewerRunner,
    /// Upload pump, built lazily for the signed-in user (see `runner_upload.rs`).
    upload: Option<crate::upload_pump::UploadPump>,
    /// Wakes the loop when an upload worker answers; one permit is retained so
    /// an answer arriving between drain and select is never lost.
    upload_notify: Arc<tokio::sync::Notify>,
}
pub(crate) async fn run(
    config: Config,
    mut commands: mpsc::Receiver<Command>,
    mut stopped: oneshot::Receiver<()>,
    events: Events,
    worker_generation: u64,
) -> Result<()> {
    // `Engine::start` created both directories and checked they are separate.
    let vault = Arc::new(Vault::new(
        &config.data_dir,
        &config.endpoint,
        config.plaintext_session_fallback,
    )?);
    // An unfinished logout removes credentials before any cache step that could fail;
    // `resume` repeats this, reports its error and finishes the rest of the cleanup.
    let v = vault.clone();
    let _ = tokio::task::spawn_blocking(move || v.signed_out().then(|| v.clear())).await?;
    media::clear_full_staging(&config.cache_dir)?;
    let mut runner = Runner::new(config, vault, events, worker_generation)?;
    runner.resume().await?;
    loop {
        let backlog = lock(&runner.events.queue).len();
        runner.apply(EngineEvent::Pump { backlog }).await;
        runner.drain_upload().await;
        let wake = tokio::select! {
            _ = &mut stopped => Wake::Stop,
            () = runner.events.drained.notified() => Wake::Drained,
            Some(done) = runner.media.join_next_with_id() => Wake::Media(done),
            Some(done) = runner.auth_tasks.join_next() => Wake::Auth(done),
            Some(done) = runner.sync.join_next_with_id() => Wake::Sync(done),
            Some(done) = runner.queries.join_next_with_id() => Wake::Query(done),
            () = runner.upload_notify.notified() => Wake::Upload,
            command = commands.recv() => Wake::Command(command),
        };
        match wake {
            Wake::Stop | Wake::Command(None) => break,
            Wake::Drained | Wake::Upload => {}
            Wake::Auth(done) => runner.auth_finished(done).await,
            Wake::Media(done) => runner.media_finished(done).await,
            Wake::Query(done) => runner.query_finished(done).await,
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

impl Runner {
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

    /// A durable fence means cleanup did not finish: finish it, never resume.
    async fn resume(&mut self) -> Result<()> {
        let vault = self.vault.clone();
        let fence = tokio::task::spawn_blocking(move || vault.signed_out().then(|| vault.fence_reason())).await?;
        if let Some(reason) = fence {
            if let Err(e) = self.finish_sign_out(reason).await {
                self.events.error(Operation::LogoutStorage, e);
                // A failed explicit logout keeps `Logout` retry; an unconfirmed save admits
                // sign-in, whose save repeats this cleanup before writing (#38).
                self.auth = match reason {
                    FenceReason::Logout => AuthState::SignOutFailed,
                    FenceReason::UnconfirmedSave => AuthState::SignedOut,
                };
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
        match command {
            Command::Query(request) => self.start_query(request),
            Command::Mutate(request) => {
                let session = self.scheduler.session().cloned();
                if crate::mutate::dispatch(&self.events, session, self.store.clone(), request).await {
                    self.apply(EngineEvent::SyncRequested).await;
                }
            }
            Command::Account(request) => crate::account::handle(&request),
            Command::Viewer(command) => self.viewer_command(command),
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
            Command::Sync { generation } => {
                // The gallery stamps its live tiles generation: staged removals belong to
                // exactly that grid, so a mid-sync Clear moves the gallery past them.
                self.sync_epoch = generation;
                self.apply(EngineEvent::SyncRequested).await;
            }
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
                owner,
            } => {
                let event = EngineEvent::Thumbnails {
                    requests,
                    priority,
                    generation,
                    owner,
                };
                self.apply(event).await;
            }
            Command::CancelThumbnails {
                requests,
                generation,
                owner,
            } => {
                self.apply(EngineEvent::CancelThumbnails {
                    requests,
                    generation,
                    owner,
                })
                .await;
            }
            // Fire and forget: the job answers through its own channel; the pool bounds threads.
            // A saturated lane refuses (drops) the job, so queued captures stay bounded.
            Command::Blocking(job) => self.feature_job(job),
            Command::Upload(command) => self.upload_command(command).await,
            Command::Logout => {
                self.shutdown_upload();
                self.apply(EngineEvent::SignOut).await;
            }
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
            AuthCommand::ChangePassword(_) => AuthEvent::ChangePassword,
            AuthCommand::StartAccountRecovery
            | AuthCommand::StartTwoFactorRecovery(_)
            | AuthCommand::Recovery(_)
            | AuthCommand::Logout => AuthEvent::Auxiliary,
        };
        let (next, effect) = auth::step(&self.auth, event);
        if effect.is_none() {
            self.refuse(ticket, crate::AuthRefusal::UnexpectedInput);
            return;
        }
        // A password reset is only meaningful while the recovery sign-in still holds the
        // key attributes it needs; a reset command after an unrelated login cannot run.
        if matches!(command, AuthCommand::ChangePassword(_)) && !matches!(self.flow, FlowState::PasswordReset(_)) {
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
            Answer::PasswordChanged => {
                self.flow = FlowState::Empty;
                self.auth = auth::step(&self.auth, AuthEvent::Challenge(previous.clone())).0;
                AuthOutcome::PasswordChanged
            }
            Answer::Outcome(outcome) => {
                self.auth = auth::step(&self.auth, AuthEvent::Challenge(previous)).0;
                outcome
            }
            Answer::SignedIn(client, storage, password_reset) => {
                let user_id = client.user_id;
                self.flow = match password_reset {
                    Some(reset) => FlowState::PasswordReset(reset),
                    None => FlowState::Empty,
                };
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

    /// The login Complete arm delegates publication here; a fixture makes the order observable.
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
                    let (store, events) = (self.store.clone(), self.events.clone());
                    let (epoch, ledger) = (self.sync_epoch, self.removal_ledger.clone());
                    let handle = self.sync.spawn(async move {
                        if let Err(e) = replica::sync(session, store, &events, epoch, ledger).await {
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
                    if let Some(task) = self.tasks.values().find(|t| t.ticket == ticket) {
                        task.abort.abort();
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
                    owner,
                } => {
                    self.events.push(Event::ThumbnailsOverloaded {
                        generation,
                        requests,
                        overflowed: false,
                        watermark,
                        owner,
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
        let abort = self.media.spawn(async move {
            let result = match cache {
                Err(e) => Err(e),
                Ok(dir) => {
                    let thumbnails = media::ThumbnailCache { dir, gate, epoch };
                    media::thumbnail(session, store, thumbnails, job.id)
                        .await
                        .map(|v| v.map(Payload::Thumbnail))
                }
            };
            Completed { ticket, result }
        });
        self.tasks.insert(abort.id(), Task { ticket, abort });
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
        let deliver =
            (self.scheduler.step(EngineEvent::MediaFinished { ticket }).into_iter()).find_map(|effect| match effect {
                EngineEffect::Deliver(job) => Some(job),
                _ => None,
            });
        if let Some(job) = deliver {
            let failed = |message: String| Event::ThumbnailFailed {
                id: job.id,
                generation: job.generation,
                token: job.token,
                message,
                owner: job.owner,
            };
            match result {
                Some(Ok(Some(Payload::Thumbnail(jpeg)))) => {
                    publish_thumbnail(
                        &self.events,
                        &self.store,
                        job.id,
                        job.generation,
                        job.token,
                        job.owner,
                        jpeg,
                    );
                }
                // The UI can mark this tile failed and offer a retry.
                Some(Err(e)) => self.events.push(failed(format!("{e:#}"))),
                Some(Ok(None)) => self.events.push(failed("thumbnail is not available".into())),
                // A stopped worker is neither superseded nor wiped: the request is still
                // live, so answer it and let the gallery retry instead of loading forever.
                None => self.events.push(failed("media worker stopped".into())),
            }
        }
        // Every completed cache write is counted exactly once here, however its task ended:
        // delivered, stale, or aborted while its blocking write still ran. (The published
        // size is not used: the gate already saw these bytes land on disk.)
        let bytes = self.gate.take_unclaimed();
        self.apply(EngineEvent::Published { bytes }).await;
    }

    /// All work has stopped. The durable record written first lets startup finish the logout.
    async fn sign_out(&mut self, mut session: Option<Arc<Client>>) {
        self.viewer.close();
        // Query work belongs to the session being retired: cancel it before the queue clear
        // so a read admitted before logout cannot publish an answer afterwards.
        self.query_epoch.fetch_add(1, Ordering::AcqRel);
        self.queries.abort_all();
        while self.queries.join_next().await.is_some() {}
        self.query_tasks.clear();
        let displaced = self.auth_job.as_ref().map(|job| job.fence.ticket);
        if !self.retire_auth().await
            && let Some(job) = self.auth_job.take()
        {
            self.barrier.logout_waiting();
            job.fence.wait_commit().await;
            if let Some(Answer::SignedIn(client, _, _)) = job.fence.take().await {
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
        let vault = self.vault.clone();
        let marked = tokio::task::spawn_blocking(move || vault.mark_signed_out(FenceReason::Logout))
            .await
            .map_err(anyhow::Error::from)
            .and_then(|result| result);
        if let Err(e) = marked {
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
        let event = match self.finish_sign_out(FenceReason::Logout).await {
            Ok(()) => AuthEvent::Logout,
            Err(e) => {
                self.events.error(Operation::LogoutStorage, e);
                AuthEvent::SignOutFailed
            }
        };
        self.auth = auth::step(&self.auth, event).0;
        self.events.push(Event::AuthChanged(self.auth.clone()));
    }

    /// Clears the replica, cache and credentials. Errs while credentials remain; the record is
    /// removed only once everything is gone, so a start retries whatever is left.
    async fn finish_sign_out(&self, reason: FenceReason) -> Result<()> {
        lock(&self.removal_ledger).reset();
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
        if self.vault.keyring_available() {
            let vault = self.vault.clone();
            let unmarked = tokio::task::spawn_blocking(move || vault.unmark_signed_out(reason))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            if let Err(e) = unmarked {
                self.events.error(Operation::Logout, e);
            }
        }
        Ok(())
    }

    async fn teardown(&mut self) {
        self.shutdown_upload();
        self.viewer.close();
        self.query_epoch.fetch_add(1, Ordering::AcqRel);
        // Stop ends the consumer's generation, unlike logout. Drop its replies;
        // Engine's runtime drop awaits entered saves before releasing profile locks.
        // A replacement consumer reconciles their durable state through resume.
        self.retire_auth().await;
        self.auth_tasks.abort_all();
        while self.auth_tasks.join_next().await.is_some() {}
        self.sync.abort_all();
        while self.sync.join_next().await.is_some() {}
        self.queries.abort_all();
        while self.queries.join_next().await.is_some() {}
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
#[cfg(test)]
#[path = "mutate_tests.rs"]
mod mutate_tests;
