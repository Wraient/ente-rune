BEGIN;
-- Records which endpoint and account the replica belongs to.
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
PRAGMA user_version=3;
COMMIT;
