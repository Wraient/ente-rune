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

fn titled(id: i64, title: &str, creation_time: i64) -> FileChange {
    let mut change = change_with(id, "visible", creation_time);
    change.file.as_mut().unwrap().title = title.into();
    change
}

fn ids(files: &[File]) -> Vec<i64> {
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

/// 2024-03-15T12:00:00Z and 2023-01-15T12:00:00Z in epoch microseconds. Midday UTC
/// keeps the same local month and year in every time zone, so month/year pins are
/// timezone-independent without consulting the system zone in the test.
const MAR_2024_NOON: i64 = 1_710_504_000_000_000;
const JAN_2023_NOON: i64 = 1_673_784_000_000_000;

fn text_ids(db: &Store, text: &str) -> Result<Vec<i64>> {
    Ok(ids(&db.search_files(&SearchMatch::Text(text.into()), 16, 0)?.files))
}

#[test]
fn fixture_search_text_matches_at_start_or_boundary_over_title_and_caption() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "visible")))], &[], 1)?;
    db.apply_files(
        1,
        &[
            titled(10, "IMG_2024.jpg", 300),
            titled(11, "photo2024", 200),
            titled(12, "My Holiday Photo", 100),
            titled(42, "zzz", 50),
        ],
        &[],
        2,
    )?;
    db.set_captions(&[(12, Some("sunset at the beach".into()))], None, false)?;
    // After `_`, `.` boundaries and at the start; never mid-word.
    assert_eq!(text_ids(&db, "2024")?, [10]);
    assert_eq!(text_ids(&db, "jpg")?, [10]);
    assert_eq!(text_ids(&db, "photo")?, [11, 12], "start and space boundary");
    assert_eq!(text_ids(&db, "PHO")?, [11, 12], "case-insensitive");
    assert!(text_ids(&db, "graphy")?.is_empty(), "mid-word never matches");
    assert!(text_ids(&db, "oliday")?.is_empty());
    assert_eq!(
        text_ids(&db, "IMG_2024")?,
        [10],
        "an underscore in the query is literal"
    );
    // Captions match with the same rule.
    assert_eq!(text_ids(&db, "beach")?, [12]);
    assert_eq!(text_ids(&db, "sunset")?, [12]);
    assert_eq!(text_ids(&db, "sun")?, [12], "a prefix at the caption start matches");
    assert!(text_ids(&db, "each")?.is_empty());
    // An exact numeric query also matches the file id (`worker.ts:164-167`).
    assert_eq!(text_ids(&db, "42")?, [42]);
    assert!(text_ids(&db, "4")?.is_empty(), "a numeric prefix is not an id match");
    assert!(text_ids(&db, "42x")?.is_empty());
    assert!(text_ids(&db, "  ")?.is_empty(), "an empty query matches nothing");
    Ok(())
}

#[test]
fn fixture_search_suggestions_drop_empty_rows_and_keep_official_order() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Video edits", "album", "visible")))], &[], 1)?;
    let mut videos = Vec::new();
    for (id, created) in [(20, 400), (21, 300), (22, 200), (23, 100)] {
        let mut change = titled(id, &format!("Video clip {id}"), created);
        change.file.as_mut().unwrap().kind = "video".into();
        videos.push(change);
    }
    db.apply_files(1, &videos, &[], 2)?;
    db.apply_files(1, &[titled(24, "Mountain", 500)], &[], 3)?;
    let found = db.search_suggestions("video", &[])?;
    assert!(!found.truncated);
    let kinds: Vec<&SearchMatch> = found.suggestions.iter().map(|s| &s.matches).collect();
    assert_eq!(
        kinds,
        [
            &SearchMatch::Kind(FileType::Video),
            &SearchMatch::Album {
                id: 1,
                name: "Video edits".into()
            },
            &SearchMatch::Text("video".into()),
        ],
        "file type, then album, then text (worker.ts:123-136)"
    );
    let kind = &found.suggestions[0];
    assert_eq!((kind.label.as_str(), kind.count), ("Video", 4));
    assert_eq!(ids(&kind.previews), [20, 21, 22], "the first three newest are previews");
    assert_eq!(found.suggestions[1].count, 5, "the album also holds the Mountain image");
    assert_eq!(found.suggestions[2].count, 4);
    // No live photos exist, so the Live photo row its label matches is dropped.
    let found = db.search_suggestions("live", &[])?;
    assert!(
        found.suggestions.is_empty(),
        "empty rows are dropped, got {:?}",
        found.suggestions
    );
    Ok(())
}

#[test]
fn fixture_search_excludes_hidden_trash_skipped_and_own_hidden_files() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Hidden", "defaultHidden", "hidden"))),
            (3, Some(collection(3, "Secret", "album", "hidden"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[
            titled(30, "shared secret falls", 600),
            titled(31, "only hidden falls", 500),
            titled(32, "trashed falls", 400),
            titled(33, "skipped falls", 300),
            titled(34, "own hidden falls", 200),
            titled(35, "archived falls", 100),
        ],
        &[],
        2,
    )?;
    // 35 is archived (its own visibility), which search keeps.
    let mut archived = change_with(35, "archived", 100);
    archived.file.as_mut().unwrap().title = "archived falls".into();
    db.apply_files(1, &[archived], &[], 3)?;
    let mut own_hidden = change_with(34, "hidden", 200);
    own_hidden.file.as_mut().unwrap().title = "own hidden falls".into();
    db.apply_files(1, &[own_hidden], &[], 4)?;
    db.apply_files(
        2,
        &[
            titled(30, "shared secret falls", 600),
            titled(31, "only hidden falls", 500),
        ],
        &[],
        5,
    )?;
    db.apply_files(3, &[titled(31, "only hidden falls", 500)], &[], 6)?;
    db.apply_files(1, &[], &[33], 7)?;
    db.apply_trash(
        &[TrashChange {
            id: 32,
            collection_id: 1,
            removed: false,
            remote_json: "{}".into(),
            file_json: Some("{}".into()),
            collection_json: Some("{}".into()),
        }],
        8,
    )?;
    for (title, expected) in [
        ("shared", Vec::new()),
        ("only", Vec::new()),
        ("trashed", Vec::new()),
        ("skipped", Vec::new()),
        ("hidden falls", Vec::new()),
    ] {
        assert_eq!(text_ids(&db, title)?, expected, "{title} must not match");
    }
    assert_eq!(text_ids(&db, "archived")?, [35], "archived files stay searchable");
    assert_eq!(
        db.search_files(
            &SearchMatch::Album {
                id: 1,
                name: "Trip".into()
            },
            16,
            0
        )?
        .total,
        1
    );
    Ok(())
}

#[test]
fn fixture_search_album_pages_use_the_uniform_order_and_skip_hidden_albums() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Secret beach", "album", "hidden"))),
            (3, Some(collection(3, "Old trips", "album", "archived"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[titled(40, "a", 100), titled(41, "b", 300), titled(42, "c", 200)],
        &[],
        2,
    )?;
    db.apply_files(2, &[titled(43, "Secret beach", 400)], &[], 3)?;
    db.apply_files(3, &[titled(44, "Old trips", 400)], &[], 4)?;
    let first = db.search_files(
        &SearchMatch::Album {
            id: 1,
            name: "Trip".into(),
        },
        2,
        0,
    )?;
    assert_eq!(
        (ids(&first.files), first.total, first.next_offset),
        (vec![41, 42], 3, Some(2))
    );
    let rest = db.search_files(
        &SearchMatch::Album {
            id: 1,
            name: "Trip".into(),
        },
        2,
        2,
    )?;
    assert_eq!((ids(&rest.files), rest.next_offset), (vec![40], None));
    assert_eq!(
        db.search_files(
            &SearchMatch::Album {
                id: 2,
                name: "Secret beach".into()
            },
            16,
            0
        )?
        .total,
        0,
        "a hidden album has no search results"
    );
    assert_eq!(
        db.search_files(
            &SearchMatch::Album {
                id: 3,
                name: "Old trips".into()
            },
            16,
            0
        )?
        .total,
        1,
        "an archived album is suggested and browsable"
    );
    let found = db.search_suggestions("secret", &[])?;
    assert!(
        !found
            .suggestions
            .iter()
            .any(|s| matches!(s.matches, SearchMatch::Album { .. })),
        "hidden albums are never suggested: {:?}",
        found.suggestions
    );
    let found = db.search_suggestions("old", &[])?;
    assert!(
        found
            .suggestions
            .iter()
            .any(|s| matches!(&s.matches, SearchMatch::Album { id: 3, .. })),
        "archived albums are suggested: {:?}",
        found.suggestions
    );
    Ok(())
}

#[test]
fn fixture_search_date_ranges_match_local_month_and_year() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "visible")))], &[], 1)?;
    db.apply_files(
        1,
        &[
            titled(50, "march photo", MAR_2024_NOON),
            titled(51, "january photo", JAN_2023_NOON),
        ],
        &[],
        2,
    )?;
    let dated = |date: SearchDate| search_date_ids(&db, date);
    assert_eq!(dated(SearchDate::new(None, Some(3), None).unwrap())?, [50]);
    assert_eq!(dated(SearchDate::new(Some(2024), None, None).unwrap())?, [50]);
    assert_eq!(dated(SearchDate::new(Some(2023), None, None).unwrap())?, [51]);
    assert_eq!(dated(SearchDate::new(Some(2024), Some(3), None).unwrap())?, [50]);
    assert_eq!(
        dated(SearchDate::new(None, Some(12), Some(25)).unwrap())?,
        [] as [i64; 0],
        "no file falls on a Christmas local date"
    );
    assert_eq!(
        db.search_files(
            &SearchMatch::Date(SearchDate::new(Some(2024), Some(3), None).unwrap()),
            16,
            0
        )?
        .total,
        1
    );
    Ok(())
}

fn search_date_ids(db: &Store, date: SearchDate) -> Result<Vec<i64>> {
    Ok(ids(&db.search_files(&SearchMatch::Date(date), 16, 0)?.files))
}

#[test]
fn fixture_search_suggestions_truncate_at_the_cap() -> Result<()> {
    let mut db = Store::memory()?;
    let mut albums = Vec::new();
    for id in 1..=33 {
        albums.push((id, Some(collection(id, &format!("Album {id:02}"), "album", "visible"))));
    }
    db.apply_collections(&albums, &[], 1)?;
    for id in 1..=33 {
        db.apply_files(
            id,
            &[titled(100 + id, &format!("Album {id:02} photo"), id)],
            &[],
            1 + id,
        )?;
    }
    let found = db.search_suggestions("album", &[])?;
    assert_eq!(found.suggestions.len(), MAX_SEARCH_SUGGESTIONS);
    assert!(found.truncated, "33 matching albums plus the text row pass the cap");
    assert!(
        found
            .suggestions
            .iter()
            .all(|s| matches!(s.matches, SearchMatch::Album { .. }))
    );
    Ok(())
}

#[test]
fn fixture_caption_store_batches_cursor_done_and_cap() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "visible")))], &[], 1)?;
    db.apply_files(
        1,
        &[titled(50, "a", 300), titled(51, "b", 200), titled(52, "c", 100)],
        &[],
        2,
    )?;
    assert_eq!(db.caption_backfill_state()?, (0, false));
    assert_eq!(db.caption_backfill_ids(0, 2)?, [50, 51]);
    db.set_captions(&[(50, Some("hello".into())), (51, None)], Some(51), false)?;
    assert_eq!(db.file_caption(50)?, Some("hello".to_string()));
    assert_eq!(db.file_caption(51)?, None);
    assert_eq!(db.caption_backfill_state()?, (51, false));
    assert_eq!(db.caption_backfill_ids(51, 2)?, [52]);
    db.set_captions(&[], Some(52), true)?;
    assert_eq!(db.caption_backfill_state()?, (52, true));
    let big = "x".repeat(5000);
    db.set_captions(&[(52, Some(big))], None, false)?;
    assert_eq!(
        db.file_caption(52)?.unwrap().len(),
        4096,
        "stored captions are byte-capped"
    );
    Ok(())
}

/// Ignored perf probe on a synthetic 100k-row library (no service): build with
/// `cargo test -p ente-store fixture_search_perf_100k -- --ignored --nocapture`.
/// Timings print to the test log; the shapes are the queries search runs.
#[test]
#[ignore = "manual 100k-row perf measurement"]
fn fixture_search_perf_100k() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Library", "album", "visible")))], &[], 1)?;
    let mut build = std::time::Instant::now();
    for chunk in 0..20 {
        let mut changes = Vec::with_capacity(5000);
        for i in (chunk * 5000)..((chunk + 1) * 5000) {
            let id = i64::from(i) + 1;
            let mut change = titled(
                id,
                &format!("IMG_{i:06}.jpg"),
                1_600_000_000_000_000 + i * 3_600_000_000,
            );
            change.file.as_mut().unwrap().kind = ["image", "video", "livephoto"][(i % 3) as usize].into();
            changes.push(change);
        }
        db.apply_files(1, &changes, &[], 2 + chunk)?;
    }
    let mut captions = Vec::new();
    for i in (0..100_000).step_by(10) {
        captions.push((i + 1, Some(format!("beach day {i}"))));
    }
    db.set_captions(&captions, None, true)?;
    eprintln!("build 100k rows: {:?}", build.elapsed());
    fn run(label: &str, query: impl FnOnce() -> Result<SearchResults>) {
        let started = std::time::Instant::now();
        let page = query().expect("search page");
        eprintln!("{label}: {:?} (total {})", started.elapsed(), page.total);
    }
    build = std::time::Instant::now();
    run("caption text 'beach'", || {
        db.search_files(&SearchMatch::Text("beach".into()), 200, 0)
    });
    run("title boundary 'img_050000'", || {
        db.search_files(&SearchMatch::Text("img_050000".into()), 200, 0)
    });
    run("title miss 'img_999999'", || {
        db.search_files(&SearchMatch::Text("img_999999".into()), 200, 0)
    });
    run("kind video page", || {
        db.search_files(&SearchMatch::Kind(FileType::Video), 200, 50_000)
    });
    run("date month+year", || {
        db.search_files(
            &SearchMatch::Date(SearchDate::new(Some(2021), Some(3), None).unwrap()),
            200,
            0,
        )
    });
    run("date month only", || {
        db.search_files(
            &SearchMatch::Date(SearchDate::new(None, Some(3), None).unwrap()),
            200,
            0,
        )
    });
    run("album page", || {
        db.search_files(
            &SearchMatch::Album {
                id: 1,
                name: "Library".into(),
            },
            200,
            50_000,
        )
    });
    eprintln!("queries total: {:?}", build.elapsed());
    Ok(())
}
