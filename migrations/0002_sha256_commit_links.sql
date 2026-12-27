-- Commit links may hold a SHA-256 commit ID (64 characters) as well as SHA-1 (40).
-- SQLite cannot alter a CHECK in place, so the table is rebuilt. Row ids are kept: events refer to them.
CREATE TABLE links_new (
  id             INTEGER PRIMARY KEY,
  task_id        INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  provider       TEXT NOT NULL DEFAULT 'github',
  kind           TEXT NOT NULL CHECK (kind IN ('issue','pr','commit','url')),
  repo           TEXT,                       -- 'owner/repo'; required except for kind = 'url'
  external_id    TEXT NOT NULL,              -- issue/PR number, full lowercase commit SHA (40 or 64 chars), or URL
  url            TEXT,
  external_title TEXT,                       -- mirrored from GitHub, read-only
  external_state TEXT,                       -- open | closed | merged | ...
  etag           TEXT,                       -- for conditional polling of this item
  synced_at      TEXT,
  source         TEXT NOT NULL DEFAULT 'manual'
                 CHECK (source IN ('manual','pr_body','trailer','branch')), -- how the link was made
  dismissed_at   TEXT,                       -- user removed an auto link; never recreate it
  CHECK (kind = 'url' OR repo IS NOT NULL),
  CHECK (kind <> 'commit' OR (length(external_id) IN (40, 64) AND external_id NOT GLOB '*[^0-9a-f]*'))
);
INSERT INTO links_new (id, task_id, provider, kind, repo, external_id, url, external_title,
                       external_state, etag, synced_at, source, dismissed_at)
  SELECT id, task_id, provider, kind, repo, external_id, url, external_title,
         external_state, etag, synced_at, source, dismissed_at
    FROM links;
DROP TABLE links;
ALTER TABLE links_new RENAME TO links;
-- A PR may reference several tasks (Closes CAT-1, CAT-2), so uniqueness is per task. An expression
-- index rather than a table UNIQUE constraint, because UNIQUE treats NULL repos as distinct.
CREATE UNIQUE INDEX idx_links_unique   ON links(task_id, provider, kind, coalesce(repo, ''), external_id);
CREATE INDEX        idx_links_external ON links(provider, kind, repo, external_id);
