//! Viewer command plumbing for the engine runner: construction with an injectable
//! viewer lane factory (tests wedge the lane through it) and dispatch of viewer
//! commands with the runner's session, store and cache.
use super::*;
use crate::viewer::ViewerCommand;

impl Runner {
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
            #[cfg(test)]
            owner_probe: None,
        })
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
