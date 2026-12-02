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
                rx.changed().await.unwrap();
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
    started: Arc<Notify>,
    before: Option<Arc<Gate>>,
    during: Option<Arc<Gate>>,
    after: Option<Arc<Gate>>,
    finished: Arc<Notify>,
}
impl CommitBarrier for Barrier {
    fn started(&self) -> HookFuture {
        self.started.notify_one();
        Box::pin(std::future::ready(()))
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
    runner.admission = AdmissionState::Accepted(ticket);
    runner.auth_job = Some(AuthJob {
        fence: fence.clone(),
        abort,
        previous,
    });
    fence
}
async fn finish(runner: &mut Runner) {
    let done = runner.auth_tasks.join_next().await.unwrap();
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
                after: Some(gate.clone()),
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
        gate.entered.notified().await;
        assert_eq!(
            runner.vault.load()?.map(|s| s.user_id),
            if commit_wins { Some(9) } else { None }
        );
        clock.advance();
        if commit_wins {
            // Durable success wins even when retirement arrives before publication.
            runner.command(Command::RetireAuth { ticket: fence.ticket }).await?;
            gate.release.notify_one();
        }
        finish(&mut runner).await;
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
        barrier.finished.notified().await;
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
    gate.entered.notified().await;
    runner.command(Command::RetireAuth { ticket: fence.ticket }).await?;
    runner.command(Command::RetireAuth { ticket: fence.ticket }).await?;
    assert!(fence.is_retired().await);
    finish(&mut runner).await;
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
    barrier.finished.notified().await;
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
                passkey_url: Some("https://test.invalid".into()),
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
            matches!(events.as_slice(), [Event::AuthResult {ticket:t,outcome}] if *t==ticket && if index==4 { *outcome==AuthOutcome::PasskeyPollExpired } else { matches!(outcome,AuthOutcome::Retryable {..}) })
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
        finish(&mut runner).await;
        let events = drain(&runner);
        assert!(
            matches!(events.as_slice(), [Event::AuthResult {outcome,..}] if if pending { *outcome==AuthOutcome::PasskeyPending } else {matches!(outcome,AuthOutcome::Retryable {..})})
        );
        clock.advance();
        assert!(!fence.expire().await);
        assert!(drain(&runner).is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn queued_deep_link_gets_a_fresh_deadline_after_expired_poll() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let clock = FakeClock::new();
    let block = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(block.clone());
    let op = block.clone();
    let barrier = Arc::new(Barrier::default());
    let fence = start(&mut runner, clock.clone(), barrier.clone(), async move {
        op.pass().await;
        Ok(Output::Answer(Answer::Outcome(AuthOutcome::PasskeyPending)))
    });
    block.entered.notified().await;
    clock.advance();
    finish(&mut runner).await;
    assert!(
        matches!(drain(&runner).as_slice(), [Event::AuthResult {ticket,outcome:AuthOutcome::PasskeyPollExpired}] if *ticket==fence.ticket)
    );
    barrier.finished.notified().await;
    runner.auth = AuthState::SecondFactor {
        totp: false,
        passkey_url: Some("https://test.invalid".into()),
    };
    runner.clock = clock.clone();
    let observed = Arc::new(Barrier::default());
    runner.barrier = observed.clone();
    let ticket = AuthTicket {
        generation: 1,
        attempt: 2,
    };
    // The surviving challenge is not part of the deadline fence. A fresh deep-link
    // request gets its own terminal answer (here: no live challenge, offline fixture).
    runner
        .command(Command::Auth {
            ticket,
            deadline: clock.now() + Duration::from_secs(45),
            command: AuthCommand::PasskeyDeepLink(Zeroizing::new("ente://app/passkeys/finish".into())),
        })
        .await?;
    tokio::time::timeout(Duration::from_secs(5), observed.started.notified()).await?;
    finish(&mut runner).await;
    assert!(
        matches!(drain(&runner).as_slice(),[Event::AuthResult {ticket:t,outcome:AuthOutcome::Retryable{message}}] if *t==ticket && message=="auth request failed")
    );
    assert!(!fence.expire().await);
    assert!(runner.vault.load()?.is_none());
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
    gate.entered.notified().await;
    runner.resume().await?;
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
    barrier.finished.notified().await;
    finish(&mut runner).await;
    assert!(drain(&runner).is_empty());
    assert_eq!(runner.vault.load()?.unwrap().user_id, 7);
    runner.teardown().await;
    Ok(())
}

#[path = "auth_boundary_tests.rs"]
mod boundary;
