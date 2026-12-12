//! Fixture tests for the replica trash and availability reads.
use super::*;
use crate::{MIGRATION_1, MIGRATION_2, MIGRATION_3, MIGRATION_4};
use rusqlite::{Connection, Result};

fn collection(id: i64) -> Collection {
    Collection {
        id,
        name: "Album".into(),
        kind: "album".into(),
        visibility: "visible".into(),
        remote_json: "{}".into(),
    }
}

fn change(id: i64, visibility: &str) -> FileChange {
    FileChange {
        id,
        file: Some(File {
            owner_id: 0,
            id,
            title: "Photo".into(),
            creation_time: id,
            kind: "image".into(),
            width: None,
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
fn fixture_trash_keyed_row_wins_over_an_unreadable_higher_ranked_row() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_trash(&[trash_change(33, 1, 10, true), trash_change(33, 2, 50, false)], 1)?;
    let rows = db.trash(10, 0)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].file_id, rows[0].collection_id),
        (33, 1),
        "the keyed row must win"
    );
    assert!(db.file_envelope(33)?.is_some());
    Ok(())
}

#[test]
fn fixture_trash_pages_filter_unreadable_rows_before_limit() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_trash(
        &[
            trash_change(1, 1, 100, false),
            trash_change(2, 1, 90, true),
            trash_change(3, 1, 80, true),
        ],
        1,
    )?;
    let first = db.trash(2, 0)?;
    assert_eq!(first.iter().map(|r| r.file_id).collect::<Vec<_>>(), [2, 3]);
    assert!(db.trash(2, 2)?.is_empty(), "the unreadable row is not counted in pages");
    assert_eq!(db.trash_total()?, 2);
    Ok(())
}

#[test]
fn fixture_trash_later_update_preserves_the_saved_envelope() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_trash(&[trash_change(33, 1, 30, true)], 1)?;
    db.apply_trash(&[trash_change(33, 1, 40, false)], 2)?;
    let rows = db.trash(10, 0)?;
    assert_eq!(rows.len(), 1);
    assert!(db.file_envelope(33)?.is_some(), "a later update preserved the envelope");
    Ok(())
}

#[test]
fn fixture_skipped_file_stays_unavailable_even_with_a_trash_row() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1)))], &[], 1)?;
    db.apply_files(1, &[change(33, "visible")], &[], 2)?;
    db.apply_files(1, &[], &[33], 3)?;
    db.apply_trash(&[trash_change(33, 1, 30, true)], 4)?;
    assert!(!db.is_available(33)?, "skip wins over a trash row");
    db.apply_files(1, &[change(33, "visible")], &[], 5)?;
    assert!(db.is_available(33)?, "a readable update clears the skip");
    Ok(())
}

#[test]
fn fixture_trash_row_keeps_the_key_after_the_membership_is_deleted() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1)))], &[], 1)?;
    db.apply_files(1, &[change(33, "visible")], &[], 2)?;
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
    assert!(db.is_available(33)?);
    assert!(
        db.albums_of(33)?.is_empty(),
        "trash membership is not leaked to details"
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
    assert_eq!(version, 7);
    let (file, collection) = db.file_envelope(33)?.expect("backfilled trash key path");
    assert!(file.contains(r#""id":33"#));
    assert!(collection.contains(r#""id":1"#));
    assert_eq!(db.trash(10, 0)?.iter().map(|r| r.file_id).collect::<Vec<_>>(), [33]);
    assert_eq!(db.trash_total()?, 1, "the malformed row is not a usable trash item");
    Ok(())
}

#[test]
fn fixture_restore_interval_reports_no_albums_until_the_trash_row_is_gone() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1)))], &[], 1)?;
    db.apply_trash(&[trash_change(10, 1, 50, true)], 2)?;
    // A restore commits the membership before it removes the trash row.
    db.apply_files(1, &[change(10, "visible")], &[], 3)?;
    assert!(db.albums_of(10)?.is_empty(), "still trash while the row remains");
    let mut restored = trash_change(10, 1, 50, true);
    restored.removed = true;
    db.apply_trash(&[restored], 4)?;
    assert_eq!(db.albums_of(10)?, [1]);
    Ok(())
}

#[test]
fn fixture_trash_never_lists_a_skipped_file() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1)))], &[], 1)?;
    db.apply_trash(&[trash_change(10, 1, 50, true), trash_change(11, 1, 40, true)], 2)?;
    db.apply_files(1, &[], &[10], 3)?;
    assert_eq!(db.trash(10, 0)?.iter().map(|r| r.file_id).collect::<Vec<_>>(), [11]);
    assert_eq!(db.trash_total()?, 1);
    Ok(())
}

#[test]
fn fixture_trash_oversized_envelope_is_projected_absent() -> Result<()> {
    let mut db = Store::memory()?;
    let mut change = trash_change(10, 1, 50, true);
    change.file_json = Some("x".repeat(usize::try_from(MAX_RECORD_BYTES).unwrap() + 1));
    db.apply_trash(&[change, trash_change(11, 1, 40, true)], 1)?;
    let rows = db.trash(10, 0)?;
    assert_eq!(
        rows.iter().map(|r| r.file_id).collect::<Vec<_>>(),
        [10, 11],
        "still consumed in order"
    );
    assert_eq!(rows[0].file_json, None, "the oversized envelope is never copied out");
    Ok(())
}
