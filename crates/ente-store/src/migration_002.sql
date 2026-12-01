BEGIN;
-- Album removal cascades memberships by collection_id; the primary key leads with file_id.
CREATE INDEX memberships_collection ON memberships(collection_id);
PRAGMA user_version=2;
COMMIT;
