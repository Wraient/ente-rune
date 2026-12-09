//! Viewer command plumbing for the engine runner: construction with an injectable
//! viewer lane factory (tests wedge the lane through it) and dispatch of viewer
//! commands with the runner's session, store and cache.
use super::*;
use crate::viewer::ViewerCommand;

impl Runner {
    pub(super) fn new(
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
    pub(super) fn new_with_viewer(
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
            feature_blocking: Arc::new(tokio::sync::Semaphore::new(2)),
            scheduler: Scheduler::new(None),
            media: JoinSet::new(),
            tasks: HashMap::new(),
            sync: JoinSet::new(),
            sync_attempts: HashMap::new(),
            queries: JoinSet::new(),
            query_tasks: HashMap::new(),
            query_epoch: Arc::new(AtomicU64::new(0)),
            query_permits: Arc::new(tokio::sync::Semaphore::new(super::query_plumbing::MAX_QUERY_TASKS)),
            removal_ledger: Arc::new(Mutex::new(replica::RemovalLedger::default())),
            gate: media::CacheGate::default(),
            upload: None,
            upload_notify: Arc::new(tokio::sync::Notify::new()),
            #[cfg(test)]
            owner_probe: None,
        })
    }

    /// Runs the job on the worker it shares with auth, so one pool worker always stays free.
    pub(super) fn feature_job(&self, job: crate::BlockingJob) {
        let Ok(place) = self.feature_blocking.clone().try_acquire_owned() else {
            // A panicking capture destructor must not unwind into the engine loop.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(job)));
            return;
        };
        let worker = self.auth_blocking.clone();
        // Never closed. The place drops first, so the job that gets this worker next finds it free.
        drop(tokio::spawn(async move {
            if let Ok(worker) = worker.acquire_owned().await {
                drop(task::spawn_blocking(move || (job.run(), drop((place, worker)))));
            }
        }));
    }

    pub(super) fn viewer_command(&mut self, command: ViewerCommand) {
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
}
