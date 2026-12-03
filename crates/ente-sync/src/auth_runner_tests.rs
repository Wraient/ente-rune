//! Offline worker integration: fake monotonic clock, owned fixture account, explicit barriers.
use super::*;
use crate::{
    Clock, CredentialStorage,
    auth_backend::Output,
    auth_worker::{AuthEnv, CommitBarrier},
};
use ente_accounts::{AccountSecrets, AuthenticatedAccount, KeyAttributes};
use ente_core::b64;
use std::{future::Future, pin::Pin, time::Duration};
use tokio::sync::{Notify, watch};
use zeroize::Zeroizing;

type HookFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
struct FakeClock(watch::Sender<tokio::time::Instant>);
impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self(watch::channel(tokio::time::Instant::now()).0))
    }
    fn advance(&self) {
        self.0.send_modify(|now| *now += Duration::from_secs(45));
    }
}
impl Clock for FakeClock {
    fn now(&self) -> tokio::time::Instant {
        *self.0.borrow()
    }
    fn sleep_until(&self, deadline: tokio::time::Instant) -> HookFuture {
        let mut rx = self.0.subscribe();
        Box::pin(async move {
            while *rx.borrow_and_update() < deadline {
                // Sender lives for the test; a closed channel means teardown, not a hang.
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}
#[derive(Default)]
struct Gate {
    entered: Notify,
    release: Notify,
}
impl Gate {
    async fn pass(&self) {
        self.entered.notify_one();
        self.release.notified().await;
    }
}
struct ReleaseOnDrop(Arc<Gate>);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release.notify_one();
    }
}

#[derive(Default)]
struct Barrier {
    logout_waiting: Notify,
    logout_cleanup: Notify,
    expiry: Notify,
    before: Option<Arc<Gate>>,
    during: Option<Arc<Gate>>,
    after: Option<Arc<Gate>>,
    post_save_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    finished: Arc<Notify>,
}
impl CommitBarrier for Barrier {
    fn logout_waiting(&self) {
        self.logout_waiting.notify_one();
    }
    fn logout_cleanup(&self) {
        self.logout_cleanup.notify_one();
    }
    fn expiry_observed(&self) {
        self.expiry.notify_one();
    }
    fn during(&self) -> HookFuture {
        let gate = self.during.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.pass().await;
            }
        })
    }

    fn before(&self) -> HookFuture {
        let gate = self.before.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.pass().await;
            }
        })
    }
    fn after(&self) -> HookFuture {
        let gate = self.after.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.pass().await;
            }
        })
    }
    fn finished(&self) -> HookFuture {
        self.finished.notify_one();
        Box::pin(std::future::ready(()))
    }
    fn post_save(&self) {
        if let Some(hook) = &self.post_save_hook {
            hook();
        }
    }
}
fn fixture(dir: &std::path::Path) -> Result<Runner> {
    let mut runner = tests::signed_in_runner(dir)?;
    runner.vault.clear()?;
    runner.auth = AuthState::SignedOut;
    runner.scheduler = Scheduler::new(None);
    Ok(runner)
}
fn env(runner: &Runner, barrier: Arc<Barrier>) -> Arc<AuthEnv> {
    Arc::new(AuthEnv {
        client: runner.client.clone(),
        vault: runner.vault.clone(),
        store: runner.store.clone(),
        gate: runner.gate.clone(),
        config: runner.config.clone(),
        events: runner.events.clone(),
        barrier,
        blocking: runner.auth_blocking.clone(),
    })
}
fn drain(runner: &Runner) -> Vec<Event> {
    lock(&runner.events.queue).drain(..).collect()
}
fn start(
    runner: &mut Runner,
    clock: Arc<FakeClock>,
    barrier: Arc<Barrier>,
    operation: impl Future<Output = Result<Output>> + Send + 'static,
) -> Arc<Fence> {
    let ticket = AuthTicket {
        generation: 1,
        attempt: 1,
    };
    let fence = Arc::new(Fence::new(ticket, clock.now() + Duration::from_secs(45), clock, true));
    let abort = runner
        .auth_tasks
        .spawn(auth_worker::supervise(env(runner, barrier), fence.clone(), operation));
    let previous = runner.auth.clone();
    runner.auth = AuthState::Busy;
    runner.admission = AdmissionState::Seen(ticket);
    runner.auth_job = Some(AuthJob {
        fence: fence.clone(),
        abort,
        previous,
    });
    fence
}
async fn finish(runner: &mut Runner) {
    let done = tokio::time::timeout(Duration::from_secs(5), runner.auth_tasks.join_next())
        .await
        .expect("auth worker finished")
        .expect("auth task still installed");
    runner.auth_finished(done).await;
}
fn dummy_account(user_id: i64) -> AuthenticatedAccount {
    let recovery_key = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20".to_string();
    AuthenticatedAccount {
        user_id,
        key_attributes: KeyAttributes {
            kek_salt: b64::encode(&[1; 16]),
            encrypted_key: b64::encode(&[2; 32]),
            key_decryption_nonce: b64::encode(&[3; 24]),
            public_key: b64::encode(&[4; 32]),
            encrypted_secret_key: b64::encode(&[5; 32]),
            secret_key_decryption_nonce: b64::encode(&[6; 24]),
            mem_limit: 1024,
            ops_limit: 1,
            master_key_encrypted_with_recovery_key: None,
            master_key_decryption_nonce: None,
            recovery_key_encrypted_with_master_key: None,
            recovery_key_decryption_nonce: None,
        },
        secrets: AccountSecrets {
            token: vec![9; 32],
            master_key: vec![1; 32],
            secret_key: vec![2; 32],
            public_key: vec![4; 32],
        },
        recovery_key,
    }
}

#[tokio::test]
async fn wiring_runner_resolves_poll_completion_vs_deadline_atomically() -> Result<()> {
    for commit_wins in [false, true] {
        let dir = tempfile::tempdir()?;
        let mut runner = fixture(dir.path())?;
        let clock = FakeClock::new();
        let gate = Arc::new(Gate::default());
        let _release = ReleaseOnDrop(gate.clone());
        let barrier = Arc::new(if commit_wins {
            Barrier {
                during: Some(gate.clone()),
                ..Barrier::default()
            }
        } else {
            Barrier {
                before: Some(gate.clone()),
                ..Barrier::default()
            }
        });
        let fence = start(&mut runner, clock.clone(), barrier.clone(), async {
            Ok(Output::Commit(Box::new(dummy_account(9))))
        });
        tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
            .await
            .expect("worker reached its commit barrier");
        // Neither arm has saved yet: `during` holds inside `AuthEnv::save`
        // (state `Committing`), `before` holds ahead of it (state `Running`).
        assert_eq!(runner.vault.load()?.map(|s| s.user_id), None);
        clock.advance();
        if commit_wins {
            // The supervisor must observe the deadline while the save is held at
            // the `during` gate in `Committing`: otherwise the worker could
            // finish first and the biased select would never run the expiry
            // branch this test claims to cover.
            tokio::time::timeout(Duration::from_secs(5), barrier.expiry.notified())
                .await
                .expect("supervisor observed the deadline while the commit was gated");
            // Durable success wins even when retirement arrives before publication.
            runner.command(Command::RetireAuth { ticket: fence.ticket }).await?;
            gate.release.notify_one();
        }
        tokio::time::timeout(Duration::from_secs(5), finish(&mut runner)).await?;
        let events = drain(&runner);
        let terminal: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::AuthResult { ticket, outcome } => Some((ticket, outcome)),
                _ => None,
            })
            .collect();
        assert_eq!(terminal.len(), 1);
        assert_eq!(*terminal[0].0, fence.ticket);
        if commit_wins {
            assert_eq!(
                *terminal[0].1,
                AuthOutcome::SignedIn {
                    user_id: 9,
                    storage: CredentialStorage::PlaintextFile
                }
            );
            assert!(matches!(
                events.as_slice(),
                [
                    Event::AuthResult { .. },
                    Event::AuthChanged(AuthState::SignedIn { user_id: 9, .. }),
                    Event::SessionStorage(_)
                ]
            ));
        } else {
            assert_eq!(*terminal[0].1, AuthOutcome::PasskeyPollExpired);
            gate.release.notify_one();
        }
        tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified())
            .await
            .expect("worker finished after the deadline decision");
        assert_eq!(
            runner.vault.load()?.map(|s| s.user_id),
            if commit_wins { Some(9) } else { None }
        );
        assert!(!fence.expire().await);
        assert!(drain(&runner).is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn retirement_fences_detached_work_before_abort_and_dispatches_followup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let clock = FakeClock::new();
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let barrier = Arc::new(Barrier {
        before: Some(gate.clone()),
        ..Barrier::default()
    });
    let fence = start(&mut runner, clock, barrier.clone(), async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the pre-commit gate before retirement");
    runner.command(Command::RetireAuth { ticket: fence.ticket }).await?;
    runner.command(Command::RetireAuth { ticket: fence.ticket }).await?;
    assert!(fence.is_retired().await);
    // The worker sits at the pre-commit gate with the fake clock stopped: without a
    // watchdog this join would wait indefinitely if retirement ever stopped aborting
    // the supervisor, and `ReleaseOnDrop` could not run while the test is waiting.
    tokio::time::timeout(Duration::from_secs(5), finish(&mut runner))
        .await
        .expect("retirement-fenced worker finished while the pre-commit gate was held");
    assert!(drain(&runner).is_empty());
    // A detached crypto worker holds the single permit: refuse follow-up without retiring anything.
    let next = AuthTicket {
        generation: 1,
        attempt: 2,
    };
    runner
        .command(Command::Auth {
            ticket: next,
            deadline: tokio::time::Instant::now() + Duration::from_secs(45),
            command: AuthCommand::StartAccountRecovery,
        })
        .await?;
    assert!(
        matches!(drain(&runner).as_slice(), [Event::AuthResult {ticket, outcome:AuthOutcome::Refused(crate::AuthRefusal::Busy)}] if *ticket==next)
    );
    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified())
        .await
        .expect("detached worker finished after retirement");
    assert!(runner.vault.load()?.is_none());
    // Replay cannot revive the retired attempt.
    runner
        .command(Command::Auth {
            ticket: fence.ticket,
            deadline: tokio::time::Instant::now() + Duration::from_secs(45),
            command: AuthCommand::PollPasskey,
        })
        .await?;
    assert!(runner.auth_tasks.is_empty());
    assert!(matches!(
        drain(&runner).as_slice(),
        [Event::AuthResult {
            outcome: AuthOutcome::Refused(crate::AuthRefusal::Stale),
            ..
        }]
    ));
    Ok(())
}

#[tokio::test]
async fn every_auth_command_has_an_absolute_tagged_queued_deadline() -> Result<()> {
    let commands = [
        AuthCommand::LoginStart {
            email: "fixture@example.com".into(),
        },
        AuthCommand::Password(Zeroizing::new("fixture".into())),
        AuthCommand::Code(Zeroizing::new("123456".into())),
        AuthCommand::Resend,
        AuthCommand::PollPasskey,
        AuthCommand::PasskeyDeepLink(Zeroizing::new("ente://app/passkeys/finish".into())),
        AuthCommand::StartAccountRecovery,
        AuthCommand::StartTwoFactorRecovery,
        AuthCommand::Recovery(Zeroizing::new("fixture".into())),
        AuthCommand::Logout,
    ];
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let clock = FakeClock::new();
    runner.clock = clock.clone();
    let deadline = clock.now();
    for (index, command) in commands.into_iter().enumerate() {
        runner.auth = match index {
            1 => AuthState::Password,
            2 | 3 => AuthState::EmailCode,
            4 | 5 => AuthState::SecondFactor {
                totp: false,
                passkey_url: crate::auth::PasskeyUrl::parse("https://test.invalid".into()),
            },
            _ => AuthState::SignedOut,
        };
        let ticket = AuthTicket {
            generation: 1,
            attempt: index as u64 + 1,
        };
        runner
            .command(Command::Auth {
                ticket,
                deadline,
                command,
            })
            .await?;
        finish(&mut runner).await;
        let events = drain(&runner);
        assert!(
            matches!(events.as_slice(), [Event::AuthResult {ticket:t,outcome}] if *t==ticket && if index==4 { *outcome==AuthOutcome::PasskeyPollExpired } else { matches!(outcome,AuthOutcome::Retryable {message} if message=="auth request timed out") })
        );
    }
    assert!(runner.vault.load()?.is_none());
    Ok(())
}

#[tokio::test]
async fn wrong_worker_generation_cannot_start_or_retire_current_work() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    for command in [
        Command::Auth {
            ticket: AuthTicket {
                generation: 2,
                attempt: 1,
            },
            deadline: tokio::time::Instant::now() + Duration::from_secs(45),
            command: AuthCommand::PollPasskey,
        },
        Command::RetireAuth {
            ticket: AuthTicket {
                generation: 2,
                attempt: 1,
            },
        },
    ] {
        runner.command(command).await?;
    }
    assert!(runner.auth_tasks.is_empty());
    assert!(runner.auth_job.is_none());
    assert!(matches!(
        drain(&runner).as_slice(),
        [Event::AuthResult {
            outcome: AuthOutcome::Refused(crate::AuthRefusal::Stale),
            ..
        }]
    ));
    Ok(())
}

#[tokio::test]
async fn pending_and_error_completions_each_suppress_later_expiry() -> Result<()> {
    for pending in [true, false] {
        let dir = tempfile::tempdir()?;
        let mut runner = fixture(dir.path())?;
        let clock = FakeClock::new();
        let barrier = Arc::new(Barrier::default());
        let fence = start(&mut runner, clock.clone(), barrier, async move {
            if pending {
                Ok(Output::Answer(Answer::Outcome(AuthOutcome::PasskeyPending)))
            } else {
                Err(anyhow::anyhow!("offline fixture"))
            }
        });
        // Join the worker without publishing: expiry must meet the stored answer,
        // not an empty fence, or a regression could swap it for a timeout.
        let joined = tokio::time::timeout(Duration::from_secs(5), runner.auth_tasks.join_next())
            .await
            .expect("worker delivered the pending/error completion");
        let done = joined.expect("auth supervisor task still installed");
        clock.advance();
        assert!(!fence.expire().await);
        runner.auth_finished(done).await;
        let events = drain(&runner);
        assert!(
            matches!(events.as_slice(), [Event::AuthResult {outcome,..}] if if pending { *outcome==AuthOutcome::PasskeyPending } else {matches!(outcome,AuthOutcome::Retryable {message} if message=="auth request failed")})
        );
        assert!(drain(&runner).is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn logout_waits_for_post_save_then_clears_owner_and_cache() -> Result<()> {
    // The fence records `SignedIn` before post-save bookkeeping, but logout must
    // still wait for that worker before cleanup: otherwise its owner/cache writes
    // land after `finish_sign_out` and leave the logged-out account on disk.
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    runner.config.endpoint = "fixture://offline".into();
    runner.vault = Arc::new(Vault::with_entry(
        None,
        &runner.config.data_dir,
        &runner.config.endpoint,
        true,
    ));
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let hook_gate = gate.clone();
    let barrier = Arc::new(Barrier {
        post_save_hook: Some(Arc::new(move || {
            tokio::runtime::Handle::current().block_on(hook_gate.pass());
        })),
        ..Barrier::default()
    });
    // `sign_out` observes the runner's barrier; the worker observes the env's copy.
    runner.barrier = barrier.clone();
    start(&mut runner, FakeClock::new(), barrier.clone(), async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the post-save gate");
    assert_eq!(runner.vault.load()?.unwrap().user_id, 9);

    // Drive logout to its wait point: it takes the committed client, then parks on
    // the fence's post-save signal until the worker finishes bookkeeping.
    // Cleanup must not start first.
    let mut logout = Box::pin(runner.command(Command::Logout));
    assert!(
        futures_util::poll!(logout.as_mut()).is_pending(),
        "logout did not wait for post-save bookkeeping"
    );
    assert!(
        futures_util::poll!(Box::pin(barrier.logout_cleanup.notified())).is_pending(),
        "logout cleaned up before post-save bookkeeping finished"
    );
    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), logout)
        .await
        .expect("logout finished after post-save bookkeeping")?;
    tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified())
        .await
        .expect("worker finished after the post-save gate");
    finish(&mut runner).await;

    assert!(runner.vault.load()?.is_none());
    assert_eq!(lock(&runner.store).owner()?, None);
    let cache_entries: Vec<_> = std::fs::read_dir(&runner.config.cache_dir)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    assert!(
        cache_entries.iter().all(|name| name == crate::LOCK_FILE),
        "cache after logout: {cache_entries:?}"
    );
    let events = drain(&runner);
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::Error {
                operation: Operation::RevokeSession,
                ..
            }
        )),
        "{events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::AuthResult {
                outcome: AuthOutcome::Refused(crate::AuthRefusal::Superseded),
                ..
            }
        )),
        "{events:?}"
    );
    assert!(drain(&runner).is_empty());
    Ok(())
}

#[tokio::test]
async fn interactive_login_records_the_replica_owner() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    start(&mut runner, FakeClock::new(), Arc::new(Barrier::default()), async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    finish(&mut runner).await;
    // Literal expectation (not the `replica_owner` helper the worker uses):
    // the fixture endpoint is the `ORIGIN` constant in `runner_tests.rs`.
    assert_eq!(lock(&runner.store).owner()?.as_deref(), Some("https://test.invalid#9"));
    assert!(runner.cache_of(9)?.is_dir());
    Ok(())
}

#[tokio::test]
async fn logout_after_panicking_post_save_still_cleans_up() -> Result<()> {
    // The save is already durable when the post-save hook panics. The fence
    // marks bookkeeping done while unwinding, so a logout that takes the
    // committed client still reaches cleanup instead of parking forever.
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    runner.config.endpoint = "fixture://offline".into();
    runner.vault = Arc::new(Vault::with_entry(
        None,
        &runner.config.data_dir,
        &runner.config.endpoint,
        true,
    ));
    let gate = Arc::new(Gate::default());
    let hook_gate = gate.clone();
    let barrier = Arc::new(Barrier {
        post_save_hook: Some(Arc::new(move || {
            // The hook runs strictly after the `Commit` step on the worker
            // thread, so reaching it proves the fence already committed even
            // though the worker is about to panic (the panic cannot demote it).
            hook_gate.entered.notify_one();
            panic!("fixture post-save panic");
        })),
        ..Barrier::default()
    });
    runner.barrier = barrier.clone();
    start(&mut runner, FakeClock::new(), barrier, async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached post-save before panicking");
    tokio::time::timeout(Duration::from_secs(5), runner.command(Command::Logout))
        .await
        .expect("logout finished after the panicking post-save worker")?;
    tokio::time::timeout(Duration::from_secs(5), finish(&mut runner)).await?;
    assert!(runner.vault.load()?.is_none());
    assert_eq!(lock(&runner.store).owner()?, None);
    let events = drain(&runner);
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::AuthResult {
                outcome: AuthOutcome::Refused(crate::AuthRefusal::Superseded),
                ..
            }
        )),
        "{events:?}"
    );
    assert!(drain(&runner).is_empty());
    Ok(())
}

#[tokio::test]
async fn post_save_panic_still_records_the_replica_owner() -> Result<()> {
    // Sibling of `logout_after_panicking_post_save_still_cleans_up` without the
    // logout: the hook panics after `Committed` but before `after_save` writes
    // the owner, so `auth_finished` must claim the replica before publishing
    // `SignedIn`, or every cache write fails until the next start.
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let gate = Arc::new(Gate::default());
    let hook_gate = gate.clone();
    let barrier = Arc::new(Barrier {
        post_save_hook: Some(Arc::new(move || {
            hook_gate.entered.notify_one();
            panic!("fixture post-save panic");
        })),
        ..Barrier::default()
    });
    start(&mut runner, FakeClock::new(), barrier, async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached post-save before panicking");
    tokio::time::timeout(Duration::from_secs(5), finish(&mut runner)).await?;
    // Literal: the fixture endpoint is `ORIGIN` in `runner_tests.rs`.
    assert_eq!(lock(&runner.store).owner()?.as_deref(), Some("https://test.invalid#9"));
    assert!(runner.cache_of(9)?.is_dir());
    Ok(())
}

#[tokio::test]
async fn post_save_cache_error_with_panicking_waker_still_commits_signed_in() -> Result<()> {
    // Drives the real `AuthEnv::save` and post-save bookkeeping through the
    // supervisor: the cache directory becomes a file after the vault save, so
    // `enter_owner_cache` fails and reports an `Error`. The host waker panics on
    // that report; the credential is already saved, so the fence must still deliver
    // `SignedIn`.
    use std::collections::VecDeque;
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let cache = runner.config.cache_dir.clone();
    let barrier = Arc::new(Barrier {
        post_save_hook: Some(Arc::new(move || {
            std::fs::remove_dir_all(&cache).expect("fixture cache dir");
            std::fs::write(&cache, b"not a directory").expect("fixture cache file");
        })),
        ..Barrier::default()
    });
    runner.events = Events {
        queue: Arc::new(Mutex::new(VecDeque::new())),
        waker: Arc::new(|| panic!("fixture host waker")),
        drained: Arc::new(Notify::new()),
    };
    start(&mut runner, FakeClock::new(), barrier, async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    finish(&mut runner).await;
    let events = drain(&runner);
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::Error {
                operation: Operation::Cache,
                ..
            }
        )),
        "{events:?}"
    );
    assert!(
        matches!(
            events.iter().find(|e| matches!(e, Event::AuthResult { .. })),
            Some(Event::AuthResult {
                outcome: AuthOutcome::SignedIn { user_id: 9, .. },
                ..
            })
        ),
        "{events:?}"
    );
    assert_eq!(runner.vault.load()?.unwrap().user_id, 9);
    Ok(())
}

#[tokio::test]
async fn post_save_panic_after_real_commit_still_signs_in() -> Result<()> {
    // The save is already durable when the post-save hook panics. The fence must
    // keep the committed `SignedIn` answer; a `JoinError` from the blocking worker
    // must not turn it into `Retryable` while the vault holds a working credential.
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let barrier = Arc::new(Barrier {
        post_save_hook: Some(Arc::new(|| panic!("fixture post-save panic"))),
        ..Barrier::default()
    });
    start(&mut runner, FakeClock::new(), barrier, async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    let done = tokio::time::timeout(Duration::from_secs(5), runner.auth_tasks.join_next())
        .await
        .expect("post-save panic worker finished")
        .expect("auth supervisor task still installed");
    runner.auth_finished(done).await;
    let events = drain(&runner);
    assert!(
        matches!(
            events.iter().find(|e| matches!(e, Event::AuthResult { .. })),
            Some(Event::AuthResult {
                outcome: AuthOutcome::SignedIn { user_id: 9, .. },
                ..
            })
        ),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::AuthChanged(AuthState::SignedIn { user_id: 9, .. }))),
        "{events:?}"
    );
    assert_eq!(runner.vault.load()?.unwrap().user_id, 9);
    assert!(runner.auth_job.is_none());
    // The panicking worker never wrote the owner or the cache dir; publication
    // must still leave the session usable.
    assert!(runner.cache_of(9)?.is_dir());
    Ok(())
}

#[tokio::test]
async fn resume_retires_inflight_work_before_untagged_signin() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = tests::signed_in_runner(dir.path())?;
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let barrier = Arc::new(Barrier {
        before: Some(gate.clone()),
        ..Barrier::default()
    });
    start(&mut runner, FakeClock::new(), barrier.clone(), async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the pre-commit gate before resume");
    tokio::time::timeout(Duration::from_secs(5), runner.resume())
        .await
        .expect("resume retired inflight work")?;
    assert!(matches!(
        drain(&runner).as_slice(),
        [
            Event::AuthChanged(AuthState::SignedIn {
                user_id: 7,
                resumed: true
            }),
            Event::SessionStorage(_)
        ]
    ));
    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified())
        .await
        .expect("retired worker finished after resume");
    finish(&mut runner).await;
    assert!(drain(&runner).is_empty());
    assert_eq!(runner.vault.load()?.unwrap().user_id, 7);
    tokio::time::timeout(Duration::from_secs(5), runner.teardown())
        .await
        .expect("runner tore down after resume");
    Ok(())
}

#[path = "auth_boundary_tests.rs"]
mod boundary;

#[path = "auth_flow_tests.rs"]
mod flow_tests;
