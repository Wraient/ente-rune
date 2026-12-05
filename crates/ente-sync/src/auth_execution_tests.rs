//! Fence outcome pins: a storage failure after valid credentials is a typed, restart-only
//! save failure; a worker panic stays a generic retryable failure.

use super::*;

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
