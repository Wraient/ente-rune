//! Page service tests. Pure fixtures pin the transitions; the real-engine tests at the
//! bottom prove the two acceptance paths against a fixture replica: the overview cover is
//! projected from the resolved summary, and a stale Normal tile cannot read a hidden album
//! (issue #216).

use std::sync::Arc;

use ente_sync::{
    AlbumList, AlbumSort, AlbumSummary, CollectionKind, Command, Config, Engine, Event as EngineEvent, QueryOwner,
    QueryRequest, Share,
};

use super::*;
use crate::page::{AlbumPageState, Window};

fn header() -> Header {
    Header {
        id: 37,
        section: AlbumSection::Normal,
        kind: CollectionKind::Album,
        share: Share::Owned,
        sort_by: AlbumSort::Date,
        name: "Stale tile".into(),
        file_count: 0,
        cover_file_id: None,
    }
}

fn summary(id: i64, name: &str, file_count: u64, cover: Option<i64>) -> AlbumSummary {
    AlbumSummary {
        id,
        kind: CollectionKind::Album,
        name: name.into(),
        owner_id: 7,
        share: Share::Owned,
        file_count,
        cover,
        latest_file: cover,
        updation_time: 1,
        archived: false,
        pinned: false,
        sharee_pinned: false,
        asc: false,
        sort_by: AlbumSort::Date,
    }
}

fn albums_page(albums: Vec<AlbumSummary>, next_offset: Option<usize>) -> QueryAnswer {
    QueryAnswer::Albums(AlbumList {
        albums,
        pseudo: Vec::new(),
        next_offset,
    })
}

fn file(id: i64, creation_time: i64) -> ente_store::File {
    ente_store::File {
        id,
        owner_id: 7,
        title: format!("{id}.jpg"),
        creation_time,
        kind: "image".into(),
        width: None,
        height: None,
        visibility: "visible".into(),
    }
}

fn files(rows: &[(i64, i64)]) -> QueryAnswer {
    QueryAnswer::Files(rows.iter().map(|&(id, time)| file(id, time)).collect())
}

fn files_query() -> Query {
    Query::AlbumFiles {
        collection: 37,
        limit: 256,
        offset: 0,
    }
}

fn albums_query(section: AlbumSection, offset: usize) -> Query {
    Query::Albums {
        section,
        limit: LOOKUP_LIMIT,
        offset,
    }
}

fn query_effect(effects: &[PageServiceEffect]) -> (QueryTicket, Query) {
    match effects {
        [PageServiceEffect::Query { ticket, query }] => (*ticket, query.clone()),
        other => panic!("expected exactly one query, got {other:?}"),
    }
}

/// Opens `header()` and answers the first summary page with `summary`; returns the read.
fn open_and_resolve(service: &mut PageService, summary: AlbumSummary) -> (QueryTicket, Query) {
    let (ticket, query) = query_effect(&service.open(header(), HiddenAccess::Unlocked));
    assert_eq!(query, albums_query(AlbumSection::Normal, 0));
    let effects = service.answer(ticket, &query, Ok(albums_page(vec![summary], None)));
    query_effect(&effects)
}

fn ready_service() -> PageService {
    let mut service = PageService::new(5);
    let (read, query) = open_and_resolve(&mut service, summary(37, "Trip", 2, Some(12)));
    assert!(
        service
            .answer(read, &query, Ok(files(&[(12, 100), (9, 90)])))
            .is_empty()
    );
    service
}

#[test]
fn open_resolves_the_summary_before_any_file_read() {
    let mut service = PageService::new(5);
    let effects = service.open(header(), HiddenAccess::Unlocked);
    let (ticket, query) = query_effect(&effects);
    assert_eq!(query, albums_query(AlbumSection::Normal, 0));
    assert_eq!(
        ticket,
        QueryTicket {
            generation: 5,
            attempt: 1
        }
    );

    let fresh = summary(37, "Trip", 2, Some(12));
    let effects = service.answer(ticket, &query, Ok(albums_page(vec![fresh], None)));
    let (read, query) = query_effect(&effects);
    assert_eq!(query, files_query());
    assert!(read.attempt > ticket.attempt, "the read gets its own fresh ticket");

    assert!(
        service
            .answer(read, &query, Ok(files(&[(12, 100), (9, 90)])))
            .is_empty()
    );
    match service.page() {
        AlbumPageState::Ready(Window { header, offset, tiles }) => {
            assert_eq!(header.name, "Trip", "the fresh summary replaces the stale projection");
            assert_eq!(header.file_count, 2);
            assert_eq!(header.cover_file_id, Some(12), "the overview's cover choice");
            assert_eq!(*offset, 0);
            assert_eq!(tiles.iter().map(|tile| tile.id).collect::<Vec<_>>(), vec![12, 9]);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn an_empty_summary_cover_stays_empty() {
    let mut service = PageService::new(5);
    let (read, query) = open_and_resolve(&mut service, summary(37, "Empty", 0, None));
    assert_eq!(query, files_query());
    assert!(service.answer(read, &query, Ok(files(&[]))).is_empty());
    match service.page() {
        AlbumPageState::Ready(Window { header, .. }) => {
            assert_eq!(header.cover_file_id, None, "the overview's empty cover fallback");
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn summary_walk_follows_short_pages_and_retires_on_a_stuck_offset() {
    let mut service = PageService::new(5);
    let effects = service.open(header(), HiddenAccess::Unlocked);
    let (first, query) = query_effect(&effects);
    let effects = service.answer(
        first,
        &query,
        Ok(albums_page(
            vec![summary(1, "Other", 1, None), summary(2, "Another", 1, None)],
            Some(2),
        )),
    );
    let (second, query) = query_effect(&effects);
    assert_eq!(query, albums_query(AlbumSection::Normal, 2));
    assert!(second.attempt > first.attempt);
    let read = service.answer(
        second,
        &query,
        Ok(albums_page(vec![summary(37, "Trip", 1, Some(5))], None)),
    );
    assert_eq!(query_effect(&read).1, files_query());

    // A page that does not advance must not loop the walk.
    let mut stuck = PageService::new(5);
    let (ticket, query) = query_effect(&stuck.open(header(), HiddenAccess::Unlocked));
    assert_eq!(
        stuck.answer(ticket, &query, Ok(albums_page(Vec::new(), Some(0)))),
        [PageServiceEffect::Retired]
    );
    assert!(matches!(stuck.page(), AlbumPageState::Closed));
}

#[test]
fn stale_normal_tile_for_a_now_hidden_album_never_reads_files() {
    let mut service = PageService::new(5);
    let (ticket, query) = query_effect(&service.open(header(), HiddenAccess::Unlocked));
    assert_eq!(query, albums_query(AlbumSection::Normal, 0));
    // The album moved to Hidden on another device: the current Normal section has no row.
    assert_eq!(
        service.answer(ticket, &query, Ok(albums_page(Vec::new(), None))),
        [PageServiceEffect::Retired],
        "a missing membership retires; it never falls through to AlbumFiles"
    );
    assert!(matches!(service.page(), AlbumPageState::Closed));
}

#[test]
fn hidden_open_needs_the_live_gate_and_locking_retires_the_page() {
    let hidden = || Header {
        section: AlbumSection::Hidden,
        ..header()
    };
    let mut service = PageService::new(5);
    assert_eq!(
        service.open(hidden(), HiddenAccess::Locked),
        [PageServiceEffect::Retired],
        "a locked gate never queries, even for a Hidden page"
    );
    assert!(matches!(service.page(), AlbumPageState::Closed));

    let (ticket, query) = query_effect(&service.open(hidden(), HiddenAccess::Unlocked));
    assert_eq!(query, albums_query(AlbumSection::Hidden, 0));
    assert_eq!(
        service.gate_locked(),
        [PageServiceEffect::Retired],
        "locking mid-lookup retires without reading"
    );
    assert!(matches!(service.page(), AlbumPageState::Closed));
    assert!(
        service
            .answer(
                ticket,
                &query,
                Ok(albums_page(vec![summary(37, "Trip", 1, Some(5))], None))
            )
            .is_empty()
    );
}

#[test]
fn refused_lookup_and_read_settle_once_and_retry_with_fresh_tickets() {
    let mut service = PageService::new(5);
    let (ticket, _) = query_effect(&service.open(header(), HiddenAccess::Unlocked));
    assert!(service.refused(ticket).is_empty());
    assert!(matches!(
        service.page(),
        AlbumPageState::Failed {
            error: QueryFailure::Busy,
            ..
        }
    ));
    assert!(service.refused(ticket).is_empty(), "one refusal settles once");
    assert!(matches!(service.page(), AlbumPageState::Failed { .. }));

    let (fresh, query) = query_effect(&service.retry());
    assert_eq!(query, albums_query(AlbumSection::Normal, 0));
    assert!(fresh.attempt > ticket.attempt, "retry mints a new summary ticket");
    let (read, _) = {
        let effects = service.answer(
            fresh,
            &query,
            Ok(albums_page(vec![summary(37, "Trip", 1, Some(5))], None)),
        );
        query_effect(&effects)
    };
    assert!(service.refused(read).is_empty());
    assert!(matches!(
        service.page(),
        AlbumPageState::Failed {
            error: QueryFailure::Busy,
            ..
        }
    ));
    // A ticket from before the last mint changes nothing.
    assert!(
        service
            .refused(QueryTicket {
                generation: 5,
                attempt: ticket.attempt
            })
            .is_empty()
    );
}

#[test]
fn sync_race_drops_the_inflight_read_and_resolves_before_reading_again() {
    let mut service = PageService::new(5);
    let (read, query) = open_and_resolve(&mut service, summary(37, "Trip", 1, Some(5)));
    // The first file read is in flight when the sync commit lands.
    let effects = service.replica_synced(HiddenAccess::Unlocked);
    let (resolved, summary_query) = query_effect(&effects);
    assert_eq!(summary_query, albums_query(AlbumSection::Normal, 0));
    // The old read answer is fenced by its ticket.
    assert!(service.answer(read, &query, Ok(files(&[(5, 50)]))).is_empty());
    assert!(matches!(service.page(), AlbumPageState::Resolving { .. }));

    let effects = service.answer(
        resolved,
        &summary_query,
        Ok(albums_page(vec![summary(37, "Trip", 1, Some(5))], None)),
    );
    let (read2, query2) = query_effect(&effects);
    assert_ne!(read, read2, "the reread has its own ticket");
    assert!(service.answer(read, &files_query(), Ok(files(&[(5, 50)]))).is_empty());
    assert!(service.answer(read2, &query2, Ok(files(&[(5, 50)]))).is_empty());
    assert!(matches!(service.page(), AlbumPageState::Ready(_)));
}

#[test]
fn retire_and_back_drop_the_lookup_and_late_answers_stay_quiet() {
    let mut service = PageService::new(5);
    let (ticket, query) = query_effect(&service.open(header(), HiddenAccess::Unlocked));
    assert!(service.retire().is_empty());
    assert!(matches!(service.page(), AlbumPageState::Closed));
    assert!(
        service
            .answer(
                ticket,
                &query,
                Ok(albums_page(vec![summary(37, "Trip", 1, Some(5))], None))
            )
            .is_empty()
    );

    let (ticket, query) = query_effect(&service.open(header(), HiddenAccess::Unlocked));
    assert_eq!(service.back(), [PageServiceEffect::Return(AlbumSection::Normal)]);
    assert!(matches!(service.page(), AlbumPageState::Closed));
    assert!(
        service
            .answer(
                ticket,
                &query,
                Ok(albums_page(vec![summary(37, "Trip", 1, Some(5))], None))
            )
            .is_empty()
    );
}

fn change_attempt(effects: &[PageServiceEffect]) -> u64 {
    match effects {
        [
            PageServiceEffect::Write(MutateRequest::SetCollectionVisibility {
                attempt,
                collection,
                visibility,
            }),
        ] => {
            assert_eq!(*collection, 37);
            assert_eq!(*visibility, LibraryVisibility::Hidden);
            *attempt
        }
        other => panic!("expected one visibility write, got {other:?}"),
    }
}

#[test]
fn visibility_write_round_trip_fences_attempts() {
    let mut service = ready_service();
    let attempt = change_attempt(&service.change(LibraryVisibility::Hidden));
    assert_eq!(
        service.changed(attempt.saturating_add(1), Ok(())),
        Vec::new(),
        "a stale attempt cannot settle the write"
    );
    assert!(matches!(service.page(), AlbumPageState::Changing { .. }));
    assert_eq!(
        service.changed(attempt, Ok(())),
        [PageServiceEffect::RefreshAfterChange {
            from: AlbumSection::Normal,
            target: LibraryVisibility::Hidden
        }]
    );
    assert!(matches!(service.page(), AlbumPageState::Closed));
}

#[test]
fn sync_during_write_failure_resolves_before_restoring_the_error() {
    let mut service = ready_service();
    let attempt = change_attempt(&service.change(LibraryVisibility::Hidden));
    assert!(service.replica_synced(HiddenAccess::Unlocked).is_empty());
    assert!(matches!(service.page(), AlbumPageState::ChangingAfterSync { .. }));
    let effects = service.changed(attempt, Err(MutateFailure::Transient));
    let [
        PageServiceEffect::Query { query, .. },
        PageServiceEffect::ShowError(MutateFailure::Transient),
    ] = effects.as_slice()
    else {
        panic!("expected a resolve and the error, got {effects:?}");
    };
    assert_eq!(*query, albums_query(AlbumSection::Normal, 0));
}

/// One real engine on a throwaway profile (no network), seeded from a fixture collection.
struct RealEngine {
    dir: tempfile::TempDir,
    engine: Engine,
    wake: std::sync::mpsc::Receiver<()>,
}

fn engine_with(collection: ente_store::Collection, files: Vec<ente_store::File>) -> RealEngine {
    let dir = tempfile::tempdir().expect("temporary profile");
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: true,
    };
    let (wake_tx, wake) = std::sync::mpsc::channel();
    let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = wake_tx.send(());
    });
    let collection_id = collection.id;
    let started = ente_sync::test_support::start(config, waker, 7, move |store| {
        store.apply_collections(&[(collection_id, Some(collection))], &[], 1)?;
        let changes = files
            .into_iter()
            .map(|file| ente_store::FileChange {
                id: file.id,
                file: Some(file),
                remote_json: "{}".into(),
            })
            .collect::<Vec<_>>();
        store.apply_files(collection_id, &changes, &[], 1)?;
        Ok(())
    })
    .expect("engine starts");
    RealEngine {
        dir,
        engine: started.engine,
        wake,
    }
}

/// Runs every service effect through the fixture engine and feeds its own answers back,
/// exactly as the shell pump will. Other owners' events are ignored.
fn pump(
    real: &RealEngine,
    owner: QueryOwner,
    service: &mut PageService,
    mut effects: Vec<PageServiceEffect>,
    mut done: impl FnMut(&PageService) -> bool,
) -> Vec<Query> {
    let handle = real.engine.handle();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut log = Vec::new();
    loop {
        for effect in effects.drain(..) {
            match effect {
                PageServiceEffect::Query { ticket, query } => {
                    log.push(query.clone());
                    handle
                        .send(Command::Query(QueryRequest { owner, ticket, query }))
                        .expect("the fixture engine admits the query");
                }
                PageServiceEffect::Retired | PageServiceEffect::Return(_) => {}
                other => panic!("unexpected page effect {other:?}"),
            }
        }
        if done(service) {
            return log;
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "the fixture engine stalled");
        real.wake.recv_timeout(left).expect("the fixture engine stalled");
        for event in real.engine.drain_events() {
            if let EngineEvent::QueryAnswer {
                owner: answer_owner,
                ticket,
                query,
                result,
            } = event
                && answer_owner == owner
            {
                effects.extend(service.answer(ticket, &query, result));
            }
        }
    }
}

#[test]
fn real_engine_open_projects_the_overview_cover_and_reads_ordered_files() {
    let collection = ente_store::Collection {
        id: 37,
        name: "Trip".into(),
        kind: "album".into(),
        visibility: "visible".into(),
        remote_json: r#"{"id":37,"owner":{"id":7},"encryptedKey":"","type":"album","updationTime":1}"#.into(),
    };
    let real = engine_with(collection, vec![file(30, 300), file(20, 200), file(10, 100)]);
    let handle = real.engine.handle();
    let owner = handle.query_owner();
    let mut service = PageService::new(handle.worker_generation());
    let effects = service.open(header(), HiddenAccess::Unlocked);
    let log = pump(&real, owner, &mut service, effects, |service| {
        matches!(service.page(), AlbumPageState::Ready(_))
    });
    assert!(log.iter().any(|query| matches!(query, Query::Albums { .. })));
    assert!(log.iter().any(|query| matches!(query, Query::AlbumFiles { .. })));
    match service.page() {
        AlbumPageState::Ready(Window { header, offset, tiles }) => {
            assert_eq!(header.name, "Trip", "the replica's current name");
            assert_eq!(header.file_count, 3);
            assert_eq!(
                header.cover_file_id,
                Some(30),
                "the same cover the overview projects (newest file, no pub cover)"
            );
            assert_eq!(header.sort_by, AlbumSort::Date);
            assert_eq!(*offset, 0);
            assert_eq!(
                tiles.iter().map(|tile| tile.id).collect::<Vec<_>>(),
                vec![30, 20, 10],
                "the engine's saved order"
            );
        }
        other => panic!("expected Ready, got {other:?}"),
    }
    real.engine.shutdown().expect("engine stops");
    drop(real.dir);
}

/// Issue #216, from the CodeRabbit/Codex finding on #215: an overview tile may be stale
/// after another device hides the album. Opening it must resolve the summary first, find
/// no row in Normal, and retire; the hidden contents never reach an `AlbumFiles` read.
#[test]
fn real_engine_stale_normal_tile_cannot_read_a_now_hidden_album() {
    let collection = ente_store::Collection {
        id: 37,
        name: "Secret".into(),
        kind: "album".into(),
        visibility: "hidden".into(),
        remote_json: r#"{"id":37,"owner":{"id":7},"encryptedKey":"","type":"album","updationTime":1}"#.into(),
    };
    let real = engine_with(collection, vec![file(90, 900)]);
    let handle = real.engine.handle();
    let owner = handle.query_owner();
    let mut service = PageService::new(handle.worker_generation());
    let effects = service.open(header(), HiddenAccess::Unlocked);
    assert!(
        matches!(
            effects.as_slice(),
            [PageServiceEffect::Query {
                query: Query::Albums {
                    section: AlbumSection::Normal,
                    offset: 0,
                    ..
                },
                ..
            }]
        ),
        "Open resolves the current summary before any AlbumFiles read: {effects:?}"
    );
    let log = pump(&real, owner, &mut service, effects, |service| {
        matches!(service.page(), AlbumPageState::Closed)
    });
    assert!(matches!(service.page(), AlbumPageState::Closed));
    assert!(
        !log.iter().any(|query| matches!(query, Query::AlbumFiles { .. })),
        "a stale Normal tile never reads hidden contents: {log:?}"
    );
    real.engine.shutdown().expect("engine stops");
    drop(real.dir);
}
