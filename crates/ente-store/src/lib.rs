//! Application-owned SQLite replica. Page data and its cursor commit together.
#![forbid(unsafe_code)]

use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

mod file_name_order;
mod queries;
mod search;
pub use queries::{AlbumStats, MAX_READ_BYTES, MAX_RECORD_BYTES, PseudoStats, TrashRow};
pub use search::{
    FileType, MAX_SEARCH_SUGGESTIONS, MAX_SEARCH_TEXT_BYTES, SearchDate, SearchMatch, SearchResults, SearchSuggestion,
    SearchSuggestions,
};

// Evaluate only affected identities inside the page transaction. A connection-local temp
// table keeps this one query even past SQLite's bound-parameter limit; the store owns its
// connection, so no other user races on the table.
fn visible_ids(db: &Connection, ids: impl IntoIterator<Item = i64>) -> Result<std::collections::HashSet<i64>> {
    let mut unique = std::collections::BTreeSet::new();
    unique.extend(ids);
    if unique.is_empty() {
        return Ok(std::collections::HashSet::new());
    }
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS visibility_probe(id INTEGER PRIMARY KEY);
        DELETE FROM visibility_probe;",
    )?;
    {
        let mut insert = db.prepare("INSERT OR IGNORE INTO visibility_probe(id) VALUES(?)")?;
        for id in unique {
            insert.execute([id])?;
        }
    }
    db.prepare(&format!(
        "SELECT f.id FROM visibility_probe p JOIN files f ON f.id=p.id WHERE {VISIBLE_FILE}"
    ))?
    .query_map([], |r| r.get::<_, i64>(0))?
    .collect()
}

const MIGRATION_1: &str = include_str!("migration_001.sql");
const MIGRATION_2: &str = include_str!("migration_002.sql");
const MIGRATION_3: &str = include_str!("migration_003.sql");
const MIGRATION_4: &str = include_str!("migration_004.sql");
const MIGRATION_5: &str = include_str!("migration_005.sql");
const MIGRATION_6: &str = include_str!("migration_006.sql");
const MIGRATION_7: &str = include_str!("migration_007.sql");

/// The one rule for what the user may see: a visible file in at least one visible album.
/// Fail closed on skipped updates: a file with an undecryptable update, or an album with one,
/// may have been hidden, archived or deleted by it, so it does not count as visible.
const VISIBLE_FILE: &str = "f.visibility='visible'
    AND NOT EXISTS (SELECT 1 FROM trash t WHERE t.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=f.id)
    AND EXISTS (SELECT 1 FROM memberships m JOIN collections c ON c.id=m.collection_id
     WHERE m.file_id=f.id AND c.visibility='visible'
     AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id))";

/// Keep in step with `ente-sync`'s `MAX_REMOVAL_IDS`: one stage that loses more candidate
/// identities than this is reported as `Overflowed`, not id by id.
const MAX_REPORTED_REMOVALS: usize = 65_536;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Collection {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub visibility: String,
    /// Original encrypted server record; no decrypted collection key is stored.
    pub remote_json: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct File {
    pub id: i64,
    /// Remote `ownerID` from the file envelope (migration 006 backfills older rows).
    pub owner_id: i64,
    pub title: String,
    pub creation_time: i64,
    pub kind: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub visibility: String,
}

pub struct FileChange {
    pub id: i64,
    /// None removes only this collection membership, preserving other albums.
    pub file: Option<File>,
    /// Encrypted key, object attributes and decryption headers from the server.
    pub remote_json: String,
}

pub struct TrashChange {
    pub id: i64,
    pub collection_id: i64,
    pub removed: bool,
    pub remote_json: String,
    /// The trash entry's file envelope; a trashed file has usually lost its memberships.
    pub file_json: Option<String>,
    /// The collection envelope at trash time ("trash can outlive its collection").
    pub collection_json: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub collections: i64,
    pub files: i64,
    pub trash: i64,
}

pub struct Store(Connection);

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_connection(Connection::open(path)?)
    }

    pub fn memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(connection: Connection) -> Result<Self> {
        connection.execute_batch("PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;")?;
        connection.create_collation(file_name_order::FILE_NAME_COLLATION, file_name_order::compare)?;
        // Unicode case folding for search: SQLite `lower()` folds ASCII only, so a
        // non-ASCII capital ("École", "Пляж") could never match its lowercase query.
        // The search query side already folds with Rust `to_lowercase`; this
        // deterministic twin folds the stored side identically, per row, in Rust.
        connection.create_scalar_function(
            "ente_fold",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| -> Result<Option<String>> {
                let text: Option<String> = ctx.get(0)?;
                Ok(text.map(|text| text.to_lowercase()))
            },
        )?;
        let version: i64 = connection.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match version {
            0..=6 => {
                let pending = [
                    MIGRATION_1,
                    MIGRATION_2,
                    MIGRATION_3,
                    MIGRATION_4,
                    MIGRATION_5,
                    MIGRATION_6,
                    MIGRATION_7,
                ];
                for migration in &pending[usize::try_from(version).unwrap_or_default()..] {
                    connection.execute_batch(migration)?;
                }
            }
            7 => (),
            _ => return Err(rusqlite::Error::InvalidQuery),
        }
        Ok(Self(connection))
    }

    pub fn cursor(&self, scope: &str) -> Result<i64> {
        Ok(self
            .0
            .query_row("SELECT value FROM cursors WHERE scope=?", [scope], |r| r.get(0))
            .optional()?
            .unwrap_or(0))
    }

    /// `skipped` are ids in this page whose update could not be decrypted; they stay
    /// recorded (and their memberships invisible) until a readable update for them arrives.
    ///
    /// A stage that loses more than 65,536 candidate identities cannot be reported id by id;
    /// enumeration stops at the cap and the whole (unique) candidate set is returned, so the
    /// caller degrades to `RemovedFiles::Overflowed` and the gallery waits for a reload.
    pub fn apply_collections(
        &mut self,
        changes: &[(i64, Option<Collection>)],
        skipped: &[i64],
        cursor: i64,
    ) -> Result<Vec<i64>> {
        let tx = self.0.transaction()?;
        let mut affected = std::collections::BTreeSet::new();
        let mut overflowed = false;
        // A readable visible collection (including a name-only update) cannot remove
        // eligibility. Only disappearing/hidden/skipped memberships need indexed probes.
        'collections: for id in changes
            .iter()
            .filter(|(_, c)| c.as_ref().is_none_or(|c| c.visibility != "visible"))
            .map(|(id, _)| id)
            .chain(skipped)
        {
            let mut statement = tx.prepare("SELECT file_id FROM memberships WHERE collection_id=?")?;
            for file_id in statement.query_map([id], |r| r.get::<_, i64>(0))? {
                affected.insert(file_id?);
                if affected.len() > MAX_REPORTED_REMOVALS {
                    overflowed = true;
                    break 'collections;
                }
            }
        }
        let before = if overflowed {
            std::collections::HashSet::new()
        } else {
            visible_ids(&tx, affected.iter().copied())?
        };
        for id in skipped {
            tx.execute("INSERT OR IGNORE INTO skipped_collections VALUES(?)", [id])?;
        }
        for (id, collection) in changes {
            tx.execute("DELETE FROM skipped_collections WHERE id=?", [id])?;
            if let Some(c) = collection {
                tx.execute(
                    "INSERT INTO collections(id,name,kind,visibility,remote_json) VALUES(?,?,?,?,?)
                    ON CONFLICT(id) DO UPDATE SET name=excluded.name,kind=excluded.kind,
                    visibility=excluded.visibility,remote_json=excluded.remote_json",
                    params![c.id, c.name, c.kind, c.visibility, c.remote_json],
                )?;
            } else {
                // Only files that lose this album's membership can become orphans.
                let orphaned = tx
                    .prepare("SELECT file_id FROM memberships WHERE collection_id=?")?
                    .query_map([id], |r| r.get::<_, i64>(0))?
                    .collect::<Result<Vec<_>>>()?;
                // A skip recorded in this album keeps hiding the file through the memberships
                // that survive, until a readable update for it arrives there.
                tx.execute(
                    "INSERT OR IGNORE INTO skipped_files SELECT s.file_id, m.collection_id
                    FROM skipped_files s JOIN memberships m ON m.file_id=s.file_id
                    WHERE s.collection_id=?1 AND m.collection_id<>?1",
                    [id],
                )?;
                tx.execute("DELETE FROM collections WHERE id=?", [id])?;
                tx.execute("DELETE FROM cursors WHERE scope=?", [format!("files:{id}")])?;
                tx.execute("DELETE FROM skipped_files WHERE collection_id=?", [id])?;
                for file_id in orphaned {
                    delete_if_orphan(&tx, file_id)?;
                }
            }
        }
        tx.execute("INSERT OR REPLACE INTO cursors VALUES('collections',?)", [cursor])?;
        let removed = if overflowed {
            affected.into_iter().collect()
        } else {
            let after = visible_ids(&tx, before.iter().copied())?;
            before.difference(&after).copied().collect()
        };
        tx.commit()?;
        Ok(removed)
    }

    /// `skipped` are file ids in this page whose update could not be decrypted; each file stays
    /// invisible until a readable update for it arrives in this collection.
    pub fn apply_files(
        &mut self,
        collection_id: i64,
        changes: &[FileChange],
        skipped: &[i64],
        cursor: i64,
    ) -> Result<Vec<i64>> {
        let tx = self.0.transaction()?;
        let before = visible_ids(&tx, changes.iter().map(|c| c.id).chain(skipped.iter().copied()))?;
        for id in skipped {
            tx.execute(
                "INSERT OR IGNORE INTO skipped_files VALUES(?,?)",
                params![id, collection_id],
            )?;
        }
        for change in changes {
            tx.execute(
                "DELETE FROM skipped_files WHERE file_id=? AND collection_id=?",
                params![change.id, collection_id],
            )?;
            if let Some(f) = &change.file {
                tx.execute(
                    "INSERT INTO files(id,title,creation_time,kind,width,height,visibility,owner_id)
                    VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET title=excluded.title,
                    creation_time=excluded.creation_time,kind=excluded.kind,width=excluded.width,
                    height=excluded.height,visibility=excluded.visibility,owner_id=excluded.owner_id",
                    params![
                        f.id,
                        f.title,
                        f.creation_time,
                        f.kind,
                        f.width,
                        f.height,
                        f.visibility,
                        f.owner_id
                    ],
                )?;
                tx.execute(
                    "INSERT OR REPLACE INTO memberships VALUES(?,?,?)",
                    params![f.id, collection_id, change.remote_json],
                )?;
            } else {
                tx.execute(
                    "DELETE FROM memberships WHERE file_id=? AND collection_id=?",
                    params![change.id, collection_id],
                )?;
                delete_if_orphan(&tx, change.id)?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO cursors VALUES(?,?)",
            params![format!("files:{collection_id}"), cursor],
        )?;
        let after = visible_ids(&tx, before.iter().copied())?;
        let removed = before.difference(&after).copied().collect();
        tx.commit()?;
        Ok(removed)
    }

    pub fn apply_trash(&mut self, changes: &[TrashChange], cursor: i64) -> Result<Vec<i64>> {
        let tx = self.0.transaction()?;
        let before = visible_ids(&tx, changes.iter().map(|c| c.id))?;
        for c in changes {
            if c.removed {
                tx.execute(
                    "DELETE FROM trash WHERE file_id=? AND collection_id=?",
                    params![c.id, c.collection_id],
                )?;
            } else {
                // A later change can arrive after the collection left the local replica:
                // keep each saved envelope when the incoming row has none, so one update
                // cannot erase the key path of a file that is still in trash.
                tx.execute(
                    "INSERT INTO trash(file_id,collection_id,remote_json,file_json,collection_json)
                    VALUES(?,?,?,?,?)
                    ON CONFLICT(file_id,collection_id) DO UPDATE SET
                        remote_json=excluded.remote_json,
                        file_json=COALESCE(excluded.file_json,trash.file_json),
                        collection_json=COALESCE(excluded.collection_json,trash.collection_json)",
                    params![c.id, c.collection_id, c.remote_json, c.file_json, c.collection_json],
                )?;
            }
        }
        tx.execute("INSERT OR REPLACE INTO cursors VALUES('trash',?)", [cursor])?;
        let after = visible_ids(&tx, before.iter().copied())?;
        let removed = before.difference(&after).copied().collect();
        tx.commit()?;
        Ok(removed)
    }

    pub fn collections(&self) -> Result<Vec<Collection>> {
        self.0
            .prepare("SELECT id,name,kind,visibility,remote_json FROM collections ORDER BY id")?
            .query_map([], |r| {
                Ok(Collection {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    kind: r.get(2)?,
                    visibility: r.get(3)?,
                    remote_json: r.get(4)?,
                })
            })?
            .collect()
    }

    /// Stable timeline ordering with hidden/archived collections and files excluded.
    pub fn timeline(&self, limit: usize, offset: usize) -> Result<Vec<File>> {
        self.0
            .prepare(&format!(
                "SELECT f.id,f.title,f.creation_time,f.kind,f.width,f.height,f.visibility,f.owner_id
            FROM files f WHERE {VISIBLE_FILE}
            ORDER BY creation_time DESC,id DESC LIMIT ? OFFSET ?"
            ))?
            .query_map(params![limit as i64, offset as i64], |r| {
                Ok(File {
                    id: r.get(0)?,
                    owner_id: r.get(7)?,
                    title: r.get(1)?,
                    creation_time: r.get(2)?,
                    kind: r.get(3)?,
                    width: r.get(4)?,
                    height: r.get(5)?,
                    visibility: r.get(6)?,
                })
            })?
            .collect()
    }

    /// Whether the timeline may show this file (same predicate as `timeline`).
    pub fn is_visible(&self, id: i64) -> Result<bool> {
        self.0
            .query_row(
                &format!("SELECT 1 FROM files f WHERE f.id=? AND {VISIBLE_FILE}"),
                [id],
                |_| Ok(()),
            )
            .optional()
            .map(|r| r.is_some())
    }

    /// The subset of `ids` the timeline may show now, sorted. One batched probe: a committed
    /// stage uses it to find ids it reported removed that a later membership made visible again.
    pub fn visible_among(&self, ids: &[i64]) -> Result<Vec<i64>> {
        let visible = visible_ids(&self.0, ids.iter().copied())?;
        let mut visible = visible.into_iter().collect::<Vec<_>>();
        visible.sort_unstable();
        Ok(visible)
    }

    /// Endpoint and account this replica was synced for; None for a fresh or legacy replica.
    pub fn owner(&self) -> Result<Option<String>> {
        self.0
            .query_row("SELECT value FROM meta WHERE key='owner'", [], |r| r.get(0))
            .optional()
    }

    pub fn set_owner(&self, owner: &str) -> Result<()> {
        self.0
            .execute("INSERT OR REPLACE INTO meta VALUES('owner',?)", [owner])?;
        Ok(())
    }

    pub fn counts(&self) -> Result<Counts> {
        Ok(Counts {
            collections: self.0.query_row("SELECT count(*) FROM collections", [], |r| r.get(0))?,
            files: self.0.query_row("SELECT count(*) FROM files", [], |r| r.get(0))?,
            trash: self.0.query_row("SELECT count(*) FROM trash", [], |r| r.get(0))?,
        })
    }

    pub fn clear(&mut self) -> Result<()> {
        // A failed COMMIT (e.g. SQLITE_BUSY) rolls back on drop, so a retry can BEGIN again.
        let tx = self.0.transaction()?;
        tx.execute_batch(
            "DELETE FROM memberships; DELETE FROM files;
            DELETE FROM collections; DELETE FROM cursors; DELETE FROM trash;
            DELETE FROM meta; DELETE FROM skipped_files; DELETE FROM skipped_collections;",
        )?;
        tx.commit()
    }

    /// Reclaim the file space freed by [`Store::clear`]. Best-effort by design: callers
    /// run it only after the replica and cache are already gone and log a failure instead
    /// of propagating it, so compaction (which can need substantial temporary disk space
    /// for `VACUUM`) never fails an account switch or a logout.
    pub fn compact(&self) -> Result<()> {
        self.0.execute_batch("VACUUM")
    }
}

fn delete_if_orphan(tx: &rusqlite::Transaction, file_id: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM files WHERE id=?1 AND NOT EXISTS
        (SELECT 1 FROM memberships WHERE file_id=?1)",
        [file_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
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
}
