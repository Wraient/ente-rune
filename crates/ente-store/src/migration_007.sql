BEGIN;
-- Searchable caption from public magic metadata (`caption`, vendor/ente/photos
-- files.rs:27,185). New rows are filled during sync; pre-existing rows stay NULL
-- until ente-sync's one-time backfill decrypts their retained envelopes (per-
-- collection diff cursors never resend unchanged files). NULL also means "no
-- caption": the backfill cursor, not nullness, tracks progress.
ALTER TABLE files ADD COLUMN caption TEXT;
-- Search pages and kind counts walk files(kind, newest first); the timeline index
-- alone cannot serve a kind-filtered page without scanning every file first.
CREATE INDEX files_kind_order ON files(kind,creation_time DESC,id DESC);
PRAGMA user_version=7;
COMMIT;
