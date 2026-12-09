use super::fixtures::*;
use super::*;
use serde_json::json;

#[test]
fn fixture_albums_sections_summaries_and_offset_paging() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Holiday", "album", "visible", Some(json!({"coverID": 12})))?;
    world.file(11, 1, 7, "visible", metadata("a.jpg", 0, 300), None, None)?;
    world.file(12, 1, 7, "visible", metadata("b.jpg", 0, 200), None, None)?;
    world.file(13, 1, 7, "visible", metadata("c.jpg", 0, 100), None, None)?;
    world.collection(2, 8, "Shared", "album", "visible", None)?;
    world.collection_extra(2, json!({"sharees": [{"id": 7, "role": "COLLABORATOR"}]}))?;
    world.file(21, 2, 8, "visible", metadata("d.jpg", 0, 50), None, None)?;
    world.collection(3, 7, "Favourites", "favorites", "visible", None)?;
    world.file(31, 3, 7, "visible", metadata("e.jpg", 0, 60), None, None)?;
    world.collection(4, 7, "Hidden", "defaultHidden", "hidden", None)?;
    world.collection(5, 7, "Old", "album", "archived", None)?;
    world.collection(6, 7, "Secret", "album", "hidden", None)?;

    let client = world.client(7);
    let QueryAnswer::Albums(list) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: 10,
            offset: 0,
        },
    )
    .expect("albums") else {
        panic!("wrong answer");
    };
    assert_eq!(list.albums.iter().map(|album| album.id).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(
        list.pseudo.iter().map(|pseudo| pseudo.kind).collect::<Vec<_>>(),
        [
            PseudoCollectionKind::All,
            PseudoCollectionKind::Archive,
            PseudoCollectionKind::Hidden,
            PseudoCollectionKind::Trash
        ]
    );
    let album = |id: i64| list.albums.iter().find(|album| album.id == id).expect("album");
    assert_eq!(
        (
            album(1).kind,
            album(1).file_count,
            album(1).cover,
            album(1).latest_file,
            album(1).owner_id,
            album(1).share,
            album(1).updation_time,
            album(1).archived,
            album(1).pinned,
            album(1).asc,
            album(1).sort_by
        ),
        (
            CollectionKind::Album,
            3,
            Some(12),
            Some(11),
            7,
            Share::Owned,
            1,
            false,
            false,
            false,
            AlbumSort::Date
        )
    );
    assert_eq!(
        album(2).share,
        Share::Incoming {
            role: ShareRole::Collaborator
        }
    );
    assert_eq!(album(3).kind, CollectionKind::Favorites);
    assert_eq!(album(1).name, "Holiday");
    assert_eq!(list.next_offset, None);

    let QueryAnswer::Albums(archived) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Archived,
            limit: 10,
            offset: 0,
        },
    )
    .expect("archived") else {
        panic!("wrong answer");
    };
    assert_eq!(archived.albums.iter().map(|album| album.id).collect::<Vec<_>>(), [5]);
    assert!(archived.albums[0].archived);

    let QueryAnswer::Albums(hidden) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Hidden,
            limit: 10,
            offset: 0,
        },
    )
    .expect("hidden") else {
        panic!("wrong answer");
    };
    assert_eq!(hidden.albums.iter().map(|album| album.id).collect::<Vec<_>>(), [4, 6]);
    assert_eq!(
        (hidden.albums[0].kind, hidden.albums[1].kind),
        (CollectionKind::Hidden, CollectionKind::Album)
    );

    // Real offset paging: every page is answered and next_offset walks to the end.
    let QueryAnswer::Albums(first) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: 1,
            offset: 0,
        },
    )
    .expect("page 0") else {
        panic!("wrong answer");
    };
    assert_eq!(first.albums.iter().map(|album| album.id).collect::<Vec<_>>(), [1]);
    assert_eq!(first.next_offset, Some(1));
    let QueryAnswer::Albums(second) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: 1,
            offset: 1,
        },
    )
    .expect("page 1") else {
        panic!("wrong answer");
    };
    assert_eq!(second.albums.iter().map(|album| album.id).collect::<Vec<_>>(), [2]);
    assert_eq!(second.next_offset, Some(2));
    Ok(())
}

#[test]
fn fixture_album_share_variants() -> anyhow::Result<()> {
    let mut world = World::new()?;
    let visible =
        |world: &mut World, id: i64, owner: i64| world.collection(id, owner, "Album", "album", "visible", None);
    visible(&mut world, 10, 7)?;
    visible(&mut world, 11, 7)?;
    world.collection_extra(11, json!({"sharees": [{"id": 8, "role": "VIEWER"}]}))?;
    visible(&mut world, 12, 7)?;
    world.collection_extra(12, json!({"publicURLs": [{"url": "https://albums.ente.com/?t=x"}]}))?;
    visible(&mut world, 13, 7)?;
    world.collection_extra(
        13,
        json!({"sharees": [{"id": 8, "role": "VIEWER"}], "publicURLs": [{"url": "https://albums.ente.com/?t=y"}]}),
    )?;
    visible(&mut world, 14, 8)?;
    world.collection_extra(14, json!({"sharees": [{"id": 7, "role": "VIEWER"}]}))?;
    visible(&mut world, 15, 8)?;
    world.collection_extra(15, json!({"sharees": [{"id": 7, "role": "ADMIN"}]}))?;
    visible(&mut world, 16, 8)?;
    world.collection_extra(16, json!({"sharees": [{"id": 7}]}))?;
    let client = world.client(7);
    let QueryAnswer::Albums(list) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: 10,
            offset: 0,
        },
    )
    .expect("albums") else {
        panic!("wrong answer");
    };
    let shares = list
        .albums
        .iter()
        .map(|album| (album.id, album.share))
        .collect::<Vec<_>>();
    assert_eq!(
        shares,
        [
            (10, Share::Owned),
            (11, Share::SharedOutgoing),
            (12, Share::SharedOnlyViaLink),
            (13, Share::SharedViaLink),
            (
                14,
                Share::Incoming {
                    role: ShareRole::Viewer
                }
            ),
            (15, Share::Incoming { role: ShareRole::Admin }),
            (
                16,
                Share::Incoming {
                    role: ShareRole::Viewer
                }
            ),
        ]
    );
    Ok(())
}

#[test]
fn fixture_pinned_and_album_sort_settings() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(
        20,
        7,
        "A",
        "album",
        "visible",
        Some(json!({"asc": true, "sortBy": "fileName"})),
    )?;
    world.collection_magic(20, "magicMetadata", json!({"order": 1}))?;
    world.collection(21, 8, "B", "album", "visible", None)?;
    world.collection_extra(21, json!({"sharees": [{"id": 7, "role": "VIEWER"}]}))?;
    world.collection_magic(21, "sharedMagicMetadata", json!({"order": 1}))?;
    let client = world.client(7);
    let QueryAnswer::Albums(list) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: 10,
            offset: 0,
        },
    )
    .expect("albums") else {
        panic!("wrong answer");
    };
    let a = list.albums.iter().find(|album| album.id == 20).expect("a");
    assert_eq!(
        (a.pinned, a.sharee_pinned, a.asc, a.sort_by),
        (true, false, true, AlbumSort::FileName)
    );
    let b = list.albums.iter().find(|album| album.id == 21).expect("b");
    assert_eq!((b.pinned, b.sharee_pinned), (false, true));
    Ok(())
}

#[test]
fn fixture_pseudo_summaries_and_trash_total() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    world.file(1, 1, 7, "visible", metadata("one.jpg", 0, 100), None, None)?;
    world.file(2, 1, 7, "archived", metadata("two.jpg", 0, 200), None, None)?;
    world.file(6, 1, 7, "visible", metadata("six.jpg", 0, 600), None, None)?;
    world.collection(2, 7, "Hidden", "defaultHidden", "hidden", None)?;
    world.file(3, 2, 7, "visible", metadata("three.jpg", 0, 300), None, None)?;
    world.collection(4, 7, "Old", "album", "archived", None)?;
    world.file(5, 4, 7, "visible", metadata("five.jpg", 0, 500), None, None)?;
    world.trash(6, 1, 999)?;
    let client = world.client(7);
    let QueryAnswer::Albums(list) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: 10,
            offset: 0,
        },
    )
    .expect("albums") else {
        panic!("wrong answer");
    };
    let pseudo = |kind| list.pseudo.iter().find(|pseudo| pseudo.kind == kind).expect("pseudo");
    assert_eq!(
        (
            pseudo(PseudoCollectionKind::All).count,
            pseudo(PseudoCollectionKind::All).latest
        ),
        (1, Some(1))
    );
    assert_eq!(
        (
            pseudo(PseudoCollectionKind::Archive).count,
            pseudo(PseudoCollectionKind::Archive).latest
        ),
        (1, Some(2))
    );
    assert_eq!(
        (
            pseudo(PseudoCollectionKind::Hidden).count,
            pseudo(PseudoCollectionKind::Hidden).latest
        ),
        (1, Some(3))
    );
    assert_eq!(
        (
            pseudo(PseudoCollectionKind::Trash).count,
            pseudo(PseudoCollectionKind::Trash).latest
        ),
        (1, Some(6))
    );
    assert_eq!(pseudo(PseudoCollectionKind::Trash).cover, None);
    Ok(())
}

#[test]
fn fixture_long_album_name_is_capped() -> anyhow::Result<()> {
    let mut world = World::new()?;
    let name = "x".repeat(10_000);
    world.collection(1, 7, &name, "album", "visible", None)?;
    let client = world.client(7);
    let QueryAnswer::Albums(list) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: 10,
            offset: 0,
        },
    )
    .expect("albums") else {
        panic!("wrong answer");
    };
    assert!(list.albums[0].name.len() <= 512, "album name is not byte-capped");
    Ok(())
}

#[test]
fn review_probe_query_answer_survives_a_full_queue() {
    let events = crate::Events {
        queue: std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
        waker: std::sync::Arc::new(|| {}),
        drained: std::sync::Arc::new(tokio::sync::Notify::new()),
    };
    events.push(crate::Event::QueryAnswer {
        owner: QueryOwner::test(1),
        ticket: QueryTicket {
            generation: 1,
            attempt: 1,
        },
        query: Query::Archive { limit: 1, offset: 0 },
        result: Err(QueryFailure::Busy),
    });
    for token in 0..64 {
        events.push(crate::Event::ThumbnailFailed {
            id: token as i64,
            generation: 0,
            token,
            message: String::new(),
            owner: crate::ThumbOwner::test(1),
        });
    }
    let queue = crate::lock(&events.queue);
    assert!(
        queue.iter().any(|e| matches!(e, crate::Event::QueryAnswer { .. })),
        "query answer evicted"
    );
}

#[test]
fn fixture_albums_byte_budget_stops_early_and_sets_next_offset() -> anyhow::Result<()> {
    let world = World::new()?;
    let name = "a".repeat(MAX_TEXT_BYTES);
    let count = (MAX_ALBUM_BYTES / MAX_TEXT_BYTES) + 2;
    let rows = (1..=count as i64)
        .map(|id| {
            let remote = format!(
                r#"{{"id":{id},"owner":{{"id":7}},"encryptedKey":"AA==","name":"{name}","type":"album","updationTime":1}}"#
            );
            (
                id,
                Some(ente_store::Collection {
                    id,
                    name: name.clone(),
                    kind: "album".into(),
                    visibility: "visible".into(),
                    remote_json: remote,
                }),
            )
        })
        .collect::<Vec<_>>();
    lock(&world.store).apply_collections(&rows, &[], 1)?;
    let client = world.client(7);
    let QueryAnswer::Albums(first) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: MAX_QUERY_PAGE,
            offset: 0,
        },
    )
    .expect("first page") else {
        panic!("wrong answer");
    };
    assert_eq!(first.albums.len(), MAX_ALBUM_BYTES / MAX_TEXT_BYTES);
    assert_eq!(first.next_offset, Some(first.albums.len()));
    let QueryAnswer::Albums(second) = run_query(
        &world,
        &client,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: MAX_QUERY_PAGE,
            offset: first.next_offset.unwrap(),
        },
    )
    .expect("second page") else {
        panic!("wrong answer");
    };
    assert_eq!(second.albums.len(), 2);
    assert_eq!(second.next_offset, None);
    Ok(())
}

#[test]
fn mixed_backlog_of_thumbnails_and_query_answers_never_evicts_answers() {
    let events = crate::Events {
        queue: std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
        waker: std::sync::Arc::new(|| {}),
        drained: std::sync::Arc::new(tokio::sync::Notify::new()),
    };
    for token in 0..55u64 {
        events.push(crate::Event::ThumbnailFailed {
            id: token as i64,
            generation: 0,
            token,
            message: String::new(),
            owner: crate::ThumbOwner::test(1),
        });
    }
    for attempt in 1..=10u64 {
        events.push(crate::Event::QueryAnswer {
            owner: QueryOwner::test(1),
            ticket: QueryTicket { generation: 1, attempt },
            query: Query::Archive { limit: 1, offset: 0 },
            result: Err(QueryFailure::Busy),
        });
    }
    let queue = crate::lock(&events.queue);
    let answers = queue
        .iter()
        .filter(|e| matches!(e, crate::Event::QueryAnswer { .. }))
        .count();
    assert_eq!(answers, 10, "all 10 query answers must remain protected");
}

#[test]
fn query_cancel_epoch_retires_a_read() {
    let epoch = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let cancel = QueryCancel::new(epoch.clone());
    assert!(!cancel.is_cancelled());
    epoch.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    assert!(cancel.is_cancelled(), "a later sign-out epoch retires the read");
}

#[test]
fn fixture_albums_skip_oversized_records_and_continue_after_the_input_budget() -> anyhow::Result<()> {
    let world = World::new()?;
    let record = usize::try_from(ente_store::MAX_RECORD_BYTES)?;
    let row = |id: i64, len: usize| {
        let head =
            format!(r#"{{"id":{id},"owner":{{"id":7}},"encryptedKey":"AA==","type":"album","updationTime":1,"pad":""#);
        let remote = format!("{head}{}\"}}", "x".repeat(len - head.len() - 2));
        assert_eq!(remote.len(), len);
        let collection = ente_store::Collection {
            id,
            name: format!("A{id}"),
            kind: "album".into(),
            visibility: "visible".into(),
            remote_json: remote,
        };
        (id, Some(collection))
    };
    let mut rows = vec![row(1, record + 1)];
    rows.extend((2..=6).map(|id| row(id, record)));
    lock(&world.store).apply_collections(&rows, &[], 1)?;
    let client = world.client(7);
    let page = |offset| {
        let query = Query::Albums {
            section: AlbumSection::Normal,
            limit: 16,
            offset,
        };
        let Ok(QueryAnswer::Albums(list)) = run_query(&world, &client, query) else {
            panic!("wrong answer");
        };
        (
            list.albums.iter().map(|album| album.id).collect::<Vec<_>>(),
            list.next_offset,
        )
    };
    // The oversized record is consumed unlisted; the store stops at its input budget.
    assert_eq!(page(0), (vec![2, 3, 4], Some(4)));
    assert_eq!(page(4), (vec![5, 6], None));
    Ok(())
}

#[test]
fn fixture_normal_album_cover_and_count_never_use_a_hidden_album_photo() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", Some(json!({"coverID": 10})))?;
    world.collection(2, 7, "Secret", "album", "hidden", None)?;
    world.file(10, 1, 7, "visible", metadata("secret.jpg", 0, 9), None, None)?;
    world.file(10, 2, 7, "visible", metadata("secret.jpg", 0, 9), None, None)?;
    world.file(11, 1, 7, "visible", metadata("trip.jpg", 0, 1), None, None)?;
    let client = world.client(7);
    let query = Query::Albums {
        section: AlbumSection::Normal,
        limit: 16,
        offset: 0,
    };
    let Ok(QueryAnswer::Albums(list)) = run_query(&world, &client, query) else {
        panic!("wrong answer");
    };
    let trip = &list.albums[0];
    assert_eq!((trip.id, trip.file_count, trip.cover), (1, 1, Some(11)));
    Ok(())
}
