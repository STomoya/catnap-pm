-- Personal project management app: SQLite schema (v1)
-- Per-connection pragmas (foreign_keys is NOT persistent, set it on every connection):
--   PRAGMA foreign_keys = ON;
--   PRAGMA busy_timeout = 5000;
--   PRAGMA synchronous = NORMAL;
--   PRAGMA temp_store = MEMORY;   -- the Docker image has a read-only root filesystem and no /tmp
-- Persistent (set once):
--   PRAGMA journal_mode = WAL;
--
-- Conventions
--   * Dates: 'YYYY-MM-DD' text. Timestamps: ISO-8601 UTC text, e.g. 2026-12-02T09:30:00.000Z
--   * Soft delete via archived_at (projects: status = 'archived'); never DELETE tasks from application code.
--   * Dependency cycle detection, parent-cycle checks, and date shifting live in the core layer, not here.
--   * Every write transaction must start with BEGIN IMMEDIATE (never a deferred BEGIN that later
--     upgrades to a write); busy_timeout does not rescue a failed read-to-write upgrade.
--   * Keep the database file on local disk. Never on NFS/SMB or a synced folder: they break the
--     file locking and shared memory that WAL mode needs.

CREATE TABLE schema_migrations (
  version     INTEGER PRIMARY KEY,
  applied_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

-- Users. v1 has exactly one row, seeded at the end of this file; there is no UI or CLI to add more.
-- The table exists so that tokens, sessions, and personal data (notes, saved filters) already belong
-- to a user, which makes later multi-user support (one organization) additive. Task assignees,
-- per-project membership, and who-wrote-what columns are deliberately not here yet (SPEC section 4).
-- Users are never deleted, only disabled (disabled_at). AUTOINCREMENT guarantees an id is never reused,
-- so references to a user (notes, tokens, sessions, saved filters, later events.actor_user_id) can never
-- point to a different person.
CREATE TABLE users (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  username      TEXT NOT NULL UNIQUE COLLATE NOCASE CHECK (length(username) BETWEEN 1 AND 40 AND username NOT GLOB '*[^A-Za-z0-9_-]*'),
  password_hash TEXT,                        -- argon2id; NULL until `catnap set-password` runs, which disables login
  timezone      TEXT NOT NULL DEFAULT 'system',  -- IANA name or 'system'; defines "today" for this user (SPEC section 5.1a)
  role          TEXT NOT NULL DEFAULT 'admin' CHECK (role IN ('admin','member')),
  created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  disabled_at   TEXT
);

-- Projects are archived with status = 'archived'; there is no archived_at column.
CREATE TABLE projects (
  id           INTEGER PRIMARY KEY,
  key          TEXT NOT NULL UNIQUE CHECK (key GLOB '[A-Z][A-Z0-9]*' AND length(key) BETWEEN 2 AND 10),
  name         TEXT NOT NULL,
  description  TEXT NOT NULL DEFAULT '',
  status       TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','paused','archived')),
  default_repo TEXT,                         -- 'owner/repo', used by GitHub sync
  next_seq     INTEGER NOT NULL DEFAULT 1,   -- allocator for task keys (CAT-1, CAT-2, ...)
  created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  meta         TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(meta))
);

CREATE TABLE tasks (
  id               INTEGER PRIMARY KEY,
  project_id       INTEGER NOT NULL REFERENCES projects(id),
  seq              INTEGER NOT NULL,         -- human key = projects.key || '-' || seq
  parent_id        INTEGER REFERENCES tasks(id),  -- same project (trigger below); no cycles (core)
  title            TEXT NOT NULL CHECK (length(title) > 0),
  body             TEXT NOT NULL DEFAULT '', -- markdown
  status           TEXT NOT NULL DEFAULT 'todo'
                   CHECK (status IN ('backlog','todo','doing','blocked','done','cancelled')), -- backlog = not yet committed to
  priority         INTEGER NOT NULL DEFAULT 2 CHECK (priority BETWEEN 0 AND 4), -- 0 urgent .. 4 lowest
  sort_order       REAL NOT NULL DEFAULT 0,  -- fractional ordering for drag-and-drop
  is_milestone     INTEGER NOT NULL DEFAULT 0 CHECK (is_milestone IN (0,1)),

  start_date       TEXT CHECK (start_date IS NULL OR date(start_date) IS start_date),
  due_date         TEXT CHECK (due_date   IS NULL OR date(due_date) IS due_date),
  baseline_start   TEXT CHECK (baseline_start IS NULL OR date(baseline_start) IS baseline_start),
  baseline_end     TEXT CHECK (baseline_end   IS NULL OR date(baseline_end) IS baseline_end),
  estimate_minutes INTEGER CHECK (estimate_minutes IS NULL OR estimate_minutes >= 0),
  actual_minutes   INTEGER NOT NULL DEFAULT 0 CHECK (actual_minutes >= 0),

  recurrence       TEXT,                     -- RRULE string; unused in v1

  revision         INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1), -- optimistic lock; core does
                                             -- UPDATE ... SET revision = revision + 1 WHERE id = ? AND revision = ?

  created_by       TEXT NOT NULL DEFAULT 'me', -- 'me' | 'agent:<token-name>' | 'github'
  created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  completed_at     TEXT,
  archived_at      TEXT,                     -- a cascade gives a parent and its descendants the same value (SPEC section 4)
  meta             TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(meta)), -- escape hatch for custom fields

  UNIQUE (project_id, seq),
  CHECK (parent_id IS NULL OR parent_id <> id),
  CHECK (start_date IS NULL OR due_date IS NULL OR start_date <= due_date)
);
CREATE INDEX idx_tasks_project_status ON tasks(project_id, status) WHERE archived_at IS NULL;
CREATE INDEX idx_tasks_parent         ON tasks(parent_id);
CREATE INDEX idx_tasks_due            ON tasks(due_date) WHERE due_date IS NOT NULL AND archived_at IS NULL;
CREATE INDEX idx_tasks_start          ON tasks(start_date) WHERE start_date IS NOT NULL AND archived_at IS NULL;

-- A subtask must be in its parent's project.
CREATE TRIGGER tasks_parent_same_project_ins BEFORE INSERT ON tasks
WHEN new.parent_id IS NOT NULL AND (SELECT project_id FROM tasks WHERE id = new.parent_id) IS NOT new.project_id
BEGIN SELECT RAISE(ABORT, 'a subtask must be in the same project as its parent'); END;
CREATE TRIGGER tasks_parent_same_project_upd BEFORE UPDATE OF parent_id, project_id ON tasks
WHEN new.parent_id IS NOT NULL AND (SELECT project_id FROM tasks WHERE id = new.parent_id) IS NOT new.project_id
BEGIN SELECT RAISE(ABORT, 'a subtask must be in the same project as its parent'); END;

CREATE TABLE dependencies (
  task_id       INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  depends_on_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  type          TEXT NOT NULL DEFAULT 'finish_to_start'
                CHECK (type IN ('finish_to_start','start_to_start','finish_to_finish','start_to_finish')),
  lag_days      INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (task_id, depends_on_id),
  CHECK (task_id <> depends_on_id)
);
CREATE INDEX idx_dependencies_reverse ON dependencies(depends_on_id);

CREATE TABLE labels (
  id    INTEGER PRIMARY KEY,
  name  TEXT NOT NULL UNIQUE COLLATE NOCASE,
  color TEXT CHECK (color IS NULL OR color GLOB '#[0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F]')
);

CREATE TABLE task_labels (
  task_id  INTEGER NOT NULL REFERENCES tasks(id)  ON DELETE CASCADE,
  label_id INTEGER NOT NULL REFERENCES labels(id) ON DELETE CASCADE,
  PRIMARY KEY (task_id, label_id)
);
CREATE INDEX idx_task_labels_label ON task_labels(label_id);

CREATE TABLE comments (
  id         INTEGER PRIMARY KEY,
  task_id    INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  body       TEXT NOT NULL,                  -- markdown
  author     TEXT NOT NULL DEFAULT 'me',
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX idx_comments_task ON comments(task_id, created_at);

-- Generic external links; a task may link to several issues/PRs/commits.
CREATE TABLE links (
  id             INTEGER PRIMARY KEY,
  task_id        INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  provider       TEXT NOT NULL DEFAULT 'github',
  kind           TEXT NOT NULL CHECK (kind IN ('issue','pr','commit','url')),
  repo           TEXT,                       -- 'owner/repo'; required except for kind = 'url'
  external_id    TEXT NOT NULL,              -- issue/PR number, full 40-char lowercase commit SHA, or URL
  url            TEXT,
  external_title TEXT,                       -- mirrored from GitHub, read-only
  external_state TEXT,                       -- open | closed | merged | ...
  etag           TEXT,                       -- for conditional polling of this item
  synced_at      TEXT,
  source         TEXT NOT NULL DEFAULT 'manual'
                 CHECK (source IN ('manual','pr_body','trailer','branch')), -- how the link was made
  dismissed_at   TEXT,                       -- user removed an auto link; never recreate it
  CHECK (kind = 'url' OR repo IS NOT NULL),
  CHECK (kind <> 'commit' OR (length(external_id) = 40 AND external_id NOT GLOB '*[^0-9a-f]*'))
);
-- A PR may reference several tasks (Closes CAT-1, CAT-2), so uniqueness is per task. An expression
-- index rather than a table UNIQUE constraint, because UNIQUE treats NULL repos as distinct.
CREATE UNIQUE INDEX idx_links_unique   ON links(task_id, provider, kind, coalesce(repo, ''), external_id);
CREATE INDEX        idx_links_external ON links(provider, kind, repo, external_id);

-- Per-repo polling state, so the worker can discover new and changed PRs/issues cheaply (SPEC section 9).
CREATE TABLE sync_cursors (
  repo                 TEXT PRIMARY KEY CHECK (repo GLOB '*/*'),  -- 'owner/repo'
  etag                 TEXT,                -- ETag of the last issues-list response (If-None-Match)
  last_polled_at       TEXT,
  last_seen_updated_at TEXT,                -- high-water mark: newest PR/issue updated_at processed; used as `since`
  failures             INTEGER NOT NULL DEFAULT 0,
  backoff_until        TEXT,
  last_error           TEXT
);

-- Filters stored as a JSON query object shared by the UI and MCP list_tasks(filter).
-- A stored query may not contain `saved_filter` (core rejects it), so references never chain.
CREATE TABLE saved_filters (
  id         INTEGER PRIMARY KEY,
  user_id    INTEGER NOT NULL REFERENCES users(id),   -- personal to the user
  name       TEXT NOT NULL,
  query      TEXT NOT NULL CHECK (json_valid(query)),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE (user_id, name)
);

-- Idempotency for agent writes. Scoped per actor; entries expire after 24h (core purges).
CREATE TABLE idempotency_keys (
  actor        TEXT NOT NULL,
  key          TEXT NOT NULL CHECK (length(key) BETWEEN 8 AND 128),
  tool         TEXT NOT NULL,                -- e.g. 'create_task'
  request_hash TEXT NOT NULL,                -- SHA-256 of the tool name and the normalized arguments
  response     TEXT NOT NULL CHECK (json_valid(response)),
  created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  PRIMARY KEY (actor, key)
);
CREATE INDEX idx_idempotency_created ON idempotency_keys(created_at);

-- Append-only audit/activity log, written by the core layer on every mutation of shared data.
CREATE TABLE events (
  id          INTEGER PRIMARY KEY,
  entity_type TEXT NOT NULL,                 -- 'task' | 'project' | 'comment' | 'link' | 'document' | ...
  entity_id   INTEGER NOT NULL,
  action      TEXT NOT NULL,                 -- 'create' | 'update' | 'archive' | 'shift' | ...
  actor       TEXT NOT NULL DEFAULT 'me',
  diff        TEXT CHECK (diff IS NULL OR json_valid(diff)),  -- {"field": {"old": ..., "new": ...}}; enough to undo
  note        TEXT,                          -- why, as given by the actor (e.g. an agent's reason)
  tx_id       INTEGER,                       -- id of the first event written by the same transaction; undo
                                             -- reverts all task events with the same tx_id (SPEC section 5.9)
  at          TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX idx_events_entity ON events(entity_type, entity_id, at);
CREATE INDEX idx_events_at     ON events(at);
CREATE INDEX idx_events_tx     ON events(tx_id);

-- Authentication. Secrets are stored hashed; the plaintext token is shown once at creation.
-- Token format: 'catnap_' + 43 base64url chars (32 random bytes), so secret scanners can match it.
-- The GitHub token lives in config/env; the UI password hash is users.password_hash.
CREATE TABLE api_tokens (
  id           INTEGER PRIMARY KEY,
  user_id      INTEGER NOT NULL REFERENCES users(id),   -- the token acts as this user; the actor is still 'agent:<name>'
  name         TEXT NOT NULL CHECK (name GLOB '[a-z0-9]*' AND name NOT GLOB '*[^a-z0-9_-]*' AND length(name) <= 40),  -- becomes actor 'agent:<name>'
  token_hash   TEXT NOT NULL UNIQUE,         -- SHA-256 of the full token
  token_prefix TEXT NOT NULL CHECK (token_prefix GLOB 'catnap_*'),  -- first 12 chars, for display only
  scope        TEXT NOT NULL DEFAULT 'write' CHECK (scope IN ('read','write')),
  created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  last_used_at TEXT,
  revoked_at   TEXT
);
-- Names are unique among unrevoked tokens, so a revoked token's name can be reused.
CREATE UNIQUE INDEX idx_api_tokens_live_name ON api_tokens(name) WHERE revoked_at IS NULL;

CREATE TABLE sessions (
  id         INTEGER PRIMARY KEY,
  user_id    INTEGER NOT NULL REFERENCES users(id),
  token_hash TEXT NOT NULL UNIQUE,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  last_seen_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  expires_at TEXT NOT NULL                   -- rolling: core extends it to now + 30 days on use (at most hourly)
);
CREATE INDEX idx_sessions_expires ON sessions(expires_at);

-- Project documents: a flat store of text/markdown files (specs, notes, agent scratch files) kept
-- outside the repo's VCS. Text only (UTF-8, no NUL), at most 512 KiB per document; core also
-- enforces a per-project total. Soft delete only: re-creating an archived path revives its row.
-- Paths are stored in Unicode NFC (core normalizes). Core also rejects a path that is a directory
-- prefix of another path in the project, or has one as its prefix (SPEC section 5.12).
CREATE TABLE documents (
  id          INTEGER PRIMARY KEY,
  project_id  INTEGER NOT NULL REFERENCES projects(id),
  path        TEXT NOT NULL CHECK (
                length(path) BETWEEN 1 AND 200
                AND path NOT GLOB '/*' AND path NOT GLOB '*/'
                AND path NOT GLOB '*//*' AND instr(path, char(92)) = 0 AND instr(path, char(0)) = 0
                AND path <> '..' AND path NOT GLOB '../*' AND path NOT GLOB '*/../*' AND path NOT GLOB '*/..'
                AND path <> '.' AND path NOT GLOB './*' AND path NOT GLOB '*/./*' AND path NOT GLOB '*/.'
                AND path <> '.catnap-docs.json'   -- reserved for the `catnap docs pull` state file
              ),                              -- relative, '/'-separated, e.g. 'spec/SPEC.md'
  content     TEXT NOT NULL DEFAULT '' CHECK (instr(content, char(0)) = 0),
  size        INTEGER NOT NULL DEFAULT 0 CHECK (size BETWEEN 0 AND 524288),  -- bytes; core sets it to length(CAST(content AS BLOB))
  revision    INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),  -- changes only with content, not on archive or revive
  created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  archived_at TEXT,
  UNIQUE (project_id, path)
);
CREATE INDEX idx_documents_project ON documents(project_id, archived_at, path);
-- Paths that differ only by ASCII letter case would collide on macOS's case-insensitive filesystem.
CREATE UNIQUE INDEX idx_documents_path_nocase ON documents(project_id, lower(path));

-- Previous contents of a document. Core inserts the replaced content on every overwrite, then prunes
-- the oldest versions to the version-count and byte quotas (SPEC section 5.12).
CREATE TABLE document_versions (
  id          INTEGER PRIMARY KEY,
  document_id INTEGER NOT NULL REFERENCES documents(id),
  revision    INTEGER NOT NULL,
  content     TEXT NOT NULL,
  size        INTEGER NOT NULL CHECK (size BETWEEN 0 AND 524288),  -- bytes, so quotas can be summed without reading content
  actor       TEXT NOT NULL,
  created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE (document_id, revision)
);

-- Notes: standalone markdown notes (reusable snippets, config files, scratch) that belong to no
-- project. Web UI only; not exposed over MCP. Size and history rules mirror documents.
-- Soft delete only: creating a note with an archived note's title offers to restore it.
-- Exactly one row per user has kind = 'clipboard': a shared clipboard for moving text between devices. It is
-- seeded below, is reachable from every page, and cannot be renamed, archived, deleted, tagged, or pinned.
CREATE TABLE notes (
  id          INTEGER PRIMARY KEY,
  user_id     INTEGER NOT NULL REFERENCES users(id),   -- notes and the Clipboard are personal
  title       TEXT NOT NULL COLLATE NOCASE CHECK (
                length(title) BETWEEN 1 AND 200 AND title = trim(title)
                AND instr(title, char(10)) = 0 AND instr(title, char(13)) = 0
              ),
  body        TEXT NOT NULL DEFAULT '' CHECK (instr(body, char(0)) = 0),
  size        INTEGER NOT NULL DEFAULT 0 CHECK (size BETWEEN 0 AND 262144),  -- bytes (256 KiB); core sets it to length(CAST(body AS BLOB))
  pinned      INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0,1)),
  kind        TEXT NOT NULL DEFAULT 'note' CHECK (kind IN ('note','clipboard')),  -- 'clipboard' is the single shared-clipboard note
  revision    INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  archived_at TEXT,
  UNIQUE (user_id, title),                    -- case-insensitive through the column collation
  CHECK (kind = 'note' OR pinned = 0)         -- the Clipboard cannot be pinned
);
CREATE UNIQUE INDEX idx_notes_one_clipboard ON notes(user_id) WHERE kind = 'clipboard';  -- one Clipboard per user
CREATE INDEX idx_notes_list ON notes(user_id, archived_at, pinned DESC, updated_at DESC);

CREATE TABLE note_tags (
  note_id INTEGER NOT NULL REFERENCES notes(id),
  tag     TEXT NOT NULL CHECK (tag GLOB '[a-z0-9]*' AND tag NOT GLOB '*[^a-z0-9_-]*' AND length(tag) <= 32),
  PRIMARY KEY (note_id, tag)
) WITHOUT ROWID;
CREATE INDEX idx_note_tags_tag ON note_tags(tag, note_id);

-- Replaced titles and bodies; core prunes the oldest to the version-count and byte quotas (SPEC section 5.13).
CREATE TABLE note_versions (
  id         INTEGER PRIMARY KEY,
  note_id    INTEGER NOT NULL REFERENCES notes(id),
  revision   INTEGER NOT NULL,
  title      TEXT NOT NULL,
  body       TEXT NOT NULL,
  size       INTEGER NOT NULL CHECK (size BETWEEN 0 AND 262144),  -- bytes of body, for quota sums
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE (note_id, revision)
);

-- Clipboard guards. The title comparison is BINARY so that a change of letter case also counts as a rename
-- (the column's NOCASE collation would otherwise treat 'clipboard' as equal to 'Clipboard').
CREATE TRIGGER notes_clipboard_guard_upd BEFORE UPDATE ON notes
WHEN old.kind = 'clipboard' AND (new.kind <> 'clipboard' OR new.title <> old.title COLLATE BINARY OR new.archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'the clipboard note cannot be renamed, archived, or changed to another kind'); END;
CREATE TRIGGER notes_clipboard_guard_del BEFORE DELETE ON notes
WHEN old.kind = 'clipboard'
BEGIN SELECT RAISE(ABORT, 'the clipboard note cannot be deleted'); END;
CREATE TRIGGER note_tags_clipboard_guard BEFORE INSERT ON note_tags
WHEN (SELECT kind FROM notes WHERE id = new.note_id) = 'clipboard'
BEGIN SELECT RAISE(ABORT, 'the clipboard note cannot be tagged'); END;

-- Full-text search over tasks and comments.
CREATE VIRTUAL TABLE tasks_fts USING fts5(
  title, body, content='tasks', content_rowid='id', tokenize='unicode61 remove_diacritics 2'
);
CREATE TRIGGER tasks_fts_ai AFTER INSERT ON tasks BEGIN
  INSERT INTO tasks_fts(rowid, title, body) VALUES (new.id, new.title, new.body);
END;
CREATE TRIGGER tasks_fts_ad AFTER DELETE ON tasks BEGIN
  INSERT INTO tasks_fts(tasks_fts, rowid, title, body) VALUES ('delete', old.id, old.title, old.body);
END;
CREATE TRIGGER tasks_fts_au AFTER UPDATE OF title, body ON tasks BEGIN
  INSERT INTO tasks_fts(tasks_fts, rowid, title, body) VALUES ('delete', old.id, old.title, old.body);
  INSERT INTO tasks_fts(rowid, title, body) VALUES (new.id, new.title, new.body);
END;

CREATE VIRTUAL TABLE comments_fts USING fts5(
  body, content='comments', content_rowid='id', tokenize='unicode61 remove_diacritics 2'
);
CREATE TRIGGER comments_fts_ai AFTER INSERT ON comments BEGIN
  INSERT INTO comments_fts(rowid, body) VALUES (new.id, new.body);
END;
CREATE TRIGGER comments_fts_ad AFTER DELETE ON comments BEGIN
  INSERT INTO comments_fts(comments_fts, rowid, body) VALUES ('delete', old.id, old.body);
END;
CREATE TRIGGER comments_fts_au AFTER UPDATE OF body ON comments BEGIN
  INSERT INTO comments_fts(comments_fts, rowid, body) VALUES ('delete', old.id, old.body);
  INSERT INTO comments_fts(rowid, body) VALUES (new.id, new.body);
END;

-- Full-text search over project documents (path and content).
CREATE VIRTUAL TABLE documents_fts USING fts5(
  path, content,
  content='documents', content_rowid='id'
);
CREATE TRIGGER documents_fts_ai AFTER INSERT ON documents BEGIN
  INSERT INTO documents_fts(rowid, path, content) VALUES (new.id, new.path, new.content);
END;
CREATE TRIGGER documents_fts_ad AFTER DELETE ON documents BEGIN
  INSERT INTO documents_fts(documents_fts, rowid, path, content) VALUES ('delete', old.id, old.path, old.content);
END;
CREATE TRIGGER documents_fts_au AFTER UPDATE OF path, content ON documents BEGIN
  INSERT INTO documents_fts(documents_fts, rowid, path, content) VALUES ('delete', old.id, old.path, old.content);
  INSERT INTO documents_fts(rowid, path, content) VALUES (new.id, new.path, new.content);
END;

-- Full-text search over notes (title and body); the Clipboard is excluded at query time.
CREATE VIRTUAL TABLE notes_fts USING fts5(
  title, body,
  content='notes', content_rowid='id'
);
CREATE TRIGGER notes_fts_ai AFTER INSERT ON notes BEGIN
  INSERT INTO notes_fts(rowid, title, body) VALUES (new.id, new.title, new.body);
END;
CREATE TRIGGER notes_fts_ad AFTER DELETE ON notes BEGIN
  INSERT INTO notes_fts(notes_fts, rowid, title, body) VALUES ('delete', old.id, old.title, old.body);
END;
CREATE TRIGGER notes_fts_au AFTER UPDATE OF title, body ON notes BEGIN
  INSERT INTO notes_fts(notes_fts, rowid, title, body) VALUES ('delete', old.id, old.title, old.body);
  INSERT INTO notes_fts(rowid, title, body) VALUES (new.id, new.title, new.body);
END;

-- Maintain updated_at on tasks and projects (guarded so the trigger's own UPDATE doesn't recurse).
-- Documents and notes have no touch trigger: core sets updated_at when content changes.
CREATE TRIGGER tasks_touch AFTER UPDATE ON tasks
WHEN new.updated_at = old.updated_at BEGIN
  UPDATE tasks SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = new.id;
END;
CREATE TRIGGER projects_touch AFTER UPDATE ON projects
WHEN new.updated_at = old.updated_at BEGIN
  UPDATE projects SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = new.id;
END;

-- Set completed_at when a task enters/leaves 'done'.
CREATE TRIGGER tasks_completed AFTER UPDATE OF status ON tasks
WHEN new.status <> old.status BEGIN
  UPDATE tasks SET completed_at = CASE WHEN new.status = 'done'
                                       THEN strftime('%Y-%m-%dT%H:%M:%fZ','now') END
  WHERE id = new.id;
END;

-- Convenience view: tasks with their human-readable key.
CREATE VIEW task_view AS
SELECT t.*, p.key || '-' || t.seq AS key
FROM tasks t JOIN projects p ON p.id = t.project_id;

INSERT INTO schema_migrations(version) VALUES (1);

-- Seed rows. Inserted last so every FTS trigger above is in place for them.
INSERT INTO users (username, role) VALUES ('me', 'admin');
INSERT INTO notes (user_id, title, kind) VALUES (1, 'Clipboard', 'clipboard');
