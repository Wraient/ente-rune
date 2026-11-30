BEGIN;
CREATE TABLE collections (
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL,
    visibility TEXT NOT NULL, remote_json TEXT NOT NULL
);
CREATE TABLE files (
    id INTEGER PRIMARY KEY, title TEXT NOT NULL, creation_time INTEGER NOT NULL,
    kind TEXT NOT NULL, width INTEGER, height INTEGER, visibility TEXT NOT NULL
);
CREATE INDEX timeline_order ON files(creation_time DESC,id DESC);
CREATE TABLE memberships (
    file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    collection_id INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    remote_json TEXT NOT NULL, PRIMARY KEY(file_id,collection_id)
);
CREATE TABLE cursors (scope TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TABLE trash (
    file_id INTEGER NOT NULL, collection_id INTEGER NOT NULL,
    remote_json TEXT NOT NULL, PRIMARY KEY(file_id,collection_id)
);
PRAGMA user_version=1;
COMMIT;
