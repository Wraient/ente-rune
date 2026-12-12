    use super::*;
    fn album(id: i64) -> (i64, Option<Collection>) {
        (
            id,
            Some(Collection {
                id,
                name: "Album".into(),
                kind: "album".into(),
                visibility: "visible".into(),
                remote_json: "{}".into(),
            }),
        )
    }
    fn change(id: i64) -> FileChange {
        FileChange {
            id,
            file: Some(File {
                owner_id: 0,
                id,
                title: "Photo".into(),
                creation_time: id,
                kind: "image".into(),
                width: Some(720),
                height: None,
                visibility: "visible".into(),
            }),
            remote_json: "{}".into(),
        }
    }
    #[test]
    fn memberships_deletion_ordering_and_logout() -> Result<()> {
        let mut db = Store::memory()?;
        assert!(db.apply_collections(&[album(1), album(2)], &[], 10)?.is_empty());
        assert!(db.apply_files(1, &[change(11), change(12)], &[], 20)?.is_empty());
        assert!(db.apply_files(2, &[change(11)], &[], 30)?.is_empty());
        assert_eq!(db.timeline(10, 0)?.iter().map(|f| f.id).collect::<Vec<_>>(), [12, 11]);
        // File 11 is still visible through album 2; only file 12 leaves the timeline.
        assert_eq!(db.apply_collections(&[(1, None)], &[], 40)?, [12]);
        assert_eq!(db.counts()?.files, 1);
        assert_eq!(db.cursor("files:1")?, 0);
        assert_eq!(
            db.apply_files(
                2,
                &[FileChange {
                    id: 11,
                    file: None,
                    remote_json: "{}".into(),
                }],
                &[],
                50,
            )?,
            [11]
        );
        assert_eq!(db.counts()?.files, 0);
        db.clear()?;
        assert_eq!(db.cursor("collections")?, 0);
        Ok(())
    }
    #[test]
    fn orphan_cleanup_only_removes_files_that_lost_a_membership() -> Result<()> {
        let mut db = Store::memory()?;
        db.apply_collections(&[album(1)], &[], 1)?;
        db.apply_files(1, &[change(5)], &[], 2)?;
        // A file row without memberships is outside this page's changes; an empty
        // incremental page must not scan or delete unrelated rows.
        db.0.execute(
            "INSERT INTO files(id,title,creation_time,kind,width,height,visibility) VALUES(9,'x',0,'image',NULL,NULL,'visible')",
            [],
        )?;
        db.apply_files(1, &[], &[], 3)?;
        db.apply_collections(&[], &[], 4)?;
        assert_eq!(db.counts()?.files, 2);
        db.apply_files(
            1,
            &[FileChange {
                id: 5,
                file: None,
                remote_json: "{}".into(),
            }],
            &[],
            5,
        )?;
        assert_eq!(db.counts()?.files, 1);
        assert_eq!(db.cursor("files:1")?, 5);
        Ok(())
    }
    #[test]
    fn clear_separates_cleanup_from_compaction() -> Result<()> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replica.sqlite3");
        let size = || std::fs::metadata(&path).unwrap().len();
        let mut db = Store::open(&path)?;
        db.apply_collections(&[album(1)], &[], 1)?;
        // Enough payload that compaction observably shrinks the file.
        let big = "x".repeat(4096);
        let files: Vec<FileChange> = (0..200)
            .map(|id| FileChange {
                id,
                file: Some(File {
                    owner_id: 0,
                    id,
                    title: big.clone(),
                    creation_time: id,
                    kind: "image".into(),
                    width: None,
                    height: None,
                    visibility: "visible".into(),
                }),
                remote_json: big.clone(),
            })
            .collect();
        db.apply_files(1, &files, &[], 2)?;
        let grown = size();
        assert!(grown > 256 * 1024, "fixture too small to observe compaction: {grown}");
        db.clear()?;
        assert_eq!(db.counts()?.files, 0);
        assert!(size() >= grown, "clear compacted: cleanup must not depend on VACUUM");
        db.compact()?;
        assert!(size() < grown / 2, "compact did not reclaim the cleared space");
        Ok(())
    }
    #[test]
    fn clear_after_busy_commit_rolls_back_and_retries() -> Result<()> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replica.sqlite3");
        let mut db = Store::open(&path)?;
        db.0.busy_timeout(std::time::Duration::from_millis(10))?;
        db.apply_collections(&[album(1)], &[], 1)?;
        let reader = Connection::open(&path)?;
        reader.execute_batch("BEGIN; SELECT count(*) FROM files;")?;
        assert!(db.clear().is_err());
        assert!(db.0.is_autocommit(), "failed clear left a transaction open");
        reader.execute_batch("COMMIT")?;
        db.clear()?;
        assert_eq!(db.counts()?.collections, 0);
        Ok(())
    }
    #[test]
    fn version_1_replica_gains_membership_collection_index() -> Result<()> {
        let connection = Connection::open_in_memory()?;
        connection.execute_batch(MIGRATION_1)?;
        let db = Store::from_connection(connection)?;
        let version: i64 = db.0.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 7);
        let plan: String = db.0.query_row(
            "EXPLAIN QUERY PLAN SELECT file_id FROM memberships WHERE collection_id=1",
            [],
            |r| r.get(3),
        )?;
        assert!(plan.contains("memberships_collection"), "{plan}");
        Ok(())
    }
    #[test]
    fn version_2_replica_keeps_data_and_has_no_owner() -> Result<()> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replica.sqlite3");
        {
            let connection = Connection::open(&path)?;
            connection.execute_batch(MIGRATION_1)?;
            connection.execute_batch(MIGRATION_2)?;
            connection.execute_batch(
                "INSERT INTO collections VALUES(1,'Album','album','visible','{}');
                INSERT INTO cursors VALUES('collections',5);",
            )?;
        }
        let mut db = Store::open(&path)?;
        let version: i64 = db.0.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 7);
        assert_eq!(db.counts()?.collections, 1);
        assert_eq!(db.owner()?, None);
        db.set_owner("https://api.ente.io#7")?;
        drop(db);
        db = Store::open(&path)?;
        assert_eq!(db.owner()?.as_deref(), Some("https://api.ente.io#7"));
        db.clear()?;
        assert_eq!(db.owner()?, None);
        Ok(())
    }
    #[test]
    fn hidden_or_archived_file_is_not_visible_outside_timeline() -> Result<()> {
        let mut db = Store::memory()?;
        db.apply_collections(&[album(1)], &[], 1)?;
        let mut hidden = change(2);
        hidden.file.as_mut().unwrap().visibility = "hidden".into();
        assert!(db.apply_files(1, &[change(1), hidden], &[], 2)?.is_empty());
        assert!(db.is_visible(1)?);
        assert!(!db.is_visible(2)?, "hidden file");
        // Hiding an already visible file reports it; restoring it reports nothing.
        let mut hidden_one = change(1);
        hidden_one.file.as_mut().unwrap().visibility = "hidden".into();
        assert_eq!(db.apply_files(1, &[hidden_one], &[], 3)?, [1]);
        assert!(db.apply_files(1, &[change(1)], &[], 4)?.is_empty());
        assert!(db.is_visible(1)?);
        let mut archived = album(1);
        archived.1.as_mut().unwrap().visibility = "archived".into();
        assert_eq!(db.apply_collections(&[archived], &[], 5)?, [1]);
        assert!(!db.is_visible(1)?, "file whose only album is archived");
        assert!(db.timeline(10, 0)?.is_empty());
        Ok(())
    }
    #[test]
    fn failed_page_rolls_back_cursor_and_data() -> Result<()> {
        let mut db = Store::memory()?;
        assert!(db.apply_files(999, &[change(1)], &[], 100).is_err());
        assert_eq!(db.cursor("files:999")?, 0);
        assert_eq!(db.counts()?.files, 0);
        Ok(())
    }
    #[test]
    fn trash_restore_and_hidden_timeline() -> Result<()> {
        let mut db = Store::memory()?;
        db.apply_collections(&[album(1)], &[], 1)?;
        let mut hidden = change(2);
        hidden.file.as_mut().unwrap().visibility = "hidden".into();
        db.apply_files(1, &[change(1), hidden], &[], 2)?;
        assert_eq!(db.timeline(10, 0)?.len(), 1);
        let mut t = TrashChange {
            id: 1,
            collection_id: 1,
            removed: false,
            remote_json: "{}".into(),
            file_json: None,
            collection_json: None,
        };
        assert_eq!(db.apply_trash(&[t], 3)?, [1]);
        assert!(!db.is_visible(1)?);
        assert!(db.timeline(10, 0)?.is_empty());
        assert_eq!(db.counts()?.trash, 1);
        t = TrashChange {
            id: 1,
            collection_id: 1,
            removed: true,
            remote_json: "{}".into(),
            file_json: None,
            collection_json: None,
        };
        assert!(db.apply_trash(&[t], 4)?.is_empty());
        assert!(db.is_visible(1)?);
        assert_eq!(db.counts()?.trash, 0);
        assert_eq!(db.cursor("trash")?, 4);
        Ok(())
    }
    #[test]
    fn skipped_updates_hide_until_a_readable_update_or_resync() -> Result<()> {
        let mut db = Store::memory()?;
        db.apply_collections(&[album(1), album(2)], &[], 1)?;
        db.apply_files(1, &[change(5), change(6)], &[], 2)?;
        db.apply_files(2, &[change(7)], &[], 2)?;
        // An unreadable update to file 5 may have hidden it: fail closed until it is readable.
        assert_eq!(db.apply_files(1, &[], &[5], 3)?, [5]);
        assert_eq!(db.cursor("files:1")?, 3);
        assert!(!db.is_visible(5)?);
        assert_eq!(db.timeline(10, 0)?.iter().map(|f| f.id).collect::<Vec<_>>(), [7, 6]);
        assert!(db.apply_files(1, &[change(5)], &[], 4)?.is_empty());
        assert!(db.is_visible(5)?, "a readable update clears the skip");
        // An unreadable update to album 2 may have archived it: its files are not visible.
        assert_eq!(db.apply_collections(&[], &[2], 5)?, [7]);
        assert!(!db.is_visible(7)?);
        assert!(db.apply_collections(&[album(2)], &[], 6)?.is_empty());
        assert!(db.is_visible(7)?);
        // Deleting the album that recorded a skip keeps the file hidden through its other album.
        assert!(db.apply_files(2, &[change(5)], &[], 8)?.is_empty());
        assert_eq!(db.apply_files(1, &[], &[5], 9)?, [5]);
        assert!(!db.is_visible(5)?);
        assert_eq!(db.apply_collections(&[(1, None)], &[], 10)?, [6]);
        assert!(!db.is_visible(5)?, "skip lost when its album was deleted");
        assert!(db.apply_files(2, &[change(5)], &[], 11)?.is_empty());
        assert!(db.is_visible(5)?);
        db.apply_collections(&[album(1)], &[], 12)?;
        // A resync (clear) forgets every skip.
        assert!(db.apply_files(1, &[], &[6], 7)?.is_empty());
        db.clear()?;
        db.apply_collections(&[album(1)], &[], 1)?;
        assert!(db.apply_files(1, &[change(6)], &[], 2)?.is_empty());
        assert!(db.is_visible(6)?);
        Ok(())
    }
    #[test]
    fn an_archived_collection_past_the_report_cap_stops_at_the_cap() -> Result<()> {
        let mut db = Store::memory()?;
        db.0.execute("INSERT INTO collections VALUES(1,'Album','album','visible','{}')", [])?;
        db.0.execute_batch(
            "WITH RECURSIVE ids(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM ids WHERE x<100000)
            INSERT INTO files(id,title,creation_time,kind,width,height,visibility)
            SELECT x,'x',x,'image',1,1,'visible' FROM ids;
            INSERT INTO memberships SELECT id,1,'{}' FROM files;",
        )?;
        let mut archived = album(1);
        archived.1.as_mut().unwrap().visibility = "archived".into();
        let removed = db.apply_collections(&[archived], &[], 2)?;
        assert_eq!(removed.len(), MAX_REPORTED_REMOVALS + 1);
        assert_eq!(db.counts()?.files, 100_000, "the collection update still committed");
        Ok(())
    }
}

#[cfg(test)]
mod issue16_benchmark {
    use super::*;
    #[test]
    #[ignore = "manual paired eligibility-diff benchmark"]
    fn collection_delta_cost_in_large_replica() -> Result<()> {
        let mut db = Store::memory()?;
        db.0.execute("INSERT INTO collections VALUES(1,'album','album','visible','{}')", [])?;
        db.0.execute_batch("WITH RECURSIVE ids(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM ids WHERE x<100000) INSERT INTO files(id,title,creation_time,kind,width,height,visibility) SELECT x,'x',x,'image',1,1,'visible' FROM ids; INSERT INTO memberships SELECT id,1,'{}' FROM files;")?;
        let rename = [(
            1,
            Some(Collection {
                id: 1,
                name: "renamed".into(),
                kind: "album".into(),
                visibility: "visible".into(),
                remote_json: "{}".into(),
            }),
        )];
        let start = std::time::Instant::now();
        for cursor in 1..=100 {
            db.apply_collections(&rename, &[], cursor)?;
        }
        eprintln!("100 collection renames / 100000 memberships: {:?}", start.elapsed());
        let change = FileChange {
            id: 1,
            file: Some(File {
                owner_id: 0,
                id: 1,
                title: "one".into(),
                creation_time: 1,
                kind: "image".into(),
                width: None,
                height: None,
                visibility: "hidden".into(),
            }),
            remote_json: "{}".into(),
        };
        let start = std::time::Instant::now();
        db.apply_files(1, &[change], &[], 101)?;
        eprintln!("1 file change / 100000 files: {:?}", start.elapsed());
        let archived = [(
            1,
            Some(Collection {
                id: 1,
                name: "renamed".into(),
                kind: "album".into(),
                visibility: "archived".into(),
                remote_json: "{}".into(),
            }),
        )];
        let start = std::time::Instant::now();
        let removed = db.apply_collections(&archived, &[], 102)?;
        eprintln!(
            "archive 100000 memberships: {:?} ({} reported ids)",
            start.elapsed(),
            removed.len()
        );
        assert!(removed.len() > 65_536, "over-cap stages must let the caller overflow");
        Ok(())
    }
