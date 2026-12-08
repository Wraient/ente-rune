//! Engine wiring around [`Albums`]: the first signed-in load, paged answers, owner and
//! generation fencing, restart settlement and fixture `Load` settlement (issue #130).
//!
//! The engine is the real `ente_sync::Engine` worker on a temporary profile pointing at
//! `test.invalid`; no network request is made. Answers are fed through the public
//! `EngineEvent` path the shell uses, so this exercises the production call site.
#![forbid(unsafe_code)]

use std::sync::Arc;

use ente_sync::auth::AuthState;
use ente_sync::{
    AlbumList, AlbumSection, AlbumSort, AlbumSummary, CollectionKind, Config, Engine, Event as EngineEvent,
    MAX_QUERY_PAGE, Query, QueryAnswer, QueryFailure, QueryOwner, QueryTicket, Share,
};

use super::Albums;
use super::machine::{AlbumsEvent, AlbumsState};

/// A real engine on a throwaway profile: no session, no network (`test.invalid`).
fn engine() -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().expect("temporary profile");
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    let engine = Engine::start(config, Arc::new(|| ())).expect("engine starts");
    (dir, engine)
}

fn signed_in() -> EngineEvent {
    EngineEvent::AuthChanged(AuthState::SignedIn {
        user_id: 7,
        resumed: true,
    })
}

fn summary(id: i64) -> AlbumSummary {
    AlbumSummary {
        id,
        kind: CollectionKind::Album,
        name: format!("album {id}"),
        owner_id: 7,
        share: Share::Owned,
        file_count: 3,
        cover: Some(id * 10),
        latest_file: Some(id * 10),
        updation_time: id * 100,
        archived: false,
        pinned: false,
        sharee_pinned: false,
        asc: false,
        sort_by: AlbumSort::Date,
    }
}

fn page(offset: usize) -> Query {
    Query::Albums {
        section: AlbumSection::Normal,
        limit: MAX_QUERY_PAGE,
        offset,
    }
}

fn albums_page(ids: &[i64], next: Option<usize>) -> QueryAnswer {
    QueryAnswer::Albums(AlbumList {
        albums: ids.iter().copied().map(summary).collect(),
        pseudo: Vec::new(),
        next_offset: next,
    })
}

fn answer(
    owner: QueryOwner,
    ticket: QueryTicket,
    query: Query,
    result: Result<QueryAnswer, QueryFailure>,
) -> EngineEvent {
    EngineEvent::QueryAnswer {
        owner,
        ticket,
        query,
        result,
    }
}

#[test]
fn signed_in_starts_the_paged_load_and_only_live_pages_advance_it() {
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let foreign = handle.query_owner();
    let generation = handle.worker_generation();
    let mut albums = Albums::loading();
    albums.link_engine(handle, owner);

    // Starting a query needs no repaint; the page answers below prove the load is live.
    albums.engine_event(&signed_in());
    let first = QueryTicket { generation, attempt: 1 };
    let first_query = page(0);

    // A foreign owner, a stale generation, a wrong page and a non-album query all change
    // nothing: the answer must name this consumer and the live ticket/query.
    for stale in [
        answer(foreign, first, first_query, Ok(albums_page(&[99], None))),
        answer(
            owner,
            QueryTicket {
                generation: generation.saturating_add(1),
                attempt: first.attempt,
            },
            first_query,
            Ok(albums_page(&[99], None)),
        ),
        answer(owner, first, page(1), Ok(albums_page(&[99], None))),
        answer(
            owner,
            first,
            Query::Archive { limit: 1, offset: 0 },
            Ok(albums_page(&[99], None)),
        ),
    ] {
        assert!(!albums.engine_event(&stale), "a stale answer changes nothing");
        assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 0, .. }));
    }

    // The live first page asks for offset 1 under the next ticket.
    assert!(!albums.engine_event(&answer(owner, first, first_query, Ok(albums_page(&[1], Some(1))),)));
    let second = QueryTicket { generation, attempt: 2 };
    assert!(
        albums.engine_event(&answer(owner, second, page(1), Ok(albums_page(&[2], None)),)),
        "the last page publishes the attempted list"
    );
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("two pages aggregate into one Ready list");
    };
    assert_eq!(data.attempt, 0);
    // `Ready` sorts `UpdatedDesc`: album 2 is newer than album 1.
    assert_eq!(data.albums.iter().map(|album| album.id).collect::<Vec<_>>(), vec![2, 1]);

    // A repeated SignedIn does not mint a reload, so no newer ticket exists to answer.
    assert!(
        !albums.engine_event(&signed_in()),
        "a repeated SignedIn does not reload"
    );
    assert!(!albums.engine_event(&answer(
        owner,
        QueryTicket { generation, attempt: 3 },
        page(0),
        Ok(albums_page(&[3], None)),
    )));
    assert!(matches!(albums.state(), AlbumsState::Ready(data) if data.attempt == 0));

    engine.shutdown().expect("engine stops");
}

#[test]
fn relinking_the_engine_settles_an_in_flight_page() {
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let mut albums = Albums::loading();
    albums.link_engine(handle.clone(), owner);
    albums.engine_event(&signed_in());
    assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 0, .. }));

    let replacement = handle.query_owner();
    albums.link_engine(handle, replacement);
    let AlbumsState::Failed { attempt, message, .. } = albums.state() else {
        panic!("the aborted page settles as Failed; nothing waits for the old handle");
    };
    assert_eq!(*attempt, 0);
    assert_eq!(message, "the engine restarted");
    engine.shutdown().expect("engine stops");
}

#[test]
fn fails_closed_on_a_page_failure_with_no_partial_list() {
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let generation = handle.worker_generation();
    let mut albums = Albums::loading();
    albums.link_engine(handle, owner);
    albums.engine_event(&signed_in());
    assert!(albums.engine_event(&answer(
        owner,
        QueryTicket { generation, attempt: 1 },
        page(0),
        Err(QueryFailure::Store),
    )));
    let AlbumsState::Failed { attempt, message, .. } = albums.state() else {
        panic!("a page failure is terminal");
    };
    assert_eq!(*attempt, 0);
    assert!(message.contains("replica"), "{message}");
    engine.shutdown().expect("engine stops");
}

#[test]
fn fixture_retry_settles_with_an_attempt_matched_failure() {
    // Issue #130: fixture scenes have no engine, so a Retry's `Load` must settle instead of
    // leaving the skeleton (and its vanished Retry control) forever.
    let mut albums = Albums::loading();
    albums.handle(
        AlbumsEvent::AlbumsFailed {
            attempt: 0,
            message: "network timeout".into(),
        },
        None,
    );
    assert!(albums.handle(AlbumsEvent::Retry, None));
    let AlbumsState::Failed { attempt, message, .. } = albums.state() else {
        panic!("the fixture retry settles as Failed");
    };
    assert_eq!(*attempt, 1);
    assert_eq!(message, "the engine is not running");
}
