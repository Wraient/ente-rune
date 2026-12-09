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
use super::fixture;
use super::loader::LoaderState;
use super::machine::{AlbumsEvent, AlbumsState, CoverState};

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

fn signed_out() -> EngineEvent {
    EngineEvent::AuthChanged(AuthState::SignedOut)
}

fn sync_done() -> EngineEvent {
    EngineEvent::SyncDone(ente_store::Counts {
        collections: 1,
        files: 2,
        trash: 0,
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

#[test]
fn a_sync_commit_refills_an_empty_first_load_and_reloads_a_ready_list() {
    // First login can run the first load before the first sync has stored any album, so the
    // query answers with nothing and the overview would stay empty forever: no shell code
    // sends `Reload`, and a repeated `SignedIn` is ignored. A sync commit reloads.
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let generation = handle.worker_generation();
    let mut albums = Albums::loading();
    albums.link_engine(handle, owner);
    albums.engine_event(&signed_in());
    let first = QueryTicket { generation, attempt: 1 };
    assert!(albums.engine_event(&answer(owner, first, page(0), Ok(albums_page(&[], None)))));
    assert!(matches!(albums.state(), AlbumsState::Empty { attempt: 0, .. }));

    albums.engine_event(&sync_done());
    assert!(
        matches!(albums.state(), AlbumsState::Loading { attempt: 1, .. }),
        "a sync after an empty first load refills the overview"
    );
    let after_sync = QueryTicket { generation, attempt: 2 };
    assert!(albums.engine_event(&answer(owner, after_sync, page(0), Ok(albums_page(&[1], None)))));
    assert!(matches!(albums.state(), AlbumsState::Ready(_)));

    // A later sync reloads behind the shown list; only its answer replaces it.
    albums.engine_event(&sync_done());
    assert!(matches!(albums.state(), AlbumsState::Ready(_)));
    let reload = QueryTicket { generation, attempt: 3 };
    assert!(albums.engine_event(&answer(owner, reload, page(0), Ok(albums_page(&[2], None)))));
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("the sync reload publishes");
    };
    assert_eq!(data.albums.iter().map(|album| album.id).collect::<Vec<_>>(), vec![2]);
    engine.shutdown().expect("engine stops");
}

#[test]
fn a_sync_during_the_first_load_supersedes_the_stale_attempt() {
    // A sync can finish while the first load is still paging. Its pages may predate the
    // commit, so the reload must supersede the in-flight attempt; answered old tickets
    // (including a superseded reload) change nothing.
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let generation = handle.worker_generation();
    let mut albums = Albums::loading();
    albums.link_engine(handle, owner);
    albums.engine_event(&signed_in());
    let first = QueryTicket { generation, attempt: 1 };
    assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 0, .. }));

    albums.engine_event(&sync_done());
    assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 1, .. }));
    // A second completion before an answer supersedes again; only the newest is live.
    albums.engine_event(&sync_done());
    assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 2, .. }));
    let superseded = QueryTicket { generation, attempt: 2 };
    assert!(!albums.engine_event(&answer(owner, first, page(0), Ok(albums_page(&[9], None)))));
    assert!(!albums.engine_event(&answer(owner, superseded, page(0), Ok(albums_page(&[8], None)))));
    assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 2, .. }));

    let live = QueryTicket { generation, attempt: 3 };
    assert!(albums.engine_event(&answer(owner, live, page(0), Ok(albums_page(&[1], None)))));
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("the post-sync load publishes");
    };
    assert_eq!(data.albums.iter().map(|album| album.id).collect::<Vec<_>>(), vec![1]);
    engine.shutdown().expect("engine stops");
}

#[test]
fn signing_out_mid_load_retires_the_page_and_a_late_answer_cannot_publish() {
    // Privacy (round-3 review): a page admitted before the logout wipe must not publish
    // afterwards. Sign-out aborts it and resets the machine, so its late answer names a
    // superseded ticket and attempt.
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let generation = handle.worker_generation();
    let mut albums = Albums::loading();
    albums.link_engine(handle, owner);
    albums.engine_event(&signed_in());
    let first = QueryTicket { generation, attempt: 1 };
    assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 0, .. }));
    assert!(
        matches!(albums.loader, LoaderState::Loading(_)),
        "the first page is in flight"
    );

    albums.engine_event(&signed_out());
    assert!(
        matches!(albums.loader, LoaderState::Idle),
        "sign-out retires the in-flight page"
    );
    let AlbumsState::Loading { attempt, .. } = albums.state() else {
        panic!("sign-out never leaves a list behind");
    };
    assert_eq!(*attempt, 1, "the reset fences the old session's attempt");

    // The page that was already in flight cannot publish into the signed-out machine.
    assert!(!albums.engine_event(&answer(owner, first, page(0), Ok(albums_page(&[9], None)))));
    assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 1, .. }));

    // Re-login starts a fresh load from the skeleton; only its own answer publishes.
    albums.engine_event(&signed_in());
    assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 1, .. }));
    let next = QueryTicket { generation, attempt: 2 };
    assert!(albums.engine_event(&answer(owner, next, page(0), Ok(albums_page(&[2], None)))));
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("the next session's page publishes");
    };
    assert_eq!(data.albums.iter().map(|album| album.id).collect::<Vec<_>>(), vec![2]);
    engine.shutdown().expect("engine stops");
}

#[test]
fn signing_out_from_ready_clears_the_previous_users_list() {
    // A kept `Ready` list would flash the old user's album names after the next login on a
    // shared machine. Sign-out drops it; re-login loads fresh and a delayed answer for the
    // old list cannot refill the skeleton.
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let generation = handle.worker_generation();
    let mut albums = Albums::loading();
    albums.link_engine(handle, owner);
    albums.engine_event(&signed_in());
    let first = QueryTicket { generation, attempt: 1 };
    assert!(albums.engine_event(&answer(owner, first, page(0), Ok(albums_page(&[1], None)))));
    assert!(matches!(albums.state(), AlbumsState::Ready(_)));

    albums.engine_event(&signed_out());
    let AlbumsState::Loading { attempt, .. } = albums.state() else {
        panic!("sign-out clears the shown list");
    };
    assert_eq!(*attempt, 1);
    // A delayed answer for the settled list changes nothing.
    assert!(!albums.engine_event(&answer(owner, first, page(0), Ok(albums_page(&[9], None)))));
    assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 1, .. }));

    albums.engine_event(&signed_in());
    assert!(matches!(albums.state(), AlbumsState::Loading { attempt: 1, .. }));
    let next = QueryTicket { generation, attempt: 2 };
    assert!(albums.engine_event(&answer(owner, next, page(0), Ok(albums_page(&[2], None)))));
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("the next session's list loads");
    };
    assert_eq!(data.albums.iter().map(|album| album.id).collect::<Vec<_>>(), vec![2]);
    engine.shutdown().expect("engine stops");
}

#[test]
fn a_later_load_never_reuses_an_earlier_page_ticket() {
    // Page tickets must stay unique within the consumer. The first load mints ticket 2 for
    // its second page; the reload must mint 3, so a delayed page-2 answer cannot stand in
    // for the new load's first page even when offsets coincide.
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let generation = handle.worker_generation();
    let mut albums = Albums::loading();
    albums.link_engine(handle, owner);
    albums.engine_event(&signed_in());
    let first = QueryTicket { generation, attempt: 1 };
    assert!(!albums.engine_event(&answer(owner, first, page(0), Ok(albums_page(&[1], Some(1))))));
    let second = QueryTicket { generation, attempt: 2 };
    assert!(albums.engine_event(&answer(owner, second, page(1), Ok(albums_page(&[2], None)))));
    assert!(matches!(albums.state(), AlbumsState::Ready(_)));

    albums.handle(AlbumsEvent::Reload, None);
    assert!(
        !albums.engine_event(&answer(owner, second, page(0), Ok(albums_page(&[9], None)))),
        "the old page ticket must not be live under the newer load"
    );
    assert!(matches!(albums.state(), AlbumsState::Ready(data) if data.albums.len() == 2));
    let live = QueryTicket { generation, attempt: 3 };
    assert!(albums.engine_event(&answer(owner, live, page(0), Ok(albums_page(&[4], None)))));
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("the live load publishes");
    };
    assert_eq!(data.albums.iter().map(|album| album.id).collect::<Vec<_>>(), vec![4]);
    engine.shutdown().expect("engine stops");
}

#[test]
fn engine_answers_paint_real_covers_through_the_manual_pool() {
    // Cover fetches sent to a real engine handle while signed out are refused by the
    // engine (`LoginRequired`); the answers below are fed back through the same
    // `Albums::engine_event` path the shell uses, so this exercises the production call
    // site end to end: fetch answer, pool decode of the real bytes, paint.
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let mut albums = Albums::loading().with_manual_decoder();
    let waker: rune::Waker = Arc::new(|| {});
    albums.start(&waker);
    albums.link_engine(handle.clone(), owner);
    let thumb_owner = albums.thumb_owner().expect("linked");
    albums.handle(
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
        None,
    );
    albums.handle(
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        None,
    );
    albums.handle(AlbumsEvent::VisibleRows(0..100), None);
    let engine_gen = handle.thumbnail_generation(thumb_owner);
    let live: Vec<(i64, i64, u64)> = match albums.state() {
        AlbumsState::Ready(data) => {
            let mut fetching = data.covers.fetching();
            fetching.sort_unstable();
            fetching
        }
        _ => panic!("not ready"),
    };
    assert!(!live.is_empty(), "visible covers are fetching");
    for (_, file, token) in &live {
        let jpeg = ente_media::synthetic::jpeg(*file as u64);
        albums.engine_event(&EngineEvent::ThumbnailReady {
            id: *file,
            generation: engine_gen,
            token: *token,
            jpeg,
            owner: thumb_owner,
        });
    }
    assert!(albums.drive_decodes() > 0, "fetched bytes decode in the pool");
    albums.poll();
    match albums.state() {
        AlbumsState::Ready(data) => {
            assert!(data.covers.fetching().is_empty());
            assert!(data.covers.decoding().is_empty());
            assert!(
                albums.settled(),
                "all answers in, nothing decoding: idle draws no frames"
            );
            for (album, _, _) in &live {
                assert!(
                    matches!(
                        data.covers.get(album).map(|cover| &cover.state),
                        Some(CoverState::Ready { .. })
                    ),
                    "album {album} paints its cover"
                );
            }
        }
        _ => panic!("not ready"),
    }
    engine.shutdown().expect("engine stops");
}

#[test]
fn engine_failure_and_overload_leave_placeholders_and_foreign_owners_are_ignored() {
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let foreign = handle.thumb_owner();
    let mut albums = Albums::loading().with_manual_decoder();
    let waker: rune::Waker = Arc::new(|| {});
    albums.start(&waker);
    albums.link_engine(handle.clone(), owner);
    let thumb_owner = albums.thumb_owner().expect("linked");
    assert_ne!(thumb_owner, foreign);
    albums.handle(
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
        None,
    );
    albums.handle(
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        None,
    );
    albums.handle(AlbumsEvent::VisibleRows(0..100), None);
    let engine_gen = handle.thumbnail_generation(thumb_owner);
    let live: Vec<(i64, i64, u64)> = match albums.state() {
        AlbumsState::Ready(data) => data.covers.fetching(),
        _ => panic!("not ready"),
    };
    assert!(live.len() > 1);
    let (album_failed, file_failed, token_failed) = live[0];
    let (album_overloaded, file_overloaded, token_overloaded) = live[1];
    // A foreign owner's answer changes nothing, even for a live file and token.
    assert!(
        !albums.engine_event(&EngineEvent::ThumbnailReady {
            id: file_failed,
            generation: engine_gen,
            token: token_failed,
            jpeg: ente_media::synthetic::jpeg(file_failed as u64),
            owner: foreign,
        }),
        "the gallery owner's answer must not step the albums machine"
    );
    // A fetch failure fails its cover closed; the rest keep fetching.
    assert!(albums.engine_event(&EngineEvent::ThumbnailFailed {
        id: file_failed,
        generation: engine_gen,
        token: token_failed,
        message: "thumbnail is not available".into(),
        owner: thumb_owner,
    }));
    match albums.state() {
        AlbumsState::Ready(data) => {
            assert!(matches!(
                data.covers.get(&album_failed).map(|cover| &cover.state),
                Some(CoverState::Failed)
            ));
            assert!(
                data.covers
                    .fetching()
                    .iter()
                    .any(|(album, _, _)| *album == album_overloaded),
                "unfailed fetches keep running"
            );
        }
        _ => panic!("not ready"),
    }
    // An overload notice fails the listed attempt; every other live fetch would fail on a
    // truncated notice, and a reload retries them all.
    assert!(albums.engine_event(&EngineEvent::ThumbnailsOverloaded {
        generation: engine_gen,
        requests: vec![ente_sync::ThumbRequest {
            id: file_overloaded,
            token: token_overloaded,
        }],
        overflowed: false,
        watermark: token_overloaded,
        owner: thumb_owner,
    }));
    match albums.state() {
        AlbumsState::Ready(data) => {
            assert!(matches!(
                data.covers.get(&album_overloaded).map(|cover| &cover.state),
                Some(CoverState::Failed)
            ));
        }
        _ => panic!("not ready"),
    }
    // Fail every remaining live fetch too: placeholders, not spinners. Every failure is
    // terminal, so nothing stays in flight and idle draws no frames.
    let rest: Vec<(i64, i64, u64)> = match albums.state() {
        AlbumsState::Ready(data) => data.covers.fetching(),
        _ => panic!("not ready"),
    };
    for (_, file, token) in &rest {
        assert!(albums.engine_event(&EngineEvent::ThumbnailFailed {
            id: *file,
            generation: engine_gen,
            token: *token,
            message: "thumbnail is not available".into(),
            owner: thumb_owner,
        }));
    }
    assert!(albums.settled());
    engine.shutdown().expect("engine stops");
}

#[test]
fn sign_out_fences_live_fetches_so_old_answers_cannot_match_the_next_session() {
    // A sign-out drops the list and fences the engine one generation above the live
    // fetches: late answers are dropped at drain and can never match the next session's
    // re-minted tokens (every fresh load restarts at token zero).
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let mut albums = Albums::loading().with_manual_decoder();
    let waker: rune::Waker = Arc::new(|| {});
    albums.start(&waker);
    albums.link_engine(handle.clone(), owner);
    let thumb_owner = albums.thumb_owner().expect("linked");
    albums.handle(
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
        None,
    );
    albums.handle(
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        None,
    );
    albums.handle(AlbumsEvent::VisibleRows(0..100), None);
    let live: Vec<(i64, i64, u64)> = match albums.state() {
        AlbumsState::Ready(data) => data.covers.fetching(),
        _ => panic!("not ready"),
    };
    assert!(!live.is_empty());
    let fenced = handle.thumbnail_generation(thumb_owner);
    assert!(albums.engine_event(&EngineEvent::AuthChanged(AuthState::SignedOut)));
    assert!(matches!(albums.state(), AlbumsState::Loading { .. }));
    assert_eq!(
        handle.thumbnail_generation(thumb_owner),
        fenced.saturating_add(1),
        "sign-out fences the engine past the live fetches"
    );
    engine.shutdown().expect("engine stops");
}
