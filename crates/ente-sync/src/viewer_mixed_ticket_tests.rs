//! Mixed current/neighbour ticket admission through the real runner
//! (regression: two attempt counters let a neighbour ticket permanently
//! reject the next current fetch). Split from `viewer_tests` by capability
//! for the file-size cap; the harness stays there.
use super::tests::Harness;
use super::*;
use std::time::Duration;

#[tokio::test]
async fn mixed_current_and_neighbour_tickets_from_one_counter_all_admit() {
    // The host mints every fetch ticket — current photo, neighbour prefetch,
    // retry — from the viewer's one counter, interleaved with decode and
    // timer allocations from the same counter. Driven through the real
    // runner admission, every ticket must proceed: the strictly-increasing
    // check exists to fence retired attempts, not to reject live ones.
    let mut h = Harness::new();
    let mut next = 1u64;
    let mut mint = move || {
        let attempt = next;
        next += 1;
        attempt
    };
    let current = mint();
    let fake = h.fake(0);
    h.fetch(current, fake.clone());
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .expect("current fetch never entered");
    fake.release.notify_one();
    assert!(
        matches!(h.reply().await.take(), Some(ViewerAnswer::Fetched(_))),
        "the current fetch admits"
    );
    let decode = mint();
    h.decode(decode);
    assert!(
        matches!(h.reply().await.take(), Some(ViewerAnswer::Decoded(_))),
        "the decode admits"
    );
    let _timer = mint();
    let neighbour = mint();
    let fake = h.fake(0);
    h.fetch(neighbour, fake.clone());
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .expect("neighbour fetch never entered");
    fake.release.notify_one();
    assert!(
        matches!(h.reply().await.take(), Some(ViewerAnswer::Fetched(_))),
        "the neighbour fetch admits after decode and timer allocations burned tickets"
    );
    let next_current = mint();
    let fake = h.fake(0);
    h.fetch(next_current, fake.clone());
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .expect("next current fetch never entered");
    fake.release.notify_one();
    assert!(
        matches!(h.reply().await.take(), Some(ViewerAnswer::Fetched(_))),
        "the next current fetch admits after the neighbour prefetch"
    );
    h.settled().await;
}

#[tokio::test]
async fn separate_fetches_never_share_a_plaintext_path() {
    // Production names each fetch's plaintext by ticket
    // (`viewer_fetch.rs:45-48`), so the process-global cleanup worker can
    // never unlink another fetch's file. A harness that reuses one path does:
    // the removal queued when the first lease drops can race the second
    // fetch's write and lease install, failing it with NotFound.
    let mut h = Harness::new();
    let mut paths = Vec::new();
    for attempt in 1..=2 {
        let fake = h.fake(0);
        h.fetch(attempt, fake.clone());
        tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
            .await
            .expect("fetch never entered");
        fake.release.notify_one();
        let Some(ViewerAnswer::Fetched(file)) = h.reply().await.take() else {
            panic!("fetch {attempt} did not return a lease")
        };
        paths.push(file.path().to_path_buf());
    }
    assert_ne!(paths[0], paths[1], "two fetches shared one plaintext path");
    h.settled().await;
}

#[tokio::test]
async fn split_counter_tickets_are_rejected_as_stale() {
    // The regression this pins: two counters (the slots' for neighbours, the
    // source machine's for the current photo) let a neighbour ticket of 4
    // precede a legitimate current ticket of 2, which the runner permanently
    // rejects. The host now mints from one counter (above); this keeps the
    // runner's fencing itself honest.
    let mut h = Harness::new();
    let fake = h.fake(0);
    h.fetch(4, fake.clone());
    tokio::time::timeout(Duration::from_secs(10), fake.entered.notified())
        .await
        .expect("neighbour fetch never entered");
    fake.release.notify_one();
    assert!(matches!(h.reply().await.take(), Some(ViewerAnswer::Fetched(_))));
    let fake = h.fake(0);
    h.fetch(2, fake.clone());
    assert!(
        matches!(
            h.reply().await.take(),
            Some(ViewerAnswer::Failed(ViewerFailure::Permanent))
        ),
        "a ticket behind the admitted floor is stale, permanently"
    );
    h.settled().await;
}
