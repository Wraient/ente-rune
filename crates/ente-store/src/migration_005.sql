BEGIN;
-- A trashed file has usually lost its memberships, so the trash row must carry the file
-- and collection envelopes for the key path (official `savedTrashItemCollectionKeys`:
-- "trash can outlive its collection", web/packages/new/photos/services/trash.ts).
ALTER TABLE trash ADD COLUMN file_json TEXT;
ALTER TABLE trash ADD COLUMN collection_json TEXT;
-- Backfill rows written before this migration from the stored trash entry and the
-- collection that still exists. A malformed entry leaves NULL (the page fails closed for
-- that item) instead of aborting the migration; a missing collection leaves NULL too.
UPDATE trash SET file_json = CASE
    WHEN json_valid(remote_json) THEN json_extract(remote_json, '$.file')
    ELSE NULL
END;
UPDATE trash SET collection_json = (
    SELECT c.remote_json FROM collections c WHERE c.id = trash.collection_id
);
PRAGMA user_version=5;
COMMIT;
