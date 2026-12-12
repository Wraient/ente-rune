//! Query dispatch tests: caller identity survives equal tickets and queries, and publishing a
//! finished details answer never makes the dispatch loop wait on the store lock.
use super::{drain, signed_in_runner};
use crate::Event;
use crate::lock;
use anyhow::Result;
use std::time::Duration;

#[tokio::test(flavor = "current_thread")]
async fn review_probe_two_pages_of_one_album_both_answered() -> Result<()> {
    use crate::{Query, QueryOwner, QueryRequest, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let generation = runner.worker_generation;
    let page0 = Query::AlbumFiles {
        collection: 1,
        limit: 100,
        offset: 0,
    };
    let page1 = Query::AlbumFiles {
        collection: 1,
        limit: 100,
        offset: 100,
    };
    runner.start_query(QueryRequest {
        owner: QueryOwner::test(1),
        ticket: QueryTicket { generation, attempt: 1 },
        query: page0.clone(),
    });
    runner.start_query(QueryRequest {
        owner: QueryOwner::test(1),
        ticket: QueryTicket { generation, attempt: 2 },
        query: page1.clone(),
    });
    while let Some(done) = runner.queries.join_next_with_id().await {
        runner.query_finished(done).await;
    }
    let answers = drain(&runner)
        .into_iter()
        .filter_map(|event| match event {
            Event::QueryAnswer { ticket, query, .. } => Some((ticket.attempt, query)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 2, "both pages are owed an answer: {answers:?}");
    assert!(answers.contains(&(1, page0.clone())));
    assert!(answers.contains(&(2, page1.clone())));

    // Another worker generation and attempt zero are stale and change nothing.
    runner.start_query(QueryRequest {
        owner: QueryOwner::test(1),
        ticket: QueryTicket {
            generation: generation + 1,
            attempt: 3,
        },
        query: page0.clone(),
    });
    runner.start_query(QueryRequest {
        owner: QueryOwner::test(1),
        ticket: QueryTicket { generation, attempt: 0 },
        query: page0.clone(),
    });
    assert!(runner.queries.is_empty(), "stale requests spawn no work");
    assert!(drain(&runner).is_empty());
    runner.teardown().await;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn sign_out_retires_query_work_before_publishing_answers() -> Result<()> {
    use crate::{Query, QueryOwner, QueryRequest, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let generation = runner.worker_generation;
    runner.start_query(QueryRequest {
        owner: QueryOwner::test(1),
        ticket: QueryTicket { generation, attempt: 1 },
        query: Query::Archive { limit: 10, offset: 0 },
    });
    runner.sign_out(None).await;
    assert!(runner.queries.is_empty(), "sign-out must retire query work");
    // Draining the retired set must publish nothing: the old session owns no answers.
    while let Some(done) = runner.queries.join_next_with_id().await {
        runner.query_finished(done).await;
    }
    assert!(
        !drain(&runner)
            .into_iter()
            .any(|event| matches!(event, Event::QueryAnswer { .. })),
        "no query answer may follow SignedOut"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn query_admission_is_bounded_by_permits() -> Result<()> {
    use crate::{Query, QueryFailure, QueryOwner, QueryRequest, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let generation = runner.worker_generation;
    let request = |attempt| QueryRequest {
        owner: QueryOwner::test(1),
        ticket: QueryTicket { generation, attempt },
        query: Query::Archive { limit: 1, offset: 0 },
    };
    // Hold the store so every admitted read stays inside its blocking closure and keeps a
    // permit; the 17th request must then receive an explicit Busy answer.
    let store = runner.store.clone();
    let guard = lock(&store);
    for attempt in 1..=16 {
        runner.start_query(request(attempt));
    }
    runner.start_query(request(17));
    let busy = drain(&runner)
        .into_iter()
        .filter(|event| matches!(event, Event::QueryAnswer { ticket, result: Err(QueryFailure::Busy), .. } if ticket.attempt == 17))
        .count();
    assert_eq!(busy, 1, "a request beyond the permit budget gets one Busy answer");
    drop(guard);
    // Every read has finished and released its permit, but none is joined yet: the
    // unpublished results still count, so the next request is Busy, not a 17th entry.
    drop(runner.query_permits.clone().acquire_many_owned(16).await?);
    runner.start_query(request(18));
    assert!(
        matches!(&drain(&runner)[..], [Event::QueryAnswer { ticket, result: Err(QueryFailure::Busy), .. }] if ticket.attempt == 18)
    );
    while let Some(done) = runner.queries.join_next_with_id().await {
        runner.query_finished(done).await;
    }
    let answers = drain(&runner)
        .into_iter()
        .filter(|event| matches!(event, Event::QueryAnswer { .. }))
        .count();
    assert_eq!(answers, 16, "the 16 admitted reads each answer once");
    runner.teardown().await;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn equal_tickets_from_two_callers_echo_their_distinct_queries() -> Result<()> {
    use crate::{Query, QueryOwner, QueryRequest, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let shared_ticket = QueryTicket {
        generation: runner.worker_generation,
        attempt: 1,
    };
    let archive = Query::Archive { limit: 1, offset: 0 };
    let hidden = Query::Hidden { limit: 1, offset: 0 };
    runner.start_query(QueryRequest {
        owner: QueryOwner::test(1),
        ticket: shared_ticket,
        query: archive.clone(),
    });
    runner.start_query(QueryRequest {
        owner: QueryOwner::test(1),
        ticket: shared_ticket,
        query: hidden.clone(),
    });
    while let Some(done) = runner.queries.join_next_with_id().await {
        runner.query_finished(done).await;
    }
    let answers = drain(&runner)
        .into_iter()
        .filter_map(|event| match event {
            Event::QueryAnswer { ticket, query, .. } => Some((ticket, query)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 2);
    assert!(answers.contains(&(shared_ticket, archive)));
    assert!(answers.contains(&(shared_ticket, hidden)));
    runner.teardown().await;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn identical_tickets_and_queries_stay_distinguishable_by_owner() -> Result<()> {
    use crate::{Query, QueryOwner, QueryRequest, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    // Two independent consumers that happen to mint the same ticket and send the same query.
    let shared_ticket = QueryTicket {
        generation: runner.worker_generation,
        attempt: 1,
    };
    let archive = Query::Archive { limit: 1, offset: 0 };
    let first = QueryOwner::test(1);
    let second = QueryOwner::test(2);
    runner.start_query(QueryRequest {
        owner: first,
        ticket: shared_ticket,
        query: archive.clone(),
    });
    runner.start_query(QueryRequest {
        owner: second,
        ticket: shared_ticket,
        query: archive.clone(),
    });
    while let Some(done) = runner.queries.join_next_with_id().await {
        runner.query_finished(done).await;
    }
    let answers = drain(&runner)
        .into_iter()
        .filter_map(|event| match event {
            Event::QueryAnswer {
                owner, ticket, query, ..
            } => Some((owner, ticket, query)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 2, "both consumers are owed an answer: {answers:?}");
    assert!(answers.contains(&(first, shared_ticket, archive.clone())));
    assert!(answers.contains(&(second, shared_ticket, archive)));
    runner.teardown().await;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn query_finished_never_waits_on_the_store_lock() -> Result<()> {
    use crate::lock;
    use crate::query::QueryDone;
    use crate::{Query, QueryAnswer, QueryOwner, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let owner = QueryOwner::test(1);
    let ticket = QueryTicket {
        generation: runner.worker_generation,
        attempt: 1,
    };
    // A finished details read, waiting to be published. Publishing it must not run a store
    // read on the dispatch loop: the loop stays free while another holder owns the store.
    let details = details(33);
    let abort = runner.queries.spawn(async move {
        QueryDone {
            owner,
            ticket,
            result: Ok(QueryAnswer::FileDetails(Box::new(details))),
        }
    });
    runner
        .query_tasks
        .insert(abort.id(), (owner, ticket, Query::FileDetails { file: 33 }));
    let done = runner.queries.join_next_with_id().await.expect("fixture task finished");
    let store = runner.store.clone();
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::Builder::new()
        .name("query-store-holder".into())
        .spawn(move || {
            let _guard = lock(&store);
            held_tx.send(()).expect("test observes the held store");
            let _ = release_rx.recv();
        })
        .expect("store holder spawns");
    held_rx.recv().expect("holder acquired the store");
    tokio::time::timeout(Duration::from_secs(5), runner.query_finished(done))
        .await
        .expect("publishing a finished details answer must not wait on the store lock");
    release_tx.send(()).ok();
    holder.join().expect("holder thread");
    assert!(
        drain(&runner).into_iter().any(|event| matches!(
            event,
            Event::QueryAnswer { owner: echoed, result: Ok(QueryAnswer::FileDetails(_)), .. } if echoed == owner
        )),
        "the finished details answer is published after the join"
    );
    runner.teardown().await;
    Ok(())
}

fn details(id: i64) -> crate::FileDetails {
    crate::FileDetails {
        id,
        title: "a.jpg".into(),
        kind: crate::FileKind::Image,
        creation_time: None,
        modification_time: None,
        size_bytes: None,
        width: None,
        height: None,
        megapixels: None,
        camera_make: None,
        camera_model: None,
        location: None,
        caption: None,
        duration_seconds: None,
        albums: Vec::new(),
    }
}

#[test]
fn details_answer_for_a_file_skipped_during_decrypt_is_not_in_replica() -> Result<()> {
    use crate::{Query, QueryAnswer, QueryFailure};
    let store = std::sync::Mutex::new(crate::tests::replica_with_file(33)?);
    let query = Query::FileDetails { file: 33 };
    let decrypted = || Ok(QueryAnswer::FileDetails(Box::new(details(33))));
    assert!(matches!(
        super::super::query_plumbing::recheck_details(&store, &query, decrypted()),
        Ok(QueryAnswer::FileDetails(_))
    ));
    // Sync marks the file skipped after the read decrypted it but before publication.
    lock(&store).apply_files(1, &[], &[33], 3)?;
    assert_eq!(
        super::super::query_plumbing::recheck_details(&store, &query, decrypted()).err(),
        Some(QueryFailure::NotInReplica)
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn oversized_search_text_is_refused_before_work_starts() -> Result<()> {
    use crate::{Query, QueryFailure, QueryOwner, QueryRequest, QueryTicket};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let generation = runner.worker_generation;
    runner.start_query(QueryRequest {
        owner: QueryOwner::test(1),
        ticket: QueryTicket { generation, attempt: 1 },
        query: Query::SearchSuggestions {
            text: "a".repeat(crate::MAX_SEARCH_TEXT_BYTES + 1),
        },
    });
    let events = drain(&runner);
    let [
        Event::QueryAnswer {
            query: Query::SearchSuggestions { text },
            result: Err(QueryFailure::TooLarge),
            ..
        },
    ] = &events[..]
    else {
        panic!("an oversized search text is one terminal refusal: {events:?}");
    };
    assert_eq!(
        text.len(),
        crate::MAX_SEARCH_TEXT_BYTES,
        "the refusal echoes a bounded query, never the oversized paste"
    );
    assert!(runner.queries.is_empty(), "the refusal spawns no read");
    runner.teardown().await;
    Ok(())
}
