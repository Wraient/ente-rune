//! Fixture tests for the replica read queries (albums, archive, hidden, trash, availability).
//! They build synthetic replica rows; none is a response from a real service.
use super::*;
use crate::{MIGRATION_1, MIGRATION_2, MIGRATION_3, MIGRATION_4};
use rusqlite::{Connection, Result};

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

fn trash_change(id: i64, collection_id: i64, delete_by: i64, keyed: bool) -> TrashChange {
    TrashChange {
        id,
        collection_id,
        removed: false,
        remote_json: format!(r#"{{"deleteBy":{delete_by}}}"#),
        file_json: keyed.then(|| r#"{"id":33}"#.into()),
        collection_json: keyed.then(|| r#"{"id":1}"#.into()),
    }
}

#[test]
fn fixture_albums_count_and_cover_follow_the_album_view() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Holiday", "album", "visible"))),
            (2, Some(collection(2, "Favourites", "favorites", "visible"))),
            (3, Some(collection(3, "Hidden", "defaultHidden", "hidden"))),
            (4, Some(collection(4, "Old", "album", "archived"))),
        ],
        &[],
        1,
    )?;
    // Album 1 lists only its visible files: file 10 newest, 11 hidden, 12 archived.
    db.apply_files(
        1,
        &[
            change_with(10, "visible", 300),
            change_with(11, "hidden", 400),
            change_with(12, "archived", 500),
        ],
        &[],
        2,
    )?;
    // The hidden album lists every file moved there, whatever its own visibility.
    db.apply_files(3, &[change_with(20, "visible", 100)], &[], 2)?;
    // The favourites album has one file; the archived album is not an album row.
    db.apply_files(2, &[change_with(30, "visible", 200)], &[], 2)?;
    db.apply_files(4, &[change_with(40, "visible", 250)], &[], 2)?;

    let rows = db.albums(16)?;
    let ids = rows.iter().map(|r| r.collection.id).collect::<Vec<_>>();
    assert_eq!(ids, [1, 2, 3], "archived albums are a filter, not an album row");

    let holiday = &rows[0];
    assert_eq!(
        (holiday.file_count, holiday.newest, holiday.oldest),
        (1, Some(10), Some(10)),
        "hidden and archived files leave the visible album's count and cover"
    );
    assert_eq!(rows[1].collection.kind, "favorites");
    assert_eq!((rows[1].file_count, rows[1].newest), (1, Some(30)));
    assert_eq!(
        (rows[2].file_count, rows[2].newest),
        (1, Some(20)),
        "the hidden album counts its hidden member"
    );
    assert!(!db.album_contains(1, 11)?, "a hidden file is not a cover candidate");
    assert!(!db.album_contains(1, 12)?, "an archived file is not a cover candidate");
    assert!(db.album_contains(1, 10)?);
    assert!(db.album_contains(3, 20)?);

    // A skipped collection row disappears from the album list.
    db.apply_collections(&[], &[2], 3)?;
    assert_eq!(
        db.albums(16)?.iter().map(|r| r.collection.id).collect::<Vec<_>>(),
        [1, 3]
    );
    Ok(())
}

#[test]
fn fixture_archive_hidden_and_album_timelines_filter_fail_closed() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Album", "album", "visible"))),
            (2, Some(collection(2, "Hidden", "defaultHidden", "hidden"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[
            change_with(1, "visible", 100),
            change_with(2, "archived", 200),
            change_with(3, "hidden", 300),
            change_with(4, "visible", 400),
        ],
        &[],
        2,
    )?;
    db.apply_files(2, &[change_with(5, "visible", 500)], &[], 2)?;
    // File 4 is trashed; file 3 also leaves the visible album through its own visibility.
    assert_eq!(db.apply_trash(&[trash_change(4, 1, 10, true)], 3)?, [4]);
    let mut restored = trash_change(4, 1, 10, true);
    restored.removed = true;
    assert!(db.apply_trash(&[restored], 4)?.is_empty());
    // A second album whose only file 7 is in a skipped collection, and file 6's own
    // update is unreadable: both fail closed.
    db.apply_collections(&[(3, Some(collection(3, "Other", "album", "visible")))], &[], 5)?;
    db.apply_files(3, &[change_with(7, "visible", 700)], &[], 6)?;
    db.apply_files(1, &[change_with(6, "visible", 600)], &[], 7)?;
    db.apply_files(1, &[], &[6], 8)?;
    db.apply_collections(&[], &[3], 9)?;

    assert_eq!(
        db.album_timeline(1, 10, 0)?.iter().map(|f| f.id).collect::<Vec<_>>(),
        [4, 1],
        "a skipped file stays out; an archived or hidden file is not in the visible album"
    );
    assert_eq!(db.archive(10, 0)?.iter().map(|f| f.id).collect::<Vec<_>>(), [2]);
    assert_eq!(db.hidden(10, 0)?.iter().map(|f| f.id).collect::<Vec<_>>(), [5, 3]);
    assert_eq!(
        db.album_timeline(2, 10, 0)?.len(),
        1,
        "the hidden album lists its member"
    );

    // The archive must not list an archived file that only lives in the hidden album.
    db.apply_files(2, &[change_with(8, "archived", 800)], &[], 10)?;
    assert!(!db.archive(10, 0)?.iter().any(|f| f.id == 8));

    // A hidden file is available to the Hidden view's thumbnails; a deleted one is not.
    assert!(db.is_available(3)?);
    assert!(db.is_available(5)?);
    assert!(db.is_available(2)?);
    assert!(!db.is_available(6)?, "a skipped file stays unavailable");
    assert!(!db.is_available(7)?, "a file in a skipped collection stays unavailable");
    assert!(
        db.apply_files(
            1,
            &[FileChange {
                id: 4,
                file: None,
                remote_json: "{}".into(),
            }],
            &[],
            11,
        )?
        .contains(&4)
    );
    assert!(!db.is_available(4)?, "a file deleted from every album is unavailable");
    Ok(())
}

#[test]
fn fixture_trash_row_keeps_the_key_after_the_membership_is_deleted() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Album", "album", "visible")))], &[], 1)?;
    db.apply_files(1, &[change_with(33, "visible", 1)], &[], 2)?;
    // The server's file diff removes the membership when the file is trashed; the trash
    // row is then the only record of the file envelope and its collection.
    db.apply_files(
        1,
        &[FileChange {
            id: 33,
            file: None,
            remote_json: "{}".into(),
        }],
        &[],
        3,
    )?;
    assert!(db.file_envelope(33)?.is_none());
    db.apply_trash(&[trash_change(33, 1, 30, true)], 4)?;
    let (file, collection) = db.file_envelope(33)?.expect("trash key path");
    assert!(file.contains(r#""id":33"#));
    assert_eq!(collection, r#"{"id":1}"#);
    assert_eq!(db.albums_of(33)?, [1]);
    assert!(db.is_available(33)?);

    let rows = db.trash(10, 0)?;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].file_id, rows[0].collection_id), (33, 1));

    // A second collection's trash row for the same file does not duplicate the item; the
    // newest deleteBy owns it.
    db.apply_trash(&[trash_change(33, 2, 10, true), trash_change(34, 2, 50, false)], 5)?;
    let rows = db.trash(10, 0)?;
    assert_eq!(rows.iter().map(|r| r.file_id).collect::<Vec<_>>(), [34, 33]);
    assert_eq!(rows[1].collection_id, 1);
    assert!(rows[0].file_json.is_none(), "a legacy row keeps its key gap visible");

    // A later change with no collection envelope (the collection already left the replica)
    // must not erase the one saved at trash time.
    db.apply_trash(&[trash_change(33, 1, 40, false)], 6)?;
    assert!(db.file_envelope(33)?.is_some(), "a later update preserved the envelope");
    // Pin the single-row case: file 35 has only the row whose envelope must survive.
    db.apply_trash(&[trash_change(35, 1, 20, true)], 7)?;
    db.apply_trash(&[trash_change(35, 1, 25, false)], 8)?;
    assert!(
        db.file_envelope(35)?.is_some(),
        "a later update preserved the only envelope"
    );
    Ok(())
}

#[test]
fn fixture_migration_backfills_trash_key_columns() -> Result<()> {
    let connection = Connection::open_in_memory()?;
    connection.execute_batch(MIGRATION_1)?;
    connection.execute_batch(MIGRATION_2)?;
    connection.execute_batch(MIGRATION_3)?;
    connection.execute_batch(MIGRATION_4)?;
    connection.execute_batch(
        r#"INSERT INTO collections VALUES(1,'Album','album','visible','{"id":1,"owner":{"id":7}}');
           INSERT INTO trash VALUES(33,1,'{"file":{"id":33,"collectionID":1},"deleteBy":99}');
           INSERT INTO trash VALUES(34,1,'{');"#,
    )?;
    let db = Store::from_connection(connection)?;
    let version: i64 = db.0.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    assert_eq!(version, 5);
    let (file, collection) = db.file_envelope(33)?.expect("backfilled trash key path");
    assert!(file.contains(r#""id":33"#));
    assert!(collection.contains(r#""id":1"#));
    // One malformed legacy row sorts last and does not fail the trash read.
    let rows = db.trash(10, 0)?;
    assert_eq!(rows.iter().map(|r| r.file_id).collect::<Vec<_>>(), [33, 34]);
    assert!(rows[1].file_json.is_none());
    Ok(())
}

#[test]
fn album_rows_respect_the_limit() -> Result<()> {
    let mut db = Store::memory()?;
    let rows = (1..=3)
        .map(|id| (id, Some(collection(id, "Album", "album", "visible"))))
        .collect::<Vec<_>>();
    db.apply_collections(&rows, &[], 1)?;
    assert_eq!(
        db.albums(2)?.iter().map(|r| r.collection.id).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(db.albums(10)?.len(), 3);
    Ok(())
}
