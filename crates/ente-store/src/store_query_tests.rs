//! Fixture tests for the replica album/archive/hidden reads. Synthetic rows, not a service.
use super::*;

fn collection(id: i64, name: &str, kind: &str, visibility: &str) -> Collection {
    Collection {
        id,
        name: name.into(),
        kind: kind.into(),
        visibility: visibility.into(),
        remote_json: "{}".into(),
    }
}

fn change_with(id: i64, visibility: &str, creation_time: i64) -> FileChange {
    FileChange {
        id,
        file: Some(File {
            id,
            title: "Photo".into(),
            creation_time,
            kind: "image".into(),
            width: Some(720),
            height: None,
            visibility: visibility.into(),
        }),
        remote_json: "{}".into(),
    }
}

fn titled(id: i64, title: &str, creation_time: i64) -> FileChange {
    let mut change = change_with(id, "visible", creation_time);
    change.file.as_mut().unwrap().title = title.into();
    change
}

fn ids(files: &[File]) -> Vec<i64> {
    files.iter().map(|file| file.id).collect()
}

fn album_ids(db: &Store, section: &str) -> Vec<i64> {
    db.albums(section, 16, 0).unwrap().iter().map(|c| c.id).collect()
}

#[test]
fn fixture_albums_sections_and_offset_paging() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Holiday", "album", "visible"))),
            (2, Some(collection(2, "Favourites", "favorites", "visible"))),
            (3, Some(collection(3, "Secret", "album", "hidden"))),
            (4, Some(collection(4, "Hidden", "defaultHidden", "hidden"))),
            (5, Some(collection(5, "Old", "album", "archived"))),
        ],
        &[],
        1,
    )?;
    assert_eq!(album_ids(&db, "visible"), [1, 2], "hidden/archived sections stay out");
    assert_eq!(
        album_ids(&db, "hidden"),
        [3, 4],
        "user-hidden and default-hidden albums"
    );
    assert_eq!(album_ids(&db, "archived"), [5]);
    assert_eq!(
        db.albums("visible", 1, 1)?.iter().map(|c| c.id).collect::<Vec<_>>(),
        [2]
    );
    assert!(db.albums("visible", 1, 2)?.is_empty());
    Ok(())
}

#[test]
fn review_probe_user_hidden_album_is_not_in_albums() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(7, Some(collection(7, "Secret", "album", "hidden")))], &[], 1)?;
    db.apply_files(7, &[change_with(70, "visible", 1)], &[], 2)?;
    let ids = album_ids(&db, "visible");
    assert!(!ids.contains(&7), "user-hidden album leaked into Albums: {ids:?}");
    Ok(())
}

#[test]
fn review_probe_archived_file_stays_in_its_album() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "visible")))], &[], 1)?;
    db.apply_files(1, &[change_with(10, "archived", 1)], &[], 2)?;
    assert_eq!(
        ids(&db.album_timeline(1, false, false, 10, 0)?),
        [10],
        "official album view shows archived files"
    );
    Ok(())
}

#[test]
fn fixture_hidden_members_leave_normal_album_views_and_counts() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Hidden", "defaultHidden", "hidden"))),
            (3, Some(collection(3, "User hidden", "album", "hidden"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[change_with(10, "visible", 300), change_with(11, "visible", 100)],
        &[],
        2,
    )?;
    db.apply_files(2, &[change_with(10, "visible", 1)], &[], 3)?;
    db.apply_files(3, &[change_with(11, "visible", 1)], &[], 4)?;
    let stats = db.album_stats(1, None)?;
    assert_eq!(
        (stats.file_count, stats.newest, stats.oldest),
        (0, None, None),
        "all members are hidden"
    );
    assert!(db.album_timeline(1, false, false, 10, 0)?.is_empty());
    assert!(!db.album_contains(1, 10)?);
    assert_eq!(
        ids(&db.album_timeline(2, false, false, 10, 0)?),
        [10],
        "hidden album view keeps its member"
    );
    Ok(())
}

#[test]
fn fixture_album_stats_include_archived_and_exclude_hidden_members() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Hidden", "defaultHidden", "hidden"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[
            change_with(10, "visible", 100),
            change_with(12, "archived", 500),
            change_with(13, "visible", 200),
        ],
        &[],
        2,
    )?;
    db.apply_files(2, &[change_with(12, "visible", 1)], &[], 3)?;
    let stats = db.album_stats(1, None)?;
    assert_eq!((stats.file_count, stats.newest, stats.oldest), (2, Some(13), Some(10)));
    assert_eq!(ids(&db.album_timeline(1, false, false, 10, 0)?), [13, 10]);
    let with_cover = db.album_stats(1, Some(10))?;
    assert!(with_cover.contains_cover, "stats and cover membership share one state");
    assert!(
        !db.album_stats(1, Some(12))?.contains_cover,
        "a hidden member is not a cover"
    );
    Ok(())
}

#[test]
fn fixture_archive_excludes_any_hidden_collection_member() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "User hidden", "album", "hidden"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[change_with(10, "archived", 100), change_with(11, "archived", 200)],
        &[],
        2,
    )?;
    db.apply_files(2, &[change_with(11, "archived", 1)], &[], 3)?;
    assert_eq!(
        ids(&db.archive(10, 0)?),
        [10],
        "a hidden collection member is not archiveable"
    );
    Ok(())
}

#[test]
fn fixture_albums_of_returns_only_non_hidden_memberships() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Old", "album", "archived"))),
            (3, Some(collection(3, "Secret", "album", "hidden"))),
            (4, Some(collection(4, "Hidden", "defaultHidden", "hidden"))),
        ],
        &[],
        1,
    )?;
    for collection_id in [1, 2, 3, 4] {
        db.apply_files(collection_id, &[change_with(10, "visible", 1)], &[], 2)?;
    }
    assert_eq!(db.albums_of(10)?, [1, 2], "hidden memberships are not exposed");
    Ok(())
}

#[test]
fn fixture_album_timeline_file_name_and_ascending_order() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "visible")))], &[], 1)?;
    db.apply_files(
        1,
        &[
            titled(10, "Zebra", 300),
            titled(11, "apple", 100),
            titled(12, "Mango", 200),
        ],
        &[],
        2,
    )?;
    assert_eq!(
        ids(&db.album_timeline(1, false, false, 10, 0)?),
        [10, 12, 11],
        "newest date first"
    );
    assert_eq!(
        ids(&db.album_timeline(1, false, true, 10, 0)?),
        [11, 12, 10],
        "oldest date first"
    );
    assert_eq!(
        ids(&db.album_timeline(1, true, true, 10, 0)?),
        [11, 12, 10],
        "file name ascending, case-insensitive"
    );
    assert_eq!(
        ids(&db.album_timeline(1, true, false, 10, 0)?),
        [10, 12, 11],
        "file name descending"
    );
    Ok(())
}

#[test]
fn fixture_pseudo_stats_cover_all_archive_and_hidden() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Hidden", "defaultHidden", "hidden"))),
            (3, Some(collection(3, "Old", "album", "archived"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[change_with(10, "visible", 100), change_with(11, "archived", 200)],
        &[],
        2,
    )?;
    db.apply_files(2, &[change_with(12, "visible", 300)], &[], 2)?;
    db.apply_files(3, &[change_with(13, "visible", 400)], &[], 2)?;
    // A legacy own-hidden file in a visible album belongs to Hidden, never All.
    db.apply_files(1, &[change_with(14, "hidden", 500)], &[], 3)?;
    let stats = db.pseudo_stats()?;
    assert_eq!((stats.all_count, stats.all_latest), (1, Some(10)));
    assert_eq!((stats.archive_count, stats.archive_latest), (1, Some(11)));
    assert_eq!((stats.hidden_count, stats.hidden_latest), (2, Some(14)));
    Ok(())
}

#[test]
fn fixture_skipped_collection_hides_its_files_from_every_list() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "visible")))], &[], 1)?;
    db.apply_files(1, &[change_with(10, "visible", 1)], &[], 2)?;
    db.apply_collections(&[], &[1], 3)?;
    assert!(db.album_timeline(1, false, false, 10, 0)?.is_empty());
    assert!(db.archive(10, 0)?.is_empty());
    assert_eq!(db.pseudo_stats()?.all_count, 0);
    Ok(())
}
