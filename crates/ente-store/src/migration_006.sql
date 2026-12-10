BEGIN;
-- Remote owner per file row (official file `ownerID`), backfilled from the stored
-- membership envelopes so rows synced before this column keep their owner without a
-- resync: unchanged-cursor rows are never re-read, so a fill-on-next-sync would leave
-- them at 0 and owner-filtered selections would drop owned files. Only an integer
-- ownerID counts: a malformed or ownerless envelope is skipped (a later membership
-- with a valid owner still wins) and otherwise leaves 0 (unknown), never an invented
-- owner. The nested CASE evaluates in order, so json_type never sees malformed JSON
-- (SQLite does not guarantee AND evaluation order).
ALTER TABLE files ADD COLUMN owner_id INTEGER NOT NULL DEFAULT 0;
UPDATE files SET owner_id = COALESCE((
    SELECT CAST(json_extract(m.remote_json, '$.ownerID') AS INTEGER)
    FROM memberships m
    WHERE m.file_id = files.id
      AND (CASE WHEN json_valid(m.remote_json)
           THEN json_type(m.remote_json, '$.ownerID') END) = 'integer'
    ORDER BY m.collection_id LIMIT 1
), 0);
PRAGMA user_version=6;
COMMIT;
