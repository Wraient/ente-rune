use super::*;
use crate::AuthFailureKind;
use futures_util::FutureExt;

#[tokio::test]
async fn signed_in_login_is_refused_without_launching_or_wiping_replica() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = tests::signed_in_runner(dir.path())?;
    runner
        .command(Command::Auth {
            ticket: AuthTicket {
                generation: 1,
                attempt: 1,
            },
            deadline: tokio::time::Instant::now() + Duration::from_secs(45),
            command: AuthCommand::LoginStart {
                email: "other@example.com".into(),
            },
        })
        .await?;
    assert!(runner.auth_tasks.is_empty());
    assert_eq!(runner.vault.load()?.unwrap().user_id, 7);
    assert_eq!(lock(&runner.store).counts()?.files, 1);
    assert!(matches!(
        drain(&runner).as_slice(),
        [Event::AuthResult {
            outcome: AuthOutcome::Refused(crate::AuthRefusal::UnexpectedInput),
            ..
        }]
    ));
    Ok(())
}

#[tokio::test]
async fn logout_supersedes_committed_unpublished_login_and_preserves_answers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    // Unsupported URI scheme proves revocation is attempted without network access.
    runner.config.endpoint = "fixture://offline".into();
    runner.vault = Arc::new(Vault::with_entry(
        None,
        &runner.config.data_dir,
        &runner.config.endpoint,
        true,
    ));
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let barrier = Arc::new(Barrier {
        after: Some(gate.clone()),
        ..Barrier::default()
    });
    start(&mut runner, FakeClock::new(), barrier.clone(), async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the after-commit gate before logout");
    runner.events.push(Event::AuthResult {
        ticket: AuthTicket {
            generation: 1,
            attempt: 99,
        },
        outcome: AuthOutcome::Unsupported,
    });
    runner.command(Command::Logout).await?;
    assert!(runner.vault.load()?.is_none());
    let events = drain(&runner);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Error {
            operation: Operation::RevokeSession,
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::AuthResult {
            ticket: AuthTicket { attempt: 99, .. },
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::AuthResult {
            ticket: AuthTicket { attempt: 1, .. },
            outcome: AuthOutcome::Refused(crate::AuthRefusal::Superseded)
        }
    )));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::AuthChanged(AuthState::SignedOut)))
            .count(),
        1
    );
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::SessionStorage(_) | Event::AuthChanged(AuthState::SignedIn { .. })
    )));
    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified())
        .await
        .expect("worker finished after the logout-during-commit probe");
    finish(&mut runner).await;
    assert!(drain(&runner).is_empty());
    assert!(runner.vault.load()?.is_none());
    Ok(())
}

#[tokio::test]
async fn expiry_and_retirement_during_storage_do_not_block_dispatcher() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let clock = FakeClock::new();
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let barrier = Arc::new(Barrier {
        during: Some(gate.clone()),
        ..Barrier::default()
    });
    let fence = start(&mut runner, clock.clone(), barrier, async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the during-commit gate before expiry");
    clock.advance();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), fence.expire()).await?,
        "committing work owes its result"
    );
    tokio::time::timeout(
        Duration::from_secs(5),
        runner.command(Command::RetireAuth { ticket: fence.ticket }),
    )
    .await??;
    tokio::time::timeout(
        Duration::from_secs(5),
        runner.command(Command::LoadTimeline { limit: 1, offset: 0 }),
    )
    .await??;
    assert!(matches!(
        drain(&runner).as_slice(),
        [Event::Error {
            operation: Operation::Timeline,
            ..
        }]
    ));
    gate.release.notify_one();
    finish(&mut runner).await;
    assert!(matches!(
        drain(&runner).as_slice(),
        [
            Event::AuthResult {
                outcome: AuthOutcome::SignedIn { user_id: 9, .. },
                ..
            },
            Event::AuthChanged(AuthState::SignedIn { user_id: 9, .. }),
            Event::SessionStorage(_)
        ]
    ));
    Ok(())
}

#[test]
fn one_auth_worker_leaves_a_blocking_thread_for_cleanup() -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(2)
        .build()?
        .block_on(async {
            let dir = tempfile::tempdir()?;
            let mut runner = fixture(dir.path())?;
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
                .expect("worker reached the pre-commit gate before the Busy probe");
            let second = Arc::new(Fence::new(
                AuthTicket {
                    generation: 1,
                    attempt: 2,
                },
                tokio::time::Instant::now() + Duration::from_secs(45),
                Arc::new(TokioClock),
                false,
            ));
            let second_done = auth_worker::supervise(env(&runner, Arc::new(Barrier::default())), second, async {
                Ok(Output::Answer(Answer::Resent))
            })
            .await;
            assert!(matches!(
                second_done.fence.take().await,
                Some(Answer::Outcome(AuthOutcome::Refused(crate::AuthRefusal::Busy)))
            ));
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(5), tokio::task::spawn_blocking(|| 42))
                    .await
                    .expect("cleanup probe acquired a blocking thread")?,
                42
            );
            runner.retire_auth().await;
            gate.release.notify_one();
            tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified())
                .await
                .expect("worker finished after retirement of the first request");
            finish(&mut runner).await;
            Ok(())
        })
}

#[tokio::test]
async fn supervisor_panic_answers_current_request_and_postcommit_panic_keeps_success() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let fence = Arc::new(Fence::new(
        AuthTicket {
            generation: 1,
            attempt: 1,
        },
        tokio::time::Instant::now() + Duration::from_secs(45),
        Arc::new(TokioClock),
        false,
    ));
    let abort = runner.auth_tasks.spawn(async { panic!("fixture supervisor panic") });
    runner.auth = AuthState::Busy;
    runner.auth_job = Some(AuthJob {
        fence,
        abort,
        previous: AuthState::SignedOut,
    });
    finish(&mut runner).await;
    assert!(matches!(
        drain(&runner).as_slice(),
        [Event::AuthResult {
            outcome: AuthOutcome::Failed { kind, .. },
            ..
        }] if *kind == AuthFailureKind::Other
    ));
    struct PanicAfter;
    impl CommitBarrier for PanicAfter {
        fn after(&self) -> HookFuture {
            Box::pin(async { panic!("fixture postcommit panic") })
        }
    }
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let mut environment = env(&runner, Arc::new(Barrier::default()));
    Arc::get_mut(&mut environment).unwrap().barrier = Arc::new(PanicAfter);
    let fence = Arc::new(Fence::new(
        AuthTicket {
            generation: 1,
            attempt: 1,
        },
        tokio::time::Instant::now() + Duration::from_secs(45),
        Arc::new(TokioClock),
        false,
    ));
    let abort = runner
        .auth_tasks
        .spawn(auth_worker::supervise(environment, fence.clone(), async {
            Ok(Output::Commit(Box::new(dummy_account(9))))
        }));
    runner.auth = AuthState::Busy;
    runner.auth_job = Some(AuthJob {
        fence,
        abort,
        previous: AuthState::SignedOut,
    });
    finish(&mut runner).await;
    assert_eq!(runner.vault.load()?.unwrap().user_id, 9);
    assert!(matches!(
        drain(&runner).as_slice(),
        [
            Event::AuthResult {
                outcome: AuthOutcome::SignedIn { user_id: 9, .. },
                ..
            },
            Event::AuthChanged(AuthState::SignedIn { .. }),
            Event::SessionStorage(_)
        ]
    ));
    Ok(())
}

#[tokio::test]
async fn zero_and_replayed_tickets_each_receive_a_typed_refusal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    for attempt in [1, 0, 1] {
        runner
            .command(Command::Auth {
                ticket: AuthTicket { generation: 1, attempt },
                deadline: tokio::time::Instant::now() + Duration::from_secs(45),
                // reason: the probe needs a command with no side effects and a
                // deterministic terminal answer; account recovery executes for
                // real since #99, so the still-unimplemented 2FA start stands
                // in instead.
                command: AuthCommand::StartTwoFactorRecovery,
            })
            .await?;
        if attempt == 1 && !runner.auth_tasks.is_empty() {
            finish(&mut runner).await;
        }
    }
    let events = drain(&runner);
    assert_eq!(events.len(), 3);
    assert!(matches!(
        events.as_slice(),
        [
            Event::AuthResult {
                outcome: AuthOutcome::Unsupported,
                ..
            },
            Event::AuthResult {
                outcome: AuthOutcome::Refused(crate::AuthRefusal::Stale),
                ..
            },
            Event::AuthResult {
                outcome: AuthOutcome::Refused(crate::AuthRefusal::Stale),
                ..
            }
        ]
    ));
    Ok(())
}

#[tokio::test]
async fn deadline_cancel_effect_releases_network_future_without_aborting_supervisor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let op = gate.clone();
    let barrier = Arc::new(Barrier::default());
    let fence = start(&mut runner, FakeClock::new(), barrier.clone(), async move {
        op.pass().await;
        Ok(Output::Answer(Answer::Resent))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the operation gate before the Cancel check");
    // No clock advancement or supervisor abort: only the returned Cancel effect
    // can drop this operation. Timeout is a deadlock watchdog, never synchronization.
    assert!(!fence.expire().await);
    tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified()).await?;
    finish(&mut runner).await;
    assert!(matches!(
        drain(&runner).as_slice(),
        [Event::AuthResult {
            outcome: AuthOutcome::PasskeyPollExpired,
            ..
        }]
    ));
    Ok(())
}

#[tokio::test]
async fn wrong_generation_retire_cannot_cancel_live_current_generation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let op = gate.clone();
    let fence = start(
        &mut runner,
        FakeClock::new(),
        Arc::new(Barrier::default()),
        async move {
            op.pass().await;
            Ok(Output::Answer(Answer::Resent))
        },
    );
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the operation gate before the foreign-ticket retire");
    runner
        .command(Command::RetireAuth {
            ticket: AuthTicket {
                generation: 2,
                attempt: 1,
            },
        })
        .await?;
    gate.release.notify_one();
    finish(&mut runner).await;
    assert!(
        matches!(drain(&runner).as_slice(),[Event::AuthResult{ticket,outcome:AuthOutcome::ResendSent}] if *ticket==fence.ticket)
    );
    Ok(())
}

#[test]
fn blocking_queue_expiry_never_starts_resend_side_effect() -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()?
        .block_on(async {
            let dir = tempfile::tempdir()?;
            let runner = fixture(dir.path())?;
            let clock = FakeClock::new();
            let gate = Arc::new(Gate::default());
            let _release = ReleaseOnDrop(gate.clone());
            let blocker = gate.clone();
            let handle = tokio::runtime::Handle::current();
            let occupied = tokio::task::spawn_blocking(move || handle.block_on(blocker.pass()));
            tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
                .await
                .expect("blocker occupied the pool before the queued expiry");
            let observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let called = observed.clone();
            let barrier = Arc::new(Barrier::default());
            let fence = Arc::new(Fence::new(
                AuthTicket {
                    generation: 1,
                    attempt: 1,
                },
                clock.now() + Duration::from_secs(45),
                clock.clone(),
                false,
            ));
            let mut job = Box::pin(auth_worker::supervise(
                env(&runner, barrier.clone()),
                fence,
                async move {
                    called.store(true, Ordering::SeqCst);
                    Ok(Output::Answer(Answer::Resent))
                },
            ));
            assert!(futures_util::poll!(job.as_mut()).is_pending()); // queues on the occupied pool
            clock.advance();
            gate.release.notify_one();
            // Do not poll the supervisor's timer: the blocking closure must recheck time itself.
            tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified())
                .await
                .expect("queued worker finished after the deadline without starting");
            let done = tokio::time::timeout(Duration::from_secs(5), job)
                .await
                .expect("queued supervisor task joined after the deadline");
            tokio::time::timeout(Duration::from_secs(5), occupied)
                .await
                .expect("blocker thread released after the gate opened")?;
            assert!(!observed.load(Ordering::SeqCst));
            assert!(matches!(
                done.fence.take().await,
                Some(Answer::Outcome(AuthOutcome::Failed { kind })) if kind == AuthFailureKind::Other
            ));
            Ok(())
        })
}

#[tokio::test]
async fn busy_refusal_consumes_identity_without_retiring_active_work() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let fence = start(
        &mut runner,
        FakeClock::new(),
        Arc::new(Barrier {
            before: Some(gate.clone()),
            ..Barrier::default()
        }),
        async { Ok(Output::Commit(Box::new(dummy_account(9)))) },
    );
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the pre-commit gate before the Busy refusal");
    let request = |attempt| Command::Auth {
        ticket: AuthTicket { generation: 1, attempt },
        deadline: tokio::time::Instant::now() + Duration::from_secs(45),
        // reason: same probe rationale as above — 2FA recovery still answers
        // `Unsupported` with no side effects.
        command: AuthCommand::StartTwoFactorRecovery,
    };
    runner.command(request(2)).await?;
    assert!(matches!(
        drain(&runner).as_slice(),
        [Event::AuthResult {
            outcome: AuthOutcome::Refused(crate::AuthRefusal::Busy),
            ..
        }]
    ));
    assert!(!fence.is_retired().await);
    gate.release.notify_one();
    finish(&mut runner).await;
    drain(&runner);
    runner.command(request(2)).await?;
    if !runner.auth_tasks.is_empty() {
        finish(&mut runner).await;
    }
    assert!(matches!(
        drain(&runner).as_slice(),
        [Event::AuthResult {
            outcome: AuthOutcome::Refused(crate::AuthRefusal::Stale),
            ..
        }]
    ));
    runner.command(request(3)).await?;
    finish(&mut runner).await;
    assert!(matches!(
        drain(&runner).as_slice(),
        [Event::AuthResult {
            outcome: AuthOutcome::Unsupported,
            ..
        }]
    ));
    Ok(())
}

#[tokio::test]
async fn logout_waits_for_in_progress_durable_commit_before_clearing_vault() -> Result<()> {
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
    let barrier = Arc::new(Barrier {
        during: Some(gate.clone()),
        ..Barrier::default()
    });
    start(&mut runner, FakeClock::new(), barrier.clone(), async {
        Ok(Output::Commit(Box::new(dummy_account(9))))
    });
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the during-commit gate before logout");
    // One explicit poll reaches wait_commit while the durable save stays gated.
    // Without that wait, this same poll crosses the cleanup checkpoint and fails.
    runner.barrier = barrier.clone();
    let mut logout = Box::pin(runner.command(Command::Logout));
    assert!(futures_util::poll!(logout.as_mut()).is_pending());
    assert!(barrier.logout_waiting.notified().now_or_never().is_some());
    assert!(
        barrier.logout_cleanup.notified().now_or_never().is_none(),
        "logout crossed cleanup before the commit settled"
    );
    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), logout).await??;
    tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified())
        .await
        .expect("worker finished after logout waited out the commit");
    finish(&mut runner).await;
    assert!(
        runner.vault.load()?.is_none(),
        "the losing login must not persist after logout cleanup"
    );
    assert!(runner.auth_job.is_none());
    Ok(())
}

#[tokio::test]
async fn delivered_and_retired_auth_jobs_release_previous_state() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    start(&mut runner, FakeClock::new(), Arc::new(Barrier::default()), async {
        Ok(Output::Answer(Answer::Resent))
    });
    finish(&mut runner).await;
    assert!(runner.auth_job.is_none());
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let op = gate.clone();
    let fence = start(
        &mut runner,
        FakeClock::new(),
        Arc::new(Barrier::default()),
        async move {
            op.pass().await;
            Ok(Output::Answer(Answer::Resent))
        },
    );
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the operation gate before delivery");
    runner.command(Command::RetireAuth { ticket: fence.ticket }).await?;
    assert!(runner.auth_job.is_none());
    finish(&mut runner).await;
    Ok(())
}

#[tokio::test]
async fn logout_answers_a_displaced_uncommitted_login_exactly_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let gate = Arc::new(Gate::default());
    let _release = ReleaseOnDrop(gate.clone());
    let op = gate.clone();
    let fence = start(
        &mut runner,
        FakeClock::new(),
        Arc::new(Barrier::default()),
        async move {
            op.pass().await;
            Ok(Output::Commit(Box::new(dummy_account(9))))
        },
    );
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("worker reached the operation gate before logout displaced it");
    runner.command(Command::Logout).await?;
    assert!(
        matches!(drain(&runner).as_slice(),[Event::AuthResult {ticket,outcome:AuthOutcome::Refused(crate::AuthRefusal::Superseded)},Event::AuthChanged(AuthState::SignedOut)] if *ticket==fence.ticket)
    );
    finish(&mut runner).await;
    assert!(drain(&runner).is_empty());
    assert!(runner.auth_job.is_none());
    assert!(runner.vault.load()?.is_none());
    Ok(())
}

#[tokio::test]
async fn shutdown_reconciles_entered_save_on_new_generation_startup() -> Result<()> {
    for entered_commit in [false, true] {
        let dir = tempfile::tempdir()?;
        let mut runner = fixture(dir.path())?;
        let gate = Arc::new(Gate::default());
        let _release = ReleaseOnDrop(gate.clone());
        let barrier = Arc::new(if entered_commit {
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
        start(&mut runner, FakeClock::new(), barrier.clone(), async {
            Ok(Output::Commit(Box::new(dummy_account(9))))
        });
        tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
            .await
            .expect("worker reached the commit-entry gate before teardown");
        tokio::time::timeout(Duration::from_secs(5), runner.teardown()).await?;
        assert!(
            drain(&runner).is_empty(),
            "the retiring consumer must not receive a stale answer"
        );
        gate.release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), barrier.finished.notified()).await?;
        // The worker may publish into the old queue after release; a tagged reply
        // there must not reach the retiring consumer either. Check again after the
        // worker settles, before dropping the runner.
        assert!(
            drain(&runner).is_empty(),
            "the retiring consumer must not receive a late answer after release"
        );
        let config = runner.config.clone();
        let vault = runner.vault.clone();
        drop(runner);
        let events = Events {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            waker: Arc::new(|| ()),
            drained: Arc::new(Notify::new()),
        };
        let mut replacement = Runner::new(config, vault, events, Arc::new(AtomicU64::new(0)), 2)?;
        tokio::time::timeout(Duration::from_secs(5), replacement.resume())
            .await
            .expect("replacement generation resumed")?;
        let events = drain(&replacement);
        if entered_commit {
            assert!(matches!(
                events.as_slice(),
                [
                    Event::AuthChanged(AuthState::SignedIn {
                        user_id: 9,
                        resumed: true
                    }),
                    Event::SessionStorage(CredentialStorage::PlaintextFile)
                ]
            ));
        } else {
            assert!(matches!(events.as_slice(), [Event::AuthChanged(AuthState::SignedOut)]));
        }
        tokio::time::timeout(Duration::from_secs(5), replacement.teardown())
            .await
            .expect("replacement generation tore down");
    }
    Ok(())
}

use crate::auth_execution::{Answer, AuthOutcome, Fence, TokioClock};

fn fence() -> Fence {
    Fence::new(
        AuthTicket {
            generation: 1,
            attempt: 1,
        },
        tokio::time::Instant::now() + std::time::Duration::from_secs(45),
        Arc::new(TokioClock),
        false,
    )
}

// Fence outcome pins: a storage failure after valid credentials is a typed, restart-only
// save failure; a worker panic stays a generic retryable failure.

#[tokio::test]
async fn a_failed_session_save_is_a_typed_save_failure() {
    let fence = Arc::new(fence());
    let committing = fence.clone();
    tokio::task::spawn_blocking(move || committing.commit(|| Err(anyhow::anyhow!("fixture save failure"))))
        .await
        .unwrap();
    assert!(matches!(
        fence.take().await,
        Some(Answer::Outcome(AuthOutcome::Failed {
            kind: AuthFailureKind::SaveFailed,
        }))
    ));
}

#[tokio::test]
async fn a_worker_failure_stays_a_generic_failure() {
    let fence = fence();
    fence.fail().await;
    assert!(matches!(
        fence.take().await,
        Some(Answer::Outcome(AuthOutcome::Failed {
            kind: AuthFailureKind::Other,
        }))
    ));
}
