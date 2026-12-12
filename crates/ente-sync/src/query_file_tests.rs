use super::fixtures::*;
use super::*;
use ente_store::SearchSuggestion;
use serde_json::json;

fn titles(files: &[ente_store::File]) -> Vec<&str> {
    files.iter().map(|file| file.title.as_str()).collect()
}

#[test]
fn fixture_album_files_honour_asc_and_file_name() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Date", "album", "visible", None)?;
    world.file(10, 1, 7, "visible", metadata("Zebra", 0, 300), None, None)?;
    world.file(11, 1, 7, "visible", metadata("apple", 0, 100), None, None)?;
    world.file(12, 1, 7, "visible", metadata("Mango", 0, 200), None, None)?;
    world.collection(
        2,
        7,
        "Names",
        "album",
        "visible",
        Some(json!({"asc": true, "sortBy": "fileName"})),
    )?;
    world.file(20, 2, 7, "visible", metadata("Zebra", 0, 200), None, None)?;
    world.file(21, 2, 7, "visible", metadata("apple", 0, 100), None, None)?;
    world.file(22, 2, 7, "visible", metadata("Mango", 0, 300), None, None)?;
    let client = world.client(7);
    let files = |collection| match run_query(
        &world,
        &client,
        Query::AlbumFiles {
            collection,
            limit: 10,
            offset: 0,
        },
    )
    .expect("album files")
    {
        QueryAnswer::Files(files) => files,
        other => panic!("wrong answer: {other:?}"),
    };
    assert_eq!(titles(&files(1)), ["Zebra", "Mango", "apple"], "newest date first");
    assert_eq!(titles(&files(2)), ["apple", "Mango", "Zebra"], "file name ascending");
    Ok(())
}

#[test]
fn fixture_album_view_keeps_archived_and_drops_hidden_members() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    world.file(10, 1, 7, "visible", metadata("one.jpg", 0, 100), None, None)?;
    world.file(11, 1, 7, "archived", metadata("two.jpg", 0, 200), None, None)?;
    world.collection(2, 7, "Hidden", "defaultHidden", "hidden", None)?;
    world.file(12, 2, 7, "visible", metadata("three.jpg", 0, 300), None, None)?;
    world.file(12, 1, 7, "visible", metadata("three.jpg", 0, 300), None, None)?;
    let client = world.client(7);
    let QueryAnswer::Albums(albums) = run_query(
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
    let trip = albums.albums.iter().find(|album| album.id == 1).expect("trip");
    assert_eq!(
        (trip.file_count, trip.latest_file),
        (2, Some(11)),
        "archived stays, hidden leaves"
    );
    let QueryAnswer::Files(files) = run_query(
        &world,
        &client,
        Query::AlbumFiles {
            collection: 1,
            limit: 10,
            offset: 0,
        },
    )
    .expect("album files") else {
        panic!("wrong answer");
    };
    assert_eq!(files.iter().map(|file| file.id).collect::<Vec<_>>(), [11, 10]);
    Ok(())
}

#[test]
fn fixture_archive_and_hidden_timelines() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    world.file(1, 1, 7, "archived", metadata("archive.jpg", 0, 100), None, None)?;
    world.file(2, 1, 7, "hidden", metadata("legacy hidden.jpg", 0, 200), None, None)?;
    world.collection(2, 7, "User hidden", "album", "hidden", None)?;
    world.file(3, 2, 7, "visible", metadata("user hidden.jpg", 0, 300), None, None)?;
    world.file(4, 2, 7, "archived", metadata("hidden archive.jpg", 0, 400), None, None)?;
    world.file(4, 1, 7, "archived", metadata("hidden archive.jpg", 0, 400), None, None)?;
    let client = world.client(7);
    let ids = |query| match run_query(&world, &client, query).expect("query") {
        QueryAnswer::Files(files) => files.into_iter().map(|file| file.id).collect::<Vec<_>>(),
        other => panic!("wrong answer: {other:?}"),
    };
    assert_eq!(ids(Query::Archive { limit: 10, offset: 0 }), [1]);
    assert_eq!(ids(Query::Hidden { limit: 10, offset: 0 }), [2]);
    assert_eq!(
        ids(Query::AlbumFiles {
            collection: 2,
            limit: 10,
            offset: 0
        }),
        [4, 3],
        "a user-hidden album keeps its own view"
    );
    Ok(())
}

#[test]
fn fixture_trash_orders_skips_unreadable_and_pages() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    world.file(
        1,
        1,
        7,
        "visible",
        json!({"title": "a", "fileType": 0, "creationTime": 200, "modificationTime": 100}),
        None,
        None,
    )?;
    world.file(
        2,
        1,
        7,
        "visible",
        json!({"title": "b", "fileType": 0, "creationTime": 100, "modificationTime": 300}),
        None,
        None,
    )?;
    world.file(
        3,
        1,
        7,
        "visible",
        json!({"title": "c", "fileType": 0, "creationTime": 100, "modificationTime": 100}),
        None,
        None,
    )?;
    world.file(
        4,
        1,
        7,
        "visible",
        json!({"title": "d", "fileType": 0, "creationTime": 400, "modificationTime": 400}),
        None,
        None,
    )?;
    world.trash(1, 1, 500)?;
    world.trash(2, 1, 500)?;
    world.trash(3, 1, 500)?;
    world.trash(4, 1, 400)?;
    // A keyed but corrupt row sorts high; the page must skip it and keep filling.
    let cursor = world.tick();
    lock(&world.store).apply_trash(
        &[ente_store::TrashChange {
            id: 9,
            collection_id: 1,
            removed: false,
            remote_json: r#"{"deleteBy":900}"#.into(),
            file_json: Some("{".into()),
            collection_json: Some(r#"{"id":1}"#.into()),
        }],
        cursor,
    )?;
    let client = world.client(7);
    let QueryAnswer::Trash(first) = run_query(&world, &client, Query::Trash { limit: 3, offset: 0 }).expect("trash")
    else {
        panic!("wrong answer");
    };
    // Creation times (200, 100, 100) would order the tie 1, 2, 3; the engine keeps the
    // store's page order (file id desc) so one page and its split pages agree.
    assert_eq!(first.items.iter().map(|item| item.id).collect::<Vec<_>>(), [3, 2, 1]);
    let split: Vec<i64> = (1..=3)
        .flat_map(|offset| {
            let Ok(QueryAnswer::Trash(page)) = run_query(&world, &client, Query::Trash { limit: 1, offset }) else {
                panic!("wrong answer");
            };
            page.items.into_iter().map(|item| item.id)
        })
        .collect();
    assert_eq!(split, [3, 2, 1], "split pages deliver the same order");
    assert_eq!(first.total, 5, "keyed rows include the corrupt one");
    assert_eq!(first.next_offset, Some(4));
    let QueryAnswer::Trash(second) = run_query(&world, &client, Query::Trash { limit: 3, offset: 4 }).expect("trash")
    else {
        panic!("wrong answer");
    };
    assert_eq!(second.items.iter().map(|item| item.id).collect::<Vec<_>>(), [4]);
    assert_eq!(second.next_offset, None);
    let QueryAnswer::Trash(zero) =
        run_query(&world, &client, Query::Trash { limit: 0, offset: 0 }).expect("empty page")
    else {
        panic!("wrong answer");
    };
    assert!(
        zero.items.is_empty() && zero.next_offset.is_none(),
        "zero-limit page cannot loop"
    );
    Ok(())
}

#[test]
fn fixture_trash_scan_is_bounded_and_continues() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    world.file(100, 1, 7, "visible", metadata("readable.jpg", 0, 1), None, None)?;
    world.trash(100, 1, 500)?;
    let mut changes = Vec::new();
    for index in 0..30 {
        changes.push(ente_store::TrashChange {
            id: 200 + index,
            collection_id: 1,
            removed: false,
            remote_json: format!(r#"{{"deleteBy":{}}}"#, 900 + index),
            file_json: Some("{".into()),
            collection_json: Some(r#"{"id":1}"#.into()),
        });
    }
    let cursor = world.tick();
    lock(&world.store).apply_trash(&changes, cursor)?;
    let client = world.client(7);
    let first = run_query(&world, &client, Query::Trash { limit: 5, offset: 0 }).expect("first page");
    let QueryAnswer::Trash(first) = first else {
        panic!("wrong answer");
    };
    assert!(first.items.is_empty(), "the bounded scan hits only unreadable rows");
    assert_eq!(first.total, 31);
    assert_eq!(first.next_offset, Some(20), "the unconsumed offset continues");
    let QueryAnswer::Trash(second) =
        run_query(&world, &client, Query::Trash { limit: 5, offset: 20 }).expect("second page")
    else {
        panic!("wrong answer");
    };
    assert_eq!(second.items.iter().map(|item| item.id).collect::<Vec<_>>(), [100]);
    assert_eq!(second.next_offset, None);
    Ok(())
}

#[test]
fn fixture_trash_long_title_is_capped() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    let title = "x".repeat(10_000);
    world.file(1, 1, 7, "visible", metadata(&title, 0, 1), None, None)?;
    world.trash(1, 1, 10)?;
    let client = world.client(7);
    let QueryAnswer::Trash(list) = run_query(&world, &client, Query::Trash { limit: 10, offset: 0 }).expect("trash")
    else {
        panic!("wrong answer");
    };
    assert!(
        list.items[0].title.len() <= MAX_TEXT_BYTES && list.items[0].title.capacity() <= MAX_TEXT_BYTES,
        "trash title is not allocation-capped"
    );
    Ok(())
}

#[test]
fn fixture_file_details_lenient_metadata_and_normal_albums() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    world.collection(2, 7, "Hidden", "defaultHidden", "hidden", None)?;
    world.file(
        33,
        1,
        7,
        "visible",
        json!({
            "title": "IMG.jpg",
            "fileType": 0,
            "creationTime": 1000,
            "modificationTime": 2000,
            "latitude": 1.5,
            "longitude": 2.5,
            "duration": 42,
        }),
        Some(json!({
            "editedName": 5,
            "cameraMake": 5,
            "cameraModel": {"x": 1},
            "w": "wide",
            "caption": {"x": 1},
        })),
        Some(12_345),
    )?;
    world.file(34, 2, 7, "visible", metadata("hidden member.jpg", 0, 10), None, None)?;
    world.file(34, 1, 7, "visible", metadata("hidden member.jpg", 0, 10), None, None)?;
    let client = world.client(7);
    let QueryAnswer::FileDetails(details) =
        run_query(&world, &client, Query::FileDetails { file: 33 }).expect("details")
    else {
        panic!("wrong answer");
    };
    assert_eq!(details.title, "IMG.jpg");
    assert_eq!(details.camera_make, None);
    assert_eq!(details.camera_model, None);
    assert_eq!((details.width, details.height), (None, None));
    assert_eq!(details.caption, None);
    assert_eq!(details.creation_time, Some(1000));
    assert_eq!(details.duration_seconds, Some(42));
    assert_eq!(details.size_bytes, Some(12_345));
    assert_eq!(details.albums, [1]);
    let QueryAnswer::FileDetails(hidden) =
        run_query(&world, &client, Query::FileDetails { file: 34 }).expect("hidden details")
    else {
        panic!("wrong answer");
    };
    assert_eq!(hidden.albums, [1], "hidden membership not leaked");
    // A skipped file is rejected, even though its old envelope still decrypts.
    let cursor = world.tick();
    lock(&world.store).apply_files(1, &[], &[34], cursor)?;
    assert_eq!(
        run_query(&world, &client, Query::FileDetails { file: 34 }),
        Err(QueryFailure::NotInReplica)
    );
    Ok(())
}

#[test]
fn fixture_details_survive_trash_with_empty_albums() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    world.file(33, 1, 7, "visible", metadata("beach.jpg", 0, 100), None, None)?;
    world.trash(33, 1, 999)?;
    let client = world.client(7);
    let QueryAnswer::FileDetails(details) =
        run_query(&world, &client, Query::FileDetails { file: 33 }).expect("trashed details")
    else {
        panic!("wrong answer");
    };
    assert_eq!(
        (details.title.as_str(), details.albums.as_slice()),
        ("beach.jpg", &[][..])
    );
    Ok(())
}

#[test]
fn fixture_page_and_text_caps_hold() {
    let mut text = format!("a{}", "é".repeat(1000));
    cap_text(&mut text, MAX_TEXT_BYTES);
    assert_eq!(
        text,
        format!("a{}", "é".repeat(255)),
        "the cut lands on the UTF-8 boundary"
    );
    assert_eq!(text.len(), 511);
    assert!(text.capacity() <= MAX_TEXT_BYTES);
    let files = (0..2000)
        .map(|id| ente_store::File {
            owner_id: 0,
            id,
            title: "x".repeat(10_000),
            creation_time: id,
            kind: "image".into(),
            width: None,
            height: None,
            visibility: "visible".into(),
        })
        .collect();
    let capped = cap_files(files);
    assert!(capped.len() < 2000, "page is not byte-capped");
    assert!(capped.iter().all(|file| file.title.len() <= MAX_TEXT_BYTES));
    assert!(capped.iter().all(|file| file.title.capacity() <= MAX_TEXT_BYTES));
    let bytes: usize = capped
        .iter()
        .map(|file| std::mem::size_of::<ente_store::File>() + file.title.len())
        .sum();
    assert!(bytes <= MAX_PAGE_BYTES, "returned page exceeds the byte budget");
    let next = std::mem::size_of::<ente_store::File>() + MAX_TEXT_BYTES;
    assert!(bytes + next > MAX_PAGE_BYTES, "an arbitrary short page would pass");
    assert!(!capped.is_empty());
}

#[test]
fn search_pages_get_the_same_byte_cap() {
    let long_file = |id: i64| ente_store::File {
        owner_id: 0,
        id,
        title: "x".repeat(10_000),
        creation_time: id,
        kind: "image".into(),
        width: None,
        height: None,
        visibility: "visible".into(),
    };
    let files: Vec<_> = (0..2000).map(long_file).collect();
    let page = cap_search_page(
        SearchResults {
            files,
            total: 5000,
            next_offset: Some(2000),
        },
        0,
    );
    assert!(page.files.len() < 2000, "search page is not byte-capped");
    assert_eq!(
        page.next_offset,
        Some(page.files.len()),
        "a cut page resumes where the kept prefix ends, skipping nothing"
    );
    let bytes: usize = page
        .files
        .iter()
        .map(|file| std::mem::size_of::<ente_store::File>() + file.title.len())
        .sum();
    assert!(bytes <= MAX_PAGE_BYTES, "returned search page exceeds the byte budget");
    let short = |id: i64| ente_store::File {
        title: "a.jpg".into(),
        id,
        ..long_file(id)
    };
    let page = cap_search_page(
        SearchResults {
            files: vec![short(1)],
            total: 1,
            next_offset: None,
        },
        0,
    );
    assert_eq!(page.next_offset, None, "an uncapped last page keeps the store offset");
    let capped = cap_suggestions(SearchSuggestions {
        suggestions: vec![SearchSuggestion {
            matches: SearchMatch::Text("x".into()),
            label: "x".into(),
            count: 1,
            previews: vec![long_file(1)],
        }],
        truncated: false,
    });
    assert_eq!(
        capped.suggestions[0].previews[0].title.len(),
        MAX_TEXT_BYTES,
        "preview titles carry the same text cap"
    );
}
