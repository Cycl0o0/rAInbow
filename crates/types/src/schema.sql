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
  cancel_requested INTEGER NOT NULL DEFAULT 0,
  heartbeat_at INTEGER NOT NULL DEFAULT 0,
  room_id TEXT
);
CREATE INDEX IF NOT EXISTS runs_created_idx ON runs(created_at);
CREATE INDEX IF NOT EXISTS runs_room_idx ON runs(room_id);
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
  model_used TEXT,
  stats TEXT,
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
CREATE TABLE IF NOT EXISTS rooms (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE COLLATE NOCASE,
  topic TEXT NOT NULL,
  dir TEXT NOT NULL,
  auto TEXT NOT NULL,
  timeout_sec INTEGER NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  closed_at TEXT
);
CREATE TABLE IF NOT EXISTS room_members (
  room_id TEXT NOT NULL REFERENCES rooms(id),
  name TEXT NOT NULL COLLATE NOCASE,
  kind TEXT NOT NULL,
  model TEXT,
  role TEXT,
  brief TEXT NOT NULL,
  seat INTEGER NOT NULL,
  session_id TEXT,
  seen_message INTEGER NOT NULL DEFAULT 0,
  joined_at TEXT NOT NULL,
  left_at TEXT,
  PRIMARY KEY (room_id, name)
);
CREATE TABLE IF NOT EXISTS room_messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  room_id TEXT NOT NULL REFERENCES rooms(id),
  run_id TEXT,
  author TEXT NOT NULL,
  role TEXT NOT NULL,
  kind TEXT,
  model TEXT,
  text TEXT NOT NULL,
  stats TEXT,
  tag TEXT,
  ts TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS room_messages_idx ON room_messages(room_id, id);
CREATE TABLE IF NOT EXISTS models (
  kind TEXT NOT NULL,
  model TEXT NOT NULL,
  label TEXT,
  resolved TEXT,
  source TEXT NOT NULL,
  used_at TEXT,
  PRIMARY KEY (kind, model)
);
CREATE TABLE IF NOT EXISTS agent_prefs (
  kind TEXT PRIMARY KEY,
  default_model TEXT,
  observed_default TEXT
);
