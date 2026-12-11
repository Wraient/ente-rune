//! The engine run loop: resume, then select over commands, task completions
//! and the periodic-sync tick, feeding the pure machines (`auth::step`,
//! `engine::Scheduler::step`) and performing their effects.
use super::*;

enum Wake {
    Stop,
    Drained,
    Media(std::result::Result<(task::Id, Completed), JoinError>),
    Sync(std::result::Result<(task::Id, ()), JoinError>),
    Query(std::result::Result<(task::Id, crate::query::QueryDone), JoinError>),
    Command(Option<Command>),
    Auth(std::result::Result<AuthDone, JoinError>),
    Upload,
    /// The periodic-sync timer elapsed (5 minutes); the scheduler decides
    /// whether a sync starts (signed in) or nothing happens (signed out).
    SyncTick,
}

pub(super) async fn run(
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
    // Periodic pull while signed in, matching the official app's 5-minute
    // interval (`use-gallery-library.ts:223-226` at rev 82415edd, `desktop-focus`
    // sibling at `:229-233`). The timer lives here on the engine runtime
    // (PLAN D3), never on the UI thread; its first tick is discarded so the
    // first periodic sync is a full interval after startup, not immediate.
    // A tick that finds nothing new settles as `SyncUnchanged` and wakes no UI.
    let mut sync_tick = tokio::time::interval(std::time::Duration::from_secs(5 * 60));
    sync_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    sync_tick.tick().await;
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
            _ = sync_tick.tick() => Wake::SyncTick,
            command = commands.recv() => Wake::Command(command),
        };
        match wake {
            Wake::Stop | Wake::Command(None) => break,
            Wake::Drained | Wake::Upload => {}
            Wake::SyncTick => runner.apply(EngineEvent::SyncTimerElapsed).await,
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
