use super::fixtures::*;
use super::*;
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
    world.file(20, 2, 7, "visible", metadata("Zebra", 0, 100), None, None)?;
    world.file(21, 2, 7, "visible", metadata("apple", 0, 300), None, None)?;
    world.file(22, 2, 7, "visible", metadata("Mango", 0, 200), None, None)?;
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
    assert_eq!(
        first.items.iter().map(|item| item.id).collect::<Vec<_>>(),
        [1, 2, 3],
        "deleteBy tie broken by creation desc, then modification desc"
    );
    assert_eq!(first.total, 5, "keyed rows include the corrupt one");
    assert_eq!(first.next_offset, Some(4));
    let QueryAnswer::Trash(second) = run_query(&world, &client, Query::Trash { limit: 3, offset: 4 }).expect("trash")
    else {
        panic!("wrong answer");
    };
    assert_eq!(second.items.iter().map(|item| item.id).collect::<Vec<_>>(), [4]);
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
    assert!(list.items[0].title.len() <= MAX_TEXT_BYTES, "trash title is not capped");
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
    let mut text = "é".repeat(1000);
    cap_text(&mut text, MAX_TEXT_BYTES);
    assert!(text.len() <= MAX_TEXT_BYTES && text.is_char_boundary(text.len()));
    let files = (0..2000)
        .map(|id| ente_store::File {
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
    assert!(!capped.is_empty());
}
