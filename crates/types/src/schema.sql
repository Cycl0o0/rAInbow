CREATE TABLE IF NOT EXISTS meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS runs (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  status TEXT NOT NULL,
  goal TEXT NOT NULL,
  dir TEXT NOT NULL,
  mode TEXT,
  auto TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  finished_at TEXT,
  error TEXT,
  parallelism INTEGER NOT NULL,
  agree INTEGER NOT NULL,
  rounds INTEGER NOT NULL,
  timeout_sec INTEGER NOT NULL,
  parent_client TEXT,
  cancel_requested INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS tasks (
  id TEXT NOT NULL,
  run_id TEXT NOT NULL REFERENCES runs(id),
  name TEXT NOT NULL,
  kind TEXT NOT NULL,
  status TEXT NOT NULL,
  depends_json TEXT NOT NULL,
  prompt TEXT NOT NULL,
  model TEXT,
  session_id TEXT,
  worktree TEXT,
  exit_code INTEGER,
  started_at TEXT,
  finished_at TEXT,
  error TEXT,
  text TEXT,
  PRIMARY KEY (run_id, id)
);
CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id TEXT NOT NULL REFERENCES runs(id),
  task_id TEXT,
  ts TEXT NOT NULL,
  kind TEXT NOT NULL,
  payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS events_run_idx ON events(run_id, id);
CREATE TABLE IF NOT EXISTS sessions (
  kind TEXT NOT NULL,
  dir TEXT NOT NULL,
  session_id TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (kind, dir)
);
CREATE TABLE IF NOT EXISTS session_origins (
  kind TEXT NOT NULL,
  dir TEXT NOT NULL,
  session_id TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY (kind, dir, session_id)
);
