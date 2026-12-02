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
    fn before(&self) -> HookFuture {
        Box::pin(std::future::ready(()))
    }
    fn finished(&self) -> HookFuture {
        Box::pin(std::future::ready(()))
    }
    fn after(&self) -> HookFuture {
        Box::pin(std::future::ready(()))
    }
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
}
impl AuthEnv {
    fn commit(&self, account: &ente_accounts::AuthenticatedAccount) -> anyhow::Result<Answer> {
        self.gate.wipe(|| clear_local(&self.store, &self.config.cache_dir))?;
        let (client, storage) = self.vault.save(account)?;
        let owner = replica_owner(&self.config.endpoint, client.user_id);
        if let Err(e) = lock(&self.store).set_owner(&owner) {
            self.events.error(Operation::RecordReplicaOwner, e);
        }
        if let Err(e) = enter_owner_cache(&self.config.cache_dir, &owner) {
            self.events.error(Operation::Cache, e);
        }
        Ok(Answer::SignedIn(Arc::new(client), storage))
    }
}

pub(crate) struct AuthDone {
    pub fence: Arc<Fence>,
    pub answer: Option<Answer>,
}

/// The same arbitration path is exercised with offline operations in the integration tests.
pub(crate) async fn execute(
    env: Arc<AuthEnv>,
    fence: Arc<Fence>,
    session: FlowState,
    command: AuthCommand,
) -> AuthDone {
    if fence.clock.now() >= fence.deadline {
        let answer = fence.expire().await;
        return AuthDone { fence, answer };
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
    let handle = tokio::runtime::Handle::current();
    let work_fence = fence.clone();
    // Dropping/aborting the async supervisor cannot abort spawn_blocking. It can only
    // discard a snapshot; the fence still denies all losing durable writes.
    let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
    let mut work = task::spawn_blocking(move || {
        let output = handle.block_on(async move {
            tokio::select! { biased; _ = cancelled => None, result = operation => Some(result) }
        });
        let answer = match output {
            None => None,
            Some(Ok(Output::Answer(answer))) => work_fence.complete(answer),
            Some(Ok(Output::Commit(account))) => {
                handle.block_on(env.barrier.before());
                let answer = work_fence.commit(|| env.commit(&account));
                if answer.is_some() {
                    handle.block_on(env.barrier.after());
                }
                answer
            }
            Some(Err(_)) => work_fence.complete(Answer::Outcome(AuthOutcome::Retryable {
                message: "auth request failed".into(),
            })),
        };
        handle.block_on(env.barrier.finished());
        answer
    });
    let sleep = fence.clock.sleep_until(fence.deadline);
    let answer = tokio::select! {
        biased;
        result = &mut work => match result {
            Ok(answer) => answer,
            Err(_) => fence.fail().await,
        },
        () = sleep => {
            let expired = fence.expire().await;
            match expired {
                Some(answer) => Some(answer),
                // Commit won under the same lock. Its answer is owned by work, even
                // if publication is delayed past the deadline.
                None => work.await.unwrap_or(None),
            }
        }
    };
    drop(cancel);
    AuthDone { fence, answer }
}
