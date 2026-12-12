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
#[path = "lib_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "lib_benchmark_tests.rs"]
mod issue16_benchmark;
