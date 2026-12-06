//! SQL-only replica reads (no crypto); `ente-sync` decrypts the envelopes these return.
use super::*;
use rusqlite::{OptionalExtension, Result, params};

/// Files one album view shows (`m`, `f`, `c` joins). A visible album lists only visible
/// files; Hidden and archived albums list every non-trashed file. Skipped and trashed rows never count.
const ALBUM_FILE: &str = "m.collection_id=?1
    AND NOT EXISTS (SELECT 1 FROM trash t WHERE t.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id)
    AND (c.visibility<>'visible' OR f.visibility='visible')";

/// Individually archived files, excluding files in the hidden album (official
/// `deriveArchiveItemsFiles` filters `hiddenFileIDs`) and skipped / trashed rows.
const ARCHIVE_FILE: &str = "f.visibility='archived'
    AND NOT EXISTS (SELECT 1 FROM trash t WHERE t.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM memberships h JOIN collections hc ON hc.id=h.collection_id
     WHERE h.file_id=f.id AND hc.kind='defaultHidden')
    AND EXISTS (SELECT 1 FROM memberships m JOIN collections c ON c.id=m.collection_id
     WHERE m.file_id=f.id AND c.visibility<>'hidden' AND c.kind<>'defaultHidden'
     AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id))";

/// Hidden items: default-hidden album members plus files whose own visibility is hidden
/// (legacy clients wrote that without moving the file).
const HIDDEN_FILE: &str = "NOT EXISTS (SELECT 1 FROM trash t WHERE t.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=f.id)
    AND (f.visibility='hidden' OR EXISTS (
        SELECT 1 FROM memberships h JOIN collections hc ON hc.id=h.collection_id
        WHERE h.file_id=f.id AND hc.kind='defaultHidden'
        AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=hc.id)))
    AND EXISTS (SELECT 1 FROM memberships m JOIN collections c ON c.id=m.collection_id
     WHERE m.file_id=f.id
     AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id))";

const FILE_COLUMNS: &str = "f.id,f.title,f.creation_time,f.kind,f.width,f.height,f.visibility";

fn collection_row(r: &rusqlite::Row<'_>) -> Result<Collection> {
    Ok(Collection {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        visibility: r.get(3)?,
        remote_json: r.get(4)?,
    })
}

fn file_row(r: &rusqlite::Row<'_>) -> Result<File> {
    Ok(File {
        id: r.get(0)?,
        title: r.get(1)?,
        creation_time: r.get(2)?,
        kind: r.get(3)?,
        width: r.get(4)?,
        height: r.get(5)?,
        visibility: r.get(6)?,
    })
}

/// One album row and its card numbers. `newest`/`oldest` follow `ALBUM_FILE`; the query
/// layer picks with `asc` (official `findCoverFiles` in the gallery reducer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumRow {
    pub collection: Collection,
    pub file_count: u64,
    pub newest: Option<i64>,
    pub oldest: Option<i64>,
}

/// One trashed file; the envelope columns are the key path after memberships are gone
/// (`None` only for an unrecoverable legacy row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashRow {
    pub file_id: i64,
    pub collection_id: i64,
    pub file_json: Option<String>,
    pub collection_json: Option<String>,
    pub remote_json: String,
}

impl Store {
    /// Visible owned/shared albums plus Favourites, Uncategorized and Hidden; `limit` bounds it.
    pub fn albums(&self, limit: usize) -> Result<Vec<AlbumRow>> {
        let collections = self
            .0
            .prepare(
                "SELECT c.id,c.name,c.kind,c.visibility,c.remote_json FROM collections c
                 WHERE c.visibility<>'archived'
                   AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id)
                 ORDER BY c.id LIMIT ?1",
            )?
            .query_map([limit as i64], collection_row)?
            .collect::<Result<Vec<_>>>()?;
        collections
            .into_iter()
            .map(|collection| {
                Ok(AlbumRow {
                    file_count: self.album_file_count(collection.id)?,
                    newest: self.album_extreme(collection.id, true)?,
                    oldest: self.album_extreme(collection.id, false)?,
                    collection,
                })
            })
            .collect()
    }

    /// Whether the album's own view may show this file now (the `album_timeline` predicate),
    /// so a `coverID` is used only when its file is one of the album's listed items.
    pub fn album_contains(&self, collection_id: i64, file_id: i64) -> Result<bool> {
        self.0
            .query_row(
                &format!(
                    "SELECT 1 FROM memberships m JOIN files f ON f.id=m.file_id
                     JOIN collections c ON c.id=m.collection_id
                     WHERE {ALBUM_FILE} AND m.file_id=?2"
                ),
                params![collection_id, file_id],
                |_| Ok(()),
            )
            .optional()
            .map(|r| r.is_some())
    }

    /// One album's timeline, in the same order and item shape as [`Store::timeline`].
    pub fn album_timeline(&self, collection_id: i64, limit: usize, offset: usize) -> Result<Vec<File>> {
        self.0
            .prepare(&format!(
                "SELECT {FILE_COLUMNS} FROM memberships m JOIN files f ON f.id=m.file_id
                 JOIN collections c ON c.id=m.collection_id
                 WHERE {ALBUM_FILE}
                 ORDER BY f.creation_time DESC,f.id DESC LIMIT ?2 OFFSET ?3"
            ))?
            .query_map(params![collection_id, limit as i64, offset as i64], file_row)?
            .collect()
    }

    /// Individually archived files (the Archive section's item timeline).
    pub fn archive(&self, limit: usize, offset: usize) -> Result<Vec<File>> {
        self.0
            .prepare(&format!(
                "SELECT {FILE_COLUMNS} FROM files f WHERE {ARCHIVE_FILE}
                 ORDER BY f.creation_time DESC,f.id DESC LIMIT ?1 OFFSET ?2"
            ))?
            .query_map(params![limit as i64, offset as i64], file_row)?
            .collect()
    }

    /// Hidden files: default-hidden album members and files whose own visibility is hidden.
    pub fn hidden(&self, limit: usize, offset: usize) -> Result<Vec<File>> {
        self.0
            .prepare(&format!(
                "SELECT {FILE_COLUMNS} FROM files f WHERE {HIDDEN_FILE}
                 ORDER BY f.creation_time DESC,f.id DESC LIMIT ?1 OFFSET ?2"
            ))?
            .query_map(params![limit as i64, offset as i64], file_row)?
            .collect()
    }

    /// Trashed files, newest deletion first, one row per file; malformed legacy JSON sorts last.
    pub fn trash(&self, limit: usize, offset: usize) -> Result<Vec<TrashRow>> {
        self.0
            .prepare(
                "SELECT file_id,collection_id,file_json,collection_json,remote_json FROM (
                    SELECT t.file_id,t.collection_id,t.file_json,t.collection_json,t.remote_json,
                           ROW_NUMBER() OVER (
                               PARTITION BY t.file_id
                               ORDER BY COALESCE(CASE WHEN json_valid(t.remote_json)
                                   THEN json_extract(t.remote_json,'$.deleteBy') END,0) DESC,
                                        t.collection_id
                           ) AS rn
                    FROM trash t
                 ) WHERE rn=1
                 ORDER BY COALESCE(CASE WHEN json_valid(remote_json)
                     THEN json_extract(remote_json,'$.deleteBy') END,0) DESC,file_id DESC
                 LIMIT ?1 OFFSET ?2",
            )?
            .query_map(params![limit as i64, offset as i64], |r| {
                Ok(TrashRow {
                    file_id: r.get(0)?,
                    collection_id: r.get(1)?,
                    file_json: r.get(2)?,
                    collection_json: r.get(3)?,
                    remote_json: r.get(4)?,
                })
            })?
            .collect()
    }

    /// Albums containing the file (including its trash source), at most 1024 ids (8 KiB).
    pub fn albums_of(&self, file_id: i64) -> Result<Vec<i64>> {
        self.0
            .prepare(
                "SELECT c.id FROM collections c
                 WHERE NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id)
                   AND (EXISTS (SELECT 1 FROM memberships m
                                WHERE m.collection_id=c.id AND m.file_id=?1)
                     OR EXISTS (SELECT 1 FROM trash t
                                WHERE t.collection_id=c.id AND t.file_id=?1))
                 ORDER BY 1 LIMIT 1024",
            )?
            .query_map([file_id], |r| r.get(0))?
            .collect()
    }

    /// Whether the media lanes may decrypt this file for a library view (timeline, album,
    /// Archive, Hidden or Trash): a non-skipped membership or a trash row. Visibility is a
    /// view filter here, not access control: those views fetch their own thumbnails.
    pub fn is_available(&self, id: i64) -> Result<bool> {
        self.0
            .query_row(
                "SELECT 1 WHERE
                 EXISTS (SELECT 1 FROM trash t WHERE t.file_id=?1)
                 OR EXISTS (
                     SELECT 1 FROM files f WHERE f.id=?1
                     AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=f.id)
                     AND EXISTS (
                         SELECT 1 FROM memberships m JOIN collections c ON c.id=m.collection_id
                         WHERE m.file_id=f.id
                         AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id)
                     )
                 )",
                [id],
                |_| Ok(()),
            )
            .optional()
            .map(|r| r.is_some())
    }

    fn album_file_count(&self, collection_id: i64) -> Result<u64> {
        let count: i64 = self.0.query_row(
            &format!(
                "SELECT count(*) FROM memberships m JOIN files f ON f.id=m.file_id
                 JOIN collections c ON c.id=m.collection_id WHERE {ALBUM_FILE}"
            ),
            [collection_id],
            |r| r.get(0),
        )?;
        u64::try_from(count).map_err(|_| rusqlite::Error::InvalidQuery)
    }

    /// The album's newest (`newest = true`) or oldest file under the same predicate as
    /// [`Store::album_timeline`]; the query layer uses it when no public `coverID` applies.
    fn album_extreme(&self, collection_id: i64, newest: bool) -> Result<Option<i64>> {
        let order = if newest { "DESC" } else { "ASC" };
        self.0
            .query_row(
                &format!(
                    "SELECT f.id FROM memberships m JOIN files f ON f.id=m.file_id
                     JOIN collections c ON c.id=m.collection_id
                     WHERE {ALBUM_FILE}
                     ORDER BY f.creation_time {order},f.id {order} LIMIT 1"
                ),
                [collection_id],
                |r| r.get(0),
            )
            .optional()
    }
}

#[cfg(test)]
#[path = "store_query_tests.rs"]
mod tests;
