//! Fixture tests for the replica album/archive/hidden reads. Synthetic rows, not a service.
use super::*;

pub(super) fn collection(id: i64, name: &str, kind: &str, visibility: &str) -> Collection {
    Collection {
        id,
        name: name.into(),
        kind: kind.into(),
        visibility: visibility.into(),
        remote_json: "{}".into(),
    }
}

pub(super) fn change_with(id: i64, visibility: &str, creation_time: i64) -> FileChange {
    FileChange {
        id,
        file: Some(File {
            owner_id: 0,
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

pub(super) fn titled(id: i64, title: &str, creation_time: i64) -> FileChange {
    let mut change = change_with(id, "visible", creation_time);
    change.file.as_mut().unwrap().title = title.into();
    change
}

pub(super) fn ids(files: &[File]) -> Vec<i64> {
    files.iter().map(|file| file.id).collect()
}

fn album_ids(db: &Store, section: &str) -> Vec<i64> {
    db.albums(section, 16, 0).unwrap().0.iter().map(|c| c.id).collect()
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
        db.albums("visible", 1, 1)?.0.iter().map(|c| c.id).collect::<Vec<_>>(),
        [2]
    );
    assert!(db.albums("visible", 1, 2)?.0.is_empty());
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
    let stats = db.album_stats(1, None, false)?;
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
    let stats = db.album_stats(1, None, false)?;
    assert_eq!((stats.file_count, stats.newest, stats.oldest), (2, Some(13), Some(10)));
    assert_eq!(ids(&db.album_timeline(1, false, false, 10, 0)?), [13, 10]);
    let with_cover = db.album_stats(1, Some(10), false)?;
    assert!(with_cover.contains_cover, "stats and cover membership share one state");
    assert!(
        !db.album_stats(1, Some(12), false)?.contains_cover,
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

/// Viewer fetch/publish eligibility follows the searchable rule: an archived
/// file in a normal album is viewable (search returns it) but not timeline-
/// visible; hidden files and hidden-collection members are neither.
#[test]
fn fixture_is_viewable_includes_archived_but_not_hidden() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Secret", "album", "hidden"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(1, &[change_with(10, "archived", 1)], &[], 2)?;
    db.apply_files(1, &[change_with(11, "visible", 1)], &[], 3)?;
    db.apply_files(1, &[change_with(12, "hidden", 1)], &[], 4)?;
    db.apply_files(2, &[change_with(13, "visible", 1)], &[], 5)?;
    assert!(db.is_viewable(10)?, "archived file in a visible album is viewable");
    assert!(!db.is_visible(10)?, "archived file stays off the timeline");
    assert!(db.is_viewable(11)? && db.is_visible(11)?, "visible file is both");
    assert!(!db.is_viewable(12)?, "hidden file is never viewable");
    assert!(!db.is_viewable(13)?, "hidden-collection member is never viewable");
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
    // Dates are chosen so neither file-name order equals either date order.
    db.apply_files(
        1,
        &[
            titled(10, "Zebra", 100),
            titled(11, "apple", 200),
            titled(12, "Mango", 300),
        ],
        &[],
        2,
    )?;
    assert_eq!(
        ids(&db.album_timeline(1, false, false, 10, 0)?),
        [12, 11, 10],
        "newest date first"
    );
    assert_eq!(
        ids(&db.album_timeline(1, false, true, 10, 0)?),
        [10, 11, 12],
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
fn fixture_album_timeline_file_name_order_is_numeric_like_electron() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "visible")))], &[], 1)?;
    db.apply_files(
        1,
        &[
            titled(20, "IMG_10.jpg", 1),
            titled(22, "IMG_2.JPG", 1),
            titled(21, "img_2.jpg", 1),
        ],
        &[],
        2,
    )?;
    // collection-sort.ts:9-27: numeric, base sensitivity, ascending id breaks ties both ways.
    assert_eq!(ids(&db.album_timeline(1, true, true, 10, 0)?), [21, 22, 20]);
    assert_eq!(ids(&db.album_timeline(1, true, false, 10, 0)?), [20, 21, 22]);
    assert_eq!(ids(&db.album_timeline(1, true, true, 1, 0)?), [21], "the first page");
    Ok(())
}

#[test]
fn fixture_pagination_values_do_not_wrap() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "archived")))], &[], 1)?;
    db.apply_files(
        1,
        &[change_with(10, "archived", 1), change_with(11, "archived", 2)],
        &[],
        2,
    )?;
    assert!(
        db.archive(1, usize::MAX)?.is_empty(),
        "an offset past i64 is past the end"
    );
    assert!(db.album_timeline(1, false, false, 1, usize::MAX)?.is_empty());
    assert!(db.albums("archived", 1, usize::MAX)?.0.is_empty());
    assert_eq!(
        ids(&db.archive(usize::MAX, 0)?),
        [11, 10],
        "a huge limit means every row"
    );
    Ok(())
}

#[test]
fn fixture_album_reads_are_bounded_in_input_bytes() -> Result<()> {
    let mut db = Store::memory()?;
    let big = |id: i64, len: usize| {
        let mut c = collection(id, &"n".repeat(4096), "album", "visible");
        c.remote_json = "x".repeat(len);
        (id, Some(c))
    };
    let record = usize::try_from(MAX_RECORD_BYTES).unwrap();
    let mut changes = vec![big(1, record + 1)];
    changes.extend((2..=9).map(|id| big(id, record)));
    db.apply_collections(&changes, &[], 1)?;
    let (rows, cut) = db.albums("visible", 16, 0)?;
    assert!(cut, "rows were left unread");
    assert!(rows.iter().all(|c| c.name.len() <= 2048), "names are cut in SQL");
    assert_eq!(rows[0].remote_json, "", "an oversized envelope is not copied out");
    let read: usize = rows
        .iter()
        .map(|c| c.name.len() + c.kind.len() + c.remote_json.len())
        .sum();
    assert!(read <= MAX_READ_BYTES, "read {read} bytes");
    assert_eq!(
        rows.len(),
        4,
        "the oversized row plus three full records fit the budget"
    );
    Ok(())
}

#[test]
fn fixture_album_stats_follow_the_listed_section_not_a_later_hide() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Secret", "album", "hidden"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[change_with(10, "visible", 9), change_with(11, "visible", 1)],
        &[],
        2,
    )?;
    db.apply_files(2, &[change_with(10, "visible", 9)], &[], 2)?;
    // Sync hides album 1 after a Normal page listed it.
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "hidden")))], &[], 3)?;
    let normal = db.album_stats(1, Some(10), false)?;
    assert!(
        !normal.contains_cover,
        "a Normal cover never reveals a hidden-album photo"
    );
    // The album is itself hidden now, so a stale Normal row fails closed with no members.
    assert_eq!((normal.file_count, normal.newest, normal.oldest), (0, None, None));
    let hidden = db.album_stats(1, Some(10), true)?;
    assert!(hidden.contains_cover);
    assert_eq!(hidden.file_count, 2);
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
