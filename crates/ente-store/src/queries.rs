//! SQL-only replica reads (no crypto); `ente-sync` decrypts the envelopes these return.
use super::*;
use crate::file_name_order::FILE_NAME_COLLATION;
use rusqlite::{OptionalExtension, Result, params};

/// Files one album view shows (`m`, `f`, `c` joins). `hidden_view` is the SQL condition under
/// which the view may show members of hidden collections: a visible or archived album excludes
/// members of ANY hidden collection (official `isHiddenCollection`, collection.ts:1293); a
/// hidden album's own view is allowed to show its members. Trashed, skipped and
/// skipped-collection rows never count. Own file visibility does not filter the album view:
/// archived files stay in their album (album-files.ts:48-54).
fn album_file(hidden_view: &str) -> String {
    format!(
        "m.collection_id=?1
    AND NOT EXISTS (SELECT 1 FROM trash t WHERE t.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id)
    AND ({hidden_view} OR NOT EXISTS (
        SELECT 1 FROM memberships h JOIN collections hc ON hc.id=h.collection_id
        WHERE h.file_id=f.id AND (hc.visibility='hidden' OR hc.kind='defaultHidden')))"
    )
}

/// The album's own view: whether hidden members show follows the album's current visibility.
const OWN_VIEW: &str = "c.visibility='hidden'";

/// The Archive pseudo timeline: own visibility archived, not a member of ANY hidden
/// collection, with a non-skipped membership (official `deriveArchiveItemsFiles`).
const ARCHIVE_FILE: &str = "f.visibility='archived'
    AND NOT EXISTS (SELECT 1 FROM trash t WHERE t.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM memberships h JOIN collections hc ON hc.id=h.collection_id
     WHERE h.file_id=f.id AND (hc.visibility='hidden' OR hc.kind='defaultHidden'))
    AND EXISTS (SELECT 1 FROM memberships m JOIN collections c ON c.id=m.collection_id
     WHERE m.file_id=f.id
     AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id))";

/// Hidden items: default-hidden album members plus files whose own visibility is hidden
/// (legacy clients wrote that without moving the file), never trashed or skipped.
const HIDDEN_FILE: &str = "NOT EXISTS (SELECT 1 FROM trash t WHERE t.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=f.id)
    AND (f.visibility='hidden' OR EXISTS (
        SELECT 1 FROM memberships h JOIN collections hc ON hc.id=h.collection_id
        WHERE h.file_id=f.id AND hc.kind='defaultHidden'
        AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=hc.id)))
    AND EXISTS (SELECT 1 FROM memberships m JOIN collections c ON c.id=m.collection_id
     WHERE m.file_id=f.id
     AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id))";

/// The All pseudo timeline: own-visible only, not in an archived or hidden collection, not
/// trashed or skipped. Own-hidden files belong to Hidden, never All (official allSectionFiles).
const ALL_FILE: &str = "f.visibility='visible'
    AND NOT EXISTS (SELECT 1 FROM trash t WHERE t.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=f.id)
    AND NOT EXISTS (SELECT 1 FROM memberships h JOIN collections hc ON hc.id=h.collection_id
     WHERE h.file_id=f.id AND (hc.visibility='hidden' OR hc.kind='defaultHidden'))
    AND NOT EXISTS (SELECT 1 FROM memberships a JOIN collections ac ON ac.id=a.collection_id
     WHERE a.file_id=f.id AND ac.visibility='archived')
    AND EXISTS (SELECT 1 FROM memberships m JOIN collections c ON c.id=m.collection_id
     WHERE m.file_id=f.id
     AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id))";

/// Titles are cut to 512 characters (at most 2 KiB) in SQL, so a huge stored title is never
/// copied out; `ente-sync` then caps it to 512 bytes.
const FILE_COLUMNS: &str = "f.id,substr(f.title,1,512),f.creation_time,f.kind,f.width,f.height,f.visibility";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumStats {
    pub file_count: u64,
    pub newest: Option<i64>,
    pub oldest: Option<i64>,
    /// Whether `cover_id` was passed and is one of the album view's files, read in the same
    /// statement as the counts so a summary never mixes two store states.
    pub contains_cover: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PseudoStats {
    pub all_count: u64,
    pub all_latest: Option<i64>,
    pub archive_count: u64,
    pub archive_latest: Option<i64>,
    pub hidden_count: u64,
    pub hidden_latest: Option<i64>,
}

/// One trashed file. The envelope columns are the key path after memberships are gone
/// (`None` only for an unrecoverable legacy row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashRow {
    pub file_id: i64,
    pub collection_id: i64,
    pub file_json: Option<String>,
    pub collection_json: Option<String>,
    pub remote_json: String,
}

/// Largest stored envelope a list read copies out; a larger one is projected as absent, so the
/// row stays countable (paging progresses) but is skipped as unreadable.
pub const MAX_RECORD_BYTES: i64 = 1 << 20;
/// Input bytes one list read copies out of SQLite before it stops early. The first row always
/// counts, so peak input is this plus one row (at most three envelopes and a 2 KiB name).
pub const MAX_READ_BYTES: usize = 4 << 20;

/// A pagination value for SQLite without wrapping: an offset past `i64::MAX` is past the end,
/// and a limit past it means every row, exactly what the `usize` asked for.
fn sql_int(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Collects rows until their input bytes would pass `MAX_READ_BYTES`, always keeping the first.
/// Returns whether a row was left unread.
fn read_bounded<T>(rows: impl Iterator<Item = Result<T>>, size: impl Fn(&T) -> usize) -> Result<(Vec<T>, bool)> {
    let mut out = Vec::new();
    let mut bytes = 0usize;
    for row in rows {
        let row = row?;
        let len = size(&row);
        if !out.is_empty() && bytes.saturating_add(len) > MAX_READ_BYTES {
            return Ok((out, true));
        }
        bytes = bytes.saturating_add(len);
        out.push(row);
    }
    Ok((out, false))
}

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
        owner_id: 0,
    })
}

impl Store {
    /// Collections for one Albums section: `"visible"`, `"archived"` or `"hidden"`, with
    /// real offset paging. Hidden sections include user-hidden albums and the default-hidden
    /// album; normal sections never do. Bounded by `MAX_READ_BYTES` (the flag says rows were
    /// left unread); names are cut to 512 characters and an envelope over `MAX_RECORD_BYTES`
    /// comes back empty.
    pub fn albums(&self, section: &str, limit: usize, offset: usize) -> Result<(Vec<Collection>, bool)> {
        let mut statement = self.0.prepare(
            "SELECT c.id,substr(c.name,1,512),c.kind,c.visibility,
                    CASE WHEN length(CAST(c.remote_json AS BLOB))<=?4 THEN c.remote_json ELSE '' END
             FROM collections c
             WHERE c.visibility=?1
               AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id)
             ORDER BY c.id LIMIT ?2 OFFSET ?3",
        )?;
        let rows = statement.query_map(
            params![section, sql_int(limit), sql_int(offset), MAX_RECORD_BYTES],
            collection_row,
        )?;
        read_bounded(rows, |c| c.name.len() + c.kind.len() + c.remote_json.len())
    }

    pub fn collection(&self, id: i64) -> Result<Option<Collection>> {
        self.0
            .query_row(
                "SELECT id,name,kind,visibility,remote_json FROM collections WHERE id=?",
                [id],
                collection_row,
            )
            .optional()
    }

    /// Count, newest, oldest and (when `cover_id` is set) whether that file is in the album
    /// view, all in one statement. `hidden_section` is the section the album was listed in,
    /// not its current visibility: an album hidden by sync after a Normal page was read must
    /// still exclude hidden-collection members, so a Normal cover never reveals one.
    pub fn album_stats(&self, collection_id: i64, cover_id: Option<i64>, hidden_section: bool) -> Result<AlbumStats> {
        let album_file = album_file("?3");
        self.0.query_row(
            &format!(
                "SELECT
                       (SELECT count(*) FROM memberships m JOIN files f ON f.id=m.file_id
                        JOIN collections c ON c.id=m.collection_id WHERE {album_file}),
                       (SELECT f.id FROM memberships m JOIN files f ON f.id=m.file_id
                        JOIN collections c ON c.id=m.collection_id WHERE {album_file}
                        ORDER BY f.creation_time DESC,f.id DESC LIMIT 1),
                       (SELECT f.id FROM memberships m JOIN files f ON f.id=m.file_id
                        JOIN collections c ON c.id=m.collection_id WHERE {album_file}
                        ORDER BY f.creation_time ASC,f.id ASC LIMIT 1),
                       EXISTS (SELECT 1 FROM memberships m JOIN files f ON f.id=m.file_id
                        JOIN collections c ON c.id=m.collection_id
                        WHERE {album_file} AND m.file_id=?2)"
            ),
            params![collection_id, cover_id.unwrap_or(-1), hidden_section],
            |r| {
                let count: i64 = r.get(0)?;
                Ok(AlbumStats {
                    file_count: u64::try_from(count).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    newest: r.get(1)?,
                    oldest: r.get(2)?,
                    contains_cover: r.get::<_, i64>(3)? != 0,
                })
            },
        )
    }

    pub fn album_contains(&self, collection_id: i64, file_id: i64) -> Result<bool> {
        let album_file = album_file(OWN_VIEW);
        self.0
            .query_row(
                &format!(
                    "SELECT 1 FROM memberships m JOIN files f ON f.id=m.file_id
                     JOIN collections c ON c.id=m.collection_id
                     WHERE {album_file} AND m.file_id=?2"
                ),
                params![collection_id, file_id],
                |_| Ok(()),
            )
            .optional()
            .map(|r| r.is_some())
    }

    /// One album's timeline. `file_name` selects the official `sortBy == "fileName"` order
    /// (numeric, case- and accent-insensitive title, ascending id tie-break, as
    /// `web/packages/media/collection-sort.ts:9-27`); otherwise creation time with id tie-break.
    pub fn album_timeline(
        &self,
        collection_id: i64,
        file_name: bool,
        asc: bool,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<File>> {
        let dir = if asc { "ASC" } else { "DESC" };
        let album_file = album_file(OWN_VIEW);
        let order = if file_name {
            format!("f.title COLLATE {FILE_NAME_COLLATION} {dir},f.id ASC")
        } else {
            format!("f.creation_time {dir},f.id {dir}")
        };
        self.0
            .prepare(&format!(
                "SELECT {FILE_COLUMNS} FROM memberships m JOIN files f ON f.id=m.file_id
                 JOIN collections c ON c.id=m.collection_id
                 WHERE {album_file}
                 ORDER BY {order} LIMIT ?2 OFFSET ?3"
            ))?
            .query_map(params![collection_id, sql_int(limit), sql_int(offset)], file_row)?
            .collect()
    }

    pub fn archive(&self, limit: usize, offset: usize) -> Result<Vec<File>> {
        self.0
            .prepare(&format!(
                "SELECT {FILE_COLUMNS} FROM files f WHERE {ARCHIVE_FILE}
                 ORDER BY f.creation_time DESC,f.id DESC LIMIT ?1 OFFSET ?2"
            ))?
            .query_map(params![sql_int(limit), sql_int(offset)], file_row)?
            .collect()
    }

    pub fn hidden(&self, limit: usize, offset: usize) -> Result<Vec<File>> {
        self.0
            .prepare(&format!(
                "SELECT {FILE_COLUMNS} FROM files f WHERE {HIDDEN_FILE}
                 ORDER BY f.creation_time DESC,f.id DESC LIMIT ?1 OFFSET ?2"
            ))?
            .query_map(params![sql_int(limit), sql_int(offset)], file_row)?
            .collect()
    }

    /// Total keyed files and a bounded raw page, read under the caller's one store guard so
    /// the count and page describe the same snapshot. `scan` bounds raw rows inspected per
    /// request independently of how many decrypt successfully.
    pub fn trash_page(&self, offset: usize, scan: usize) -> Result<(u64, Vec<TrashRow>)> {
        let total = self.trash_total()?;
        let rows = self.trash(scan, offset)?;
        Ok((total, rows))
    }

    /// Keyed trash rows, newest deletion first, one row per file. Rows missing either
    /// envelope are not returned, so a keyed lower-ranked row can never be hidden behind an
    /// unreadable higher-ranked one, and LIMIT/OFFSET pages over usable rows only. A skipped
    /// file is never listed (the same rule as `is_available`). This order is the page
    /// contract: callers deliver rows in it. Bounded by `MAX_READ_BYTES`; an envelope over
    /// `MAX_RECORD_BYTES` comes back as `None`, so the row is consumed as unreadable.
    pub fn trash(&self, limit: usize, offset: usize) -> Result<Vec<TrashRow>> {
        let mut statement = self.0.prepare(
            "SELECT file_id,collection_id,
                    CASE WHEN length(CAST(file_json AS BLOB))<=?3 THEN file_json END,
                    CASE WHEN length(CAST(collection_json AS BLOB))<=?3 THEN collection_json END,
                    CASE WHEN length(CAST(remote_json AS BLOB))<=?3 THEN remote_json ELSE '' END
             FROM (
                SELECT t.file_id,t.collection_id,t.file_json,t.collection_json,t.remote_json,
                       ROW_NUMBER() OVER (
                           PARTITION BY t.file_id
                           ORDER BY (t.file_json IS NOT NULL AND t.collection_json IS NOT NULL) DESC,
                                    COALESCE(CASE WHEN json_valid(t.remote_json)
                                        THEN json_extract(t.remote_json,'$.deleteBy') END,0) DESC,
                                    t.collection_id
                       ) AS rn
                FROM trash t
                WHERE NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=t.file_id)
             ) WHERE rn=1 AND file_json IS NOT NULL AND collection_json IS NOT NULL
             ORDER BY COALESCE(CASE WHEN json_valid(remote_json)
                 THEN json_extract(remote_json,'$.deleteBy') END,0) DESC,file_id DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = statement.query_map(params![sql_int(limit), sql_int(offset), MAX_RECORD_BYTES], |r| {
            Ok(TrashRow {
                file_id: r.get(0)?,
                collection_id: r.get(1)?,
                file_json: r.get(2)?,
                collection_json: r.get(3)?,
                remote_json: r.get(4)?,
            })
        })?;
        let size = |row: &TrashRow| {
            row.file_json.as_ref().map_or(0, String::len)
                + row.collection_json.as_ref().map_or(0, String::len)
                + row.remote_json.len()
        };
        Ok(read_bounded(rows, size)?.0)
    }

    pub fn trash_total(&self) -> Result<u64> {
        let count: i64 = self.0.query_row(
            "SELECT count(DISTINCT file_id) FROM trash t
             WHERE file_json IS NOT NULL AND collection_json IS NOT NULL
               AND NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=t.file_id)",
            [],
            |r| r.get(0),
        )?;
        u64::try_from(count).map_err(|_| rusqlite::Error::InvalidQuery)
    }

    /// Pseudocollection counts and newest ids; one statement for the Albums sidebar.
    pub fn pseudo_stats(&self) -> Result<PseudoStats> {
        self.0.query_row(
            &format!(
                "SELECT
                   (SELECT count(*) FROM files f WHERE {ALL_FILE}),
                   (SELECT f.id FROM files f WHERE {ALL_FILE}
                    ORDER BY f.creation_time DESC,f.id DESC LIMIT 1),
                   (SELECT count(*) FROM files f WHERE {ARCHIVE_FILE}),
                   (SELECT f.id FROM files f WHERE {ARCHIVE_FILE}
                    ORDER BY f.creation_time DESC,f.id DESC LIMIT 1),
                   (SELECT count(*) FROM files f WHERE {HIDDEN_FILE}),
                   (SELECT f.id FROM files f WHERE {HIDDEN_FILE}
                    ORDER BY f.creation_time DESC,f.id DESC LIMIT 1)"
            ),
            [],
            |r| {
                let count = |value: i64| u64::try_from(value).unwrap_or(0);
                Ok(PseudoStats {
                    all_count: count(r.get(0)?),
                    all_latest: r.get(1)?,
                    archive_count: count(r.get(2)?),
                    archive_latest: r.get(3)?,
                    hidden_count: count(r.get(4)?),
                    hidden_latest: r.get(5)?,
                })
            },
        )
    }

    /// Non-hidden albums that still contain this file. Hidden and trash memberships are not
    /// leaked into FileDetails; at most 1,024 ids (an 8 KiB answer). While a trash row remains
    /// (sync commits a restore's membership before it removes that row) the file is still
    /// trash, so it reports no albums.
    pub fn albums_of(&self, file_id: i64) -> Result<Vec<i64>> {
        self.0
            .prepare(
                "SELECT c.id FROM collections c
                 WHERE c.visibility<>'hidden' AND c.kind<>'defaultHidden'
                   AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id)
                   AND EXISTS (SELECT 1 FROM memberships m
                               WHERE m.collection_id=c.id AND m.file_id=?1)
                   AND NOT EXISTS (SELECT 1 FROM trash t WHERE t.file_id=?1)
                 ORDER BY 1 LIMIT 1024",
            )?
            .query_map([file_id], |r| r.get(0))?
            .collect()
    }

    /// Every `(collection_id, encrypted file envelope)` membership of a file, for
    /// upload dedupe seeding: the caller opens each envelope under that
    /// collection's key and compares the decrypted identity. Trashed files have
    /// no memberships and return empty.
    pub fn file_memberships(&self, file_id: i64) -> Result<Vec<(i64, String)>> {
        self.0
            .prepare(
                "SELECT m.collection_id, m.remote_json FROM memberships m
                 WHERE m.file_id=?1 ORDER BY m.collection_id LIMIT 1024",
            )?
            .query_map([file_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    /// Media lanes may decrypt a file for a library view (timeline, album, Archive, Hidden or
    /// Trash): it must not be skipped, and must have a trash row or a non-skipped membership.
    pub fn is_available(&self, id: i64) -> Result<bool> {
        self.0
            .query_row(
                "SELECT 1 WHERE
                 NOT EXISTS (SELECT 1 FROM skipped_files s WHERE s.file_id=?1)
                 AND (
                     EXISTS (SELECT 1 FROM trash t WHERE t.file_id=?1)
                     OR EXISTS (
                         SELECT 1 FROM files f WHERE f.id=?1
                         AND EXISTS (
                             SELECT 1 FROM memberships m JOIN collections c ON c.id=m.collection_id
                             WHERE m.file_id=f.id
                             AND NOT EXISTS (SELECT 1 FROM skipped_collections k WHERE k.id=c.id)
                         )
                     )
                 )",
                [id],
                |_| Ok(()),
            )
            .optional()
            .map(|r| r.is_some())
    }

    /// A file's encrypted envelope and the matching collection's encrypted key. A trashed
    /// file has no membership left, so its trash row carries both from when it was trashed.
    pub fn file_envelope(&self, id: i64) -> Result<Option<(String, String)>> {
        let member = self
            .0
            .query_row(
                "SELECT m.remote_json,c.remote_json FROM memberships m
                 JOIN collections c ON c.id=m.collection_id WHERE m.file_id=? LIMIT 1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if member.is_some() {
            return Ok(member);
        }
        self.0
            .query_row(
                "SELECT file_json,collection_json FROM trash
                 WHERE file_id=?1 AND file_json IS NOT NULL AND collection_json IS NOT NULL
                 ORDER BY COALESCE(CASE WHEN json_valid(remote_json)
                     THEN json_extract(remote_json,'$.deleteBy') END,0) DESC,collection_id
                 LIMIT 1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
    }
}

#[cfg(test)]
#[path = "store_query_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "store_trash_tests.rs"]
mod trash_tests;
