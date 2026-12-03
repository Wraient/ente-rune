//! Work runs on the existing blocking pool; only arbitration runs on the async runtime.
use crate::{
    Config, Events, Operation,
    auth_backend::{self, Output},
    auth_execution::{Answer, AuthCommand, AuthOutcome, Fence, FlowState},
    clear_local, enter_owner_cache, lock, media, replica_owner,
    session::Vault,
};
use ente_accounts::AccountsClient;
use ente_store::Store;
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::task;

type HookFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
pub(crate) trait CommitBarrier: Send + Sync {
    fn logout_waiting(&self) {}
    fn logout_cleanup(&self) {}
    /// Runs after the supervisor's sleep branch calls `fence.expire()`, before it
    /// joins the worker. Tests use it to prove the deadline ran while a commit
    /// gate was held; production barriers leave it a no-op.
    fn expiry_observed(&self) {}
    fn during(&self) -> HookFuture {
        Box::pin(std::future::ready(()))
    }
    fn before(&self) -> HookFuture {
        Box::pin(std::future::ready(()))
    }
    fn finished(&self) -> HookFuture {
        Box::pin(std::future::ready(()))
    }
    fn after(&self) -> HookFuture {
        Box::pin(std::future::ready(()))
    }
    /// Runs after the vault save returns and before post-save bookkeeping. Tests
    /// inject post-save errors or panics here; production leaves it a no-op.
    fn post_save(&self) {}
}
pub(crate) struct NoBarrier;
impl CommitBarrier for NoBarrier {}

pub(crate) struct AuthEnv {
    pub client: Arc<AccountsClient>,
    pub vault: Arc<Vault>,
    pub store: Arc<Mutex<Store>>,
    pub gate: media::CacheGate,
    pub config: Config,
    pub events: Events,
    pub barrier: Arc<dyn CommitBarrier>,
    pub blocking: Arc<tokio::sync::Semaphore>,
}
impl AuthEnv {
    /// Wipes the previous owner and saves. Returns as soon as the vault save
    /// returns; the fence records `SignedIn` before [`Self::after_save`] runs.
    fn save(&self, account: &ente_accounts::AuthenticatedAccount) -> anyhow::Result<Answer> {
        tokio::runtime::Handle::current().block_on(self.barrier.during());
        self.gate.wipe(|| clear_local(&self.store, &self.config.cache_dir))?;
        let (client, storage) = self.vault.save(account)?;
        Ok(Answer::SignedIn(Arc::new(client), storage))
    }

    /// Post-save bookkeeping. The fence has already recorded `SignedIn`, so an
    /// error or panic here cannot demote a credential the vault already holds.
    fn after_save(&self, owner: &str) {
        self.barrier.post_save();
        if let Err(e) = lock(&self.store).set_owner(owner) {
            self.events.error(Operation::RecordReplicaOwner, e);
        }
        if let Err(e) = enter_owner_cache(&self.config.cache_dir, owner) {
            self.events.error(Operation::Cache, e);
        }
    }
}

pub(crate) struct AuthDone {
    pub fence: Arc<Fence>,
}

/// The same arbitration path is exercised with offline operations in the integration tests.
pub(crate) async fn execute(
    env: Arc<AuthEnv>,
    fence: Arc<Fence>,
    session: FlowState,
    command: AuthCommand,
) -> AuthDone {
    if fence.clock.now() >= fence.deadline {
        fence.expire().await;
        return AuthDone { fence };
    }
    let client = env.client.clone();
    supervise(env, fence, async move {
        auth_backend::execute(&client, session, command).await
    })
    .await
}

pub(crate) async fn supervise(
    env: Arc<AuthEnv>,
    fence: Arc<Fence>,
    operation: impl Future<Output = anyhow::Result<Output>> + Send + 'static,
) -> AuthDone {
    let Ok(permit) = env.blocking.clone().try_acquire_owned() else {
        fence
            .complete_async(Answer::Outcome(AuthOutcome::Refused(crate::AuthRefusal::Busy)))
            .await;
        return AuthDone { fence };
    };
    let handle = tokio::runtime::Handle::current();
    let work_fence = fence.clone();
    let expiry_barrier = env.barrier.clone();
    // Dropping/aborting the async supervisor cannot abort spawn_blocking. It can only
    // discard a snapshot; the fence still denies all losing durable writes.
    let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
    let mut work = task::spawn_blocking(move || {
        if work_fence.clock.now() >= work_fence.deadline {
            handle.block_on(work_fence.expire());
            drop(permit);
            handle.block_on(env.barrier.finished());
            return;
        }
        let cancelled_fence = work_fence.clone();
        let output = handle.block_on(async move {
            tokio::select! { biased; _ = cancelled => None, _ = cancelled_fence.cancelled.notified() => None, result = operation => Some(result) }
        });
        match output {
            None => (),
            Some(Ok(Output::Answer(answer))) => work_fence.complete(answer),
            Some(Ok(Output::Commit(account))) => {
                handle.block_on(env.barrier.before());
                let owner = replica_owner(&env.config.endpoint, account.user_id);
                work_fence.commit(|| env.save(&account), || env.after_save(&owner));
                handle.block_on(env.barrier.after());
            }
            Some(Err(_)) => work_fence.complete(Answer::Outcome(AuthOutcome::Retryable {
                message: "auth request failed".into(),
            })),
        };
        drop(permit);
        handle.block_on(env.barrier.finished());
    });
    let sleep = fence.clock.sleep_until(fence.deadline);
    tokio::select! {
        biased;
        result = &mut work => if result.is_err() { fence.fail().await; },
        () = sleep => {
            let owed = fence.expire().await;
            expiry_barrier.expiry_observed();
            if owed && work.await.is_err() { fence.fail().await; }
        }
    }
    drop(cancel);
    AuthDone { fence }
}
