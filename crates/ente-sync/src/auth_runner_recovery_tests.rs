//! Runner admission for account-recovery navigation: leaving the recovery form
//! for the password or email screens keeps sign-in working (round-1 review).
//! Split from `auth_runner_tests.rs` by capability (the 800-line file cap);
//! declared under the runner test root so production `runner.rs` stays capped.

#![forbid(unsafe_code)]

use super::super::{Runner, Scheduler};
use super::signed_in_runner;
use crate::{AuthCommand, AuthOutcome, AuthTicket, Command, Event, auth::AuthState};
use std::time::Duration;
use zeroize::Zeroizing;

fn fixture(dir: &std::path::Path) -> anyhow::Result<Runner> {
    let mut runner = signed_in_runner(dir)?;
    runner.vault.clear()?;
    runner.auth = AuthState::SignedOut;
    runner.scheduler = Scheduler::new(None);
    Ok(runner)
}

fn drain(runner: &Runner) -> Vec<Event> {
    crate::lock(&runner.events.queue).drain(..).collect()
}

async fn finish(runner: &mut Runner) {
    let done = tokio::time::timeout(Duration::from_secs(5), runner.auth_tasks.join_next())
        .await
        .expect("auth worker finished")
        .expect("auth task still installed");
    runner.auth_finished(done).await;
}

#[tokio::test]
async fn recovery_ready_admits_back_navigation_commands() -> anyhow::Result<()> {
    // Forgot password → Go back → Sign in / change email: the runner admits
    // `SubmitPassword` and `Start` from `AccountRecoveryReady`, each settling
    // exactly one terminal answer and restoring the challenge. The deadline is
    // already past, so the worker expires without touching the network.
    let dir = tempfile::tempdir()?;
    let mut runner = fixture(dir.path())?;
    let deadline = tokio::time::Instant::now();
    for (attempt, command) in [
        (1, AuthCommand::Password(Zeroizing::new("fixture".into()))),
        (
            2,
            AuthCommand::LoginStart {
                email: "other@example.com".into(),
            },
        ),
    ] {
        runner.auth = AuthState::AccountRecoveryReady;
        let ticket = AuthTicket { generation: 1, attempt };
        runner
            .command(Command::Auth {
                ticket,
                deadline,
                command,
            })
            .await?;
        assert!(matches!(runner.auth, AuthState::Busy), "attempt {attempt} admitted");
        finish(&mut runner).await;
        let events = drain(&runner);
        assert!(
            matches!(events.as_slice(), [Event::AuthResult { ticket: t, outcome: AuthOutcome::Failed { .. } }] if *t == ticket),
            "attempt {attempt} settles exactly once: {events:?}"
        );
        assert!(matches!(runner.auth, AuthState::AccountRecoveryReady));
    }
    Ok(())
}
