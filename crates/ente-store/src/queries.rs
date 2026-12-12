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
pub(crate) const FILE_COLUMNS: &str =
    "f.id,substr(f.title,1,512),f.creation_time,f.kind,f.width,f.height,f.visibility,f.owner_id";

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
    /// Remote `ownerID` extracted from the stored file envelope; 0 when absent or malformed.
    pub owner_id: i64,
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
pub(crate) fn sql_int(value: usize) -> i64 {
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

// Evaluate only affected identities inside the page transaction. A connection-local temp
// table keeps this one query even past SQLite's bound-parameter limit; the store owns its
// connection, so no other user races on the table.
pub(crate) fn visible_ids(
    db: &Connection,
    ids: impl IntoIterator<Item = i64>,
) -> Result<std::collections::HashSet<i64>> {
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

fn collection_row(r: &rusqlite::Row<'_>) -> Result<Collection> {
    Ok(Collection {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        visibility: r.get(3)?,
        remote_json: r.get(4)?,
    })
}

pub(crate) fn file_row(r: &rusqlite::Row<'_>) -> Result<File> {
    Ok(File {
        id: r.get(0)?,
        title: r.get(1)?,
        creation_time: r.get(2)?,
        kind: r.get(3)?,
        width: r.get(4)?,
        height: r.get(5)?,
        visibility: r.get(6)?,
        owner_id: r.get(7)?,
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
                    CASE WHEN length(CAST(remote_json AS BLOB))<=?3 THEN remote_json ELSE '' END,
                    owner_id
             FROM (
                SELECT t.file_id,t.collection_id,t.file_json,t.collection_json,t.remote_json,
                       COALESCE(CAST(CASE WHEN json_valid(t.file_json)
                           THEN CASE WHEN json_type(t.file_json,'$.ownerID')='integer'
                               THEN json_extract(t.file_json,'$.ownerID') END
                           END AS INTEGER),0) AS owner_id,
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
                owner_id: r.get(5)?,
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

    /// Stored caption bytes are capped like `FileDetails` captions in `ente-sync`
    /// (`MAX_CAPTION_BYTES` there, 4096): search matches the stored prefix and a huge
    /// public-metadata caption cannot bloat every replica row.
    pub const MAX_STORED_CAPTION_BYTES: usize = 4096;
    /// Write captions (migration 007) in one transaction, optionally advancing the
    /// one-time backfill cursor or marking the backfill done in the same commit, so a
    /// crash mid-backfill resumes after the last committed batch and a finished
    /// backfill never runs again. `None` clears a caption (the file has none).
    pub fn set_captions(
        &mut self,
        captions: &[(i64, Option<String>)],
        backfill_cursor: Option<i64>,
        backfill_done: bool,
    ) -> Result<()> {
        let tx = self.0.transaction()?;
        for (id, caption) in captions {
            tx.execute(
                "UPDATE files SET caption=?2 WHERE id=?1",
                params![
                    id,
                    caption.as_ref().map(|text| {
                        let mut end = text.len().min(Self::MAX_STORED_CAPTION_BYTES);
                        while end > 0 && !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        &text[..end]
                    })
                ],
            )?;
        }
        if let Some(cursor) = backfill_cursor {
            tx.execute(
                "INSERT OR REPLACE INTO meta VALUES('caption_backfill_cursor',?)",
                [cursor.to_string()],
            )?;
        }
        if backfill_done {
            tx.execute("INSERT OR REPLACE INTO meta VALUES('caption_backfill_done','1')", [])?;
        }
        tx.commit()
    }

    /// `(cursor, done)` of the one-time caption backfill: files with `id > cursor`
    /// remain to scan until `done`; once done the backfill is never re-run.
    pub fn caption_backfill_state(&self) -> Result<(i64, bool)> {
        let cursor: Option<String> = self
            .0
            .query_row("SELECT value FROM meta WHERE key='caption_backfill_cursor'", [], |r| {
                r.get(0)
            })
            .optional()?;
        let done: Option<String> = self
            .0
            .query_row("SELECT value FROM meta WHERE key='caption_backfill_done'", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok((
            cursor.and_then(|v| v.parse().ok()).unwrap_or(0),
            done.as_deref() == Some("1"),
        ))
    }

    /// The next bounded batch of file ids the caption backfill must inspect.
    pub fn caption_backfill_ids(&self, after_id: i64, limit: usize) -> Result<Vec<i64>> {
        let mut statement = self
            .0
            .prepare("SELECT id FROM files WHERE id>?1 ORDER BY id LIMIT ?2")?;
        let rows = statement.query_map(params![after_id, sql_int(limit)], |r| r.get::<_, i64>(0))?;
        rows.collect()
    }

    /// A file's stored caption: the caption text, or `None` when the file has none
    /// (or no such row). Search matches this column; see `set_captions`.
    pub fn file_caption(&self, id: i64) -> Result<Option<String>> {
        self.0
            .query_row("SELECT caption FROM files WHERE id=?", [id], |r| r.get(0))
            .optional()
            .map(Option::flatten)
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

    /// Every collection holding this file, for resolving the one owned collection a
    /// move-to-trash item names per file (`collection.ts:786`).
    pub fn file_collections(&self, file_id: i64) -> Result<Vec<i64>> {
        let mut statement = self
            .0
            .prepare("SELECT collection_id FROM memberships WHERE file_id=? ORDER BY collection_id")?;
        let rows = statement.query_map([file_id], |r| r.get::<_, i64>(0))?;
        rows.collect()
    }

    /// A trashed file's key path only (its file and source-collection envelopes), newest
    /// deletion first. Unlike [`Store::file_envelope`] this never falls back to a
    /// membership, so restore re-wraps from the envelope the file was trashed under.
    pub fn trash_key_envelope(&self, file_id: i64) -> Result<Option<(String, String)>> {
        self.0
            .query_row(
                "SELECT file_json,collection_json FROM trash
                 WHERE file_id=?1 AND file_json IS NOT NULL AND collection_json IS NOT NULL
                 ORDER BY COALESCE(CASE WHEN json_valid(remote_json)
                     THEN json_extract(remote_json,'$.deleteBy') END,0) DESC,collection_id
                 LIMIT 1",
                [file_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
    }
}

#[cfg(test)]
#[path = "store_query_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "store_search_tests.rs"]
mod search_tests;

#[cfg(test)]
#[path = "store_trash_tests.rs"]
mod trash_tests;

#[cfg(test)]
mod owner_tests {
    use super::*;

    fn owned_file(id: i64, owner_id: i64, visibility: &str) -> FileChange {
        FileChange {
            id,
            file: Some(File {
                id,
                owner_id,
                title: "Photo".into(),
                creation_time: id,
                kind: "image".into(),
                width: None,
                height: None,
                visibility: visibility.into(),
            }),
            remote_json: format!(r#"{{"id":{id},"ownerID":{owner_id}}}"#),
        }
    }

    #[test]
    fn apply_files_persists_owner_to_timeline_and_album_reads() -> Result<()> {
        let mut db = Store::memory()?;
        db.apply_collections(
            &[(
                1,
                Some(Collection {
                    id: 1,
                    name: "Album".into(),
                    kind: "album".into(),
                    visibility: "visible".into(),
                    remote_json: "{}".into(),
                }),
            )],
            &[],
            1,
        )?;
        db.apply_files(
            1,
            &[owned_file(11, 42, "visible"), owned_file(12, 7, "archived")],
            &[],
            2,
        )?;
        let owner = |files: Vec<File>, id: i64| files.into_iter().find(|f| f.id == id).map(|f| f.owner_id);
        assert_eq!(owner(db.timeline(10, 0)?, 11), Some(42));
        assert_eq!(owner(db.album_timeline(1, false, false, 10, 0)?, 11), Some(42));
        assert_eq!(owner(db.archive(10, 0)?, 12), Some(7));
        // A later update replaces the owner, never keeps the first one.
        db.apply_files(1, &[owned_file(11, 9, "visible")], &[], 3)?;
        assert_eq!(db.timeline(10, 0)?[0].owner_id, 9);
        Ok(())
    }

    #[test]
    fn migration_006_backfills_owner_from_membership_envelopes() -> Result<()> {
        let connection = Connection::open_in_memory()?;
        for migration in [MIGRATION_1, MIGRATION_2, MIGRATION_3, MIGRATION_4, MIGRATION_5] {
            connection.execute_batch(migration)?;
        }
        connection.execute_batch(
            "INSERT INTO collections VALUES(1,'Album','album','visible','{}');
             INSERT INTO collections VALUES(2,'Album','album','visible','{}');
             INSERT INTO files VALUES(11,'x',1,'image',NULL,NULL,'visible');
             INSERT INTO files VALUES(12,'y',2,'image',NULL,NULL,'visible');
             INSERT INTO files VALUES(13,'z',3,'image',NULL,NULL,'visible');
             INSERT INTO memberships VALUES(11,1,'{\"id\":11,\"ownerID\":42}');
             INSERT INTO memberships VALUES(12,1,'{');
             INSERT INTO memberships VALUES(12,2,'{\"id\":12,\"ownerID\":43}');
             INSERT INTO memberships VALUES(13,1,'{}');",
        )?;
        let db = Store::from_connection(connection)?;
        let version: i64 = db.0.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 7);
        let owners: Vec<(i64, i64)> = db.timeline(10, 0)?.into_iter().map(|f| (f.id, f.owner_id)).collect();
        // The malformed first membership (12, collection 1) does not shadow the
        // valid owner in collection 2; the ownerless envelope (13) stays unknown.
        assert_eq!(owners, [(13, 0), (12, 43), (11, 42)]);
        Ok(())
    }

    #[test]
    fn trash_rows_carry_owner_from_the_file_envelope() -> Result<()> {
        let mut db = Store::memory()?;
        db.apply_trash(
            &[TrashChange {
                id: 33,
                collection_id: 1,
                removed: false,
                remote_json: r#"{"file":{"id":33},"deleteBy":99}"#.into(),
                file_json: Some(r#"{"id":33,"ownerID":42}"#.into()),
                collection_json: Some("{}".into()),
            }],
            1,
        )?;
        let rows = db.trash(10, 0)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].owner_id, 42);
        // A non-integer ownerID is malformed, never cast into an invented owner
        // (the same integer-only rule as migration 006).
        db.apply_trash(
            &[TrashChange {
                id: 34,
                collection_id: 1,
                removed: false,
                remote_json: r#"{"file":{"id":34},"deleteBy":98}"#.into(),
                file_json: Some(r#"{"id":34,"ownerID":"42"}"#.into()),
                collection_json: Some("{}".into()),
            }],
            2,
        )?;
        let owners: Vec<(i64, i64)> = db.trash(10, 0)?.into_iter().map(|r| (r.file_id, r.owner_id)).collect();
        assert_eq!(owners, [(33, 42), (34, 0)]);
        assert_eq!(db.file_collections(33)?, Vec::<i64>::new());
        assert!(db.trash_key_envelope(33)?.is_some());
        Ok(())
    }
}
