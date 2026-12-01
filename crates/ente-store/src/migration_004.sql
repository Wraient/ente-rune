BEGIN;
-- Updates sync could not decrypt (see ente-sync replica.rs). While a row exists the file, or
-- the collection's memberships, are not visible; a later readable update or a resync clears it.
CREATE TABLE skipped_files (
    file_id INTEGER NOT NULL,
    collection_id INTEGER NOT NULL,
    PRIMARY KEY (file_id, collection_id)
);
CREATE TABLE skipped_collections (id INTEGER PRIMARY KEY);
PRAGMA user_version=4;
COMMIT;
