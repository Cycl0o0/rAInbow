# Architecture — rAInbow

Product name: **rAInbow** (exact case). Binary, binary package, state directory and temporary files: `rainbow`, lowercase. New code, the README, `--version`, the MCP server, the web title and the transcript header show this name, with no suffix. `upstream/` is not renamed. Fixed version: `0.2.0`. No emoji. Edition: `2024`. `rust-version`: `1.100.1` (checked here: `rustc 1.100.1 (20ddd0171 2026-11-25)`). License: AGPL-3.0-only, `LICENSE` file taken from upstream, not rewritten. No npm dependency. No CDN asset. No web framework.

The skeleton codes `crates/types` **exactly as on this page**. The other crates compile against this API without adding a type, a variant, a public field or a public function to it. Anything missing is handled in the consuming crate, or with a note on the board before touching `types`.

## 1. Workspace

```
Cargo.toml
crates/types     rainbow-types
crates/store     rainbow-store
crates/agents    rainbow-agents
crates/orch      rainbow-orch
crates/web       rainbow-web
crates/cli       rainbow          # rainbow binary
```

```toml
[workspace]
resolver = "2"
members = ["crates/types", "crates/store", "crates/agents", "crates/orch", "crates/web", "crates/cli"]

[workspace.package]
edition = "2024"
license = "AGPL-3.0-only"
version = "0.2.0"
rust-version = "1.100.1"
authors = ["Cycl0o0 <contact@cyclooo.fr>"]
publish = false
```

Allowed dependencies, with the versions `cargo add` picked at the time of writing (do not make up a number):

- `types`: `serde` (`derive` feature), `serde_json`, `toml` (`parse` feature if the crate splits it out).
- `store`: `rainbow-types`, `rusqlite` with the `bundled` feature only.
- `agents`: `rainbow-types`. Spawn = `std::process`.
- `orch`: `rainbow-types`, `rainbow-store`, `rainbow-agents`.
- `web`: `rainbow-types`, `rainbow-store`. HTTP = `std::net` only. No axum, hyper, tokio or warp.
- `cli`: all five crates. No `uuid` crate: identifiers come from `rainbow_types::new_id`.

No `build.rs` that downloads anything. No `reqwest` crate.

## 2. Public API of `rainbow-types`

Single module `rainbow_types`. Everything below is `pub`. No other `pub` item.

### Constants

```rust
pub const VERSION: &str = "0.2.0";
pub const NAME: &str = "rAInbow";
pub const BIN: &str = "rainbow";
pub const STOP_TOKEN: &str = "<<RAINBOW_DONE>>";
pub const DEFAULT_PARALLELISM: u8 = 2;
pub const MAX_PARALLELISM: u8 = 6;
pub const MIN_PARALLELISM: u8 = 1;
pub const DEFAULT_TIMEOUT_SEC: u64 = 900;
pub const ASK_TIMEOUT_SEC: u64 = 600;
pub const RELAY_ROUNDS_CLI: u32 = 12;
pub const RELAY_ROUNDS_MCP: u32 = 8;
pub const RELAY_AGREE_DEFAULT: u32 = 2;
pub const TEAM_SCHEMA: u32 = 1;
pub const STATE_DIR_MODE: u32 = 0o700;
pub const STATE_FILE_MODE: u32 = 0o600;
pub const BIND_HOST: &str = "127.0.0.1";
pub const WEB_PORT_DEFAULT: u16 = 7391;
pub const WEB_TOKEN_BYTES: usize = 32;
pub const PROMPT_CLAMP: usize = 120_000;
pub const STDERR_CLAMP: usize = 800;
pub const DB_FILENAME: &str = "state.sqlite";
pub const TOKEN_FILENAME: &str = "web.token";
pub const STATE_DIR_NAME: &str = "rainbow";
pub const KILL_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
pub const CANCEL_POLL: std::time::Duration = std::time::Duration::from_millis(200);
pub const MCP_PROTOCOL: &str = "2025-06-18";
pub const SUPPORTED_PROTOCOLS: &[&str] = &["2025-06-18"];
```

`MCP_PROTOCOL` is the only revision implemented. Newline transport verified: `https://modelcontextprotocol.io/specification/2025-06-18/basic/transports`. Negotiation verified: `https://modelcontextprotocol.io/specification/2025-06-18/basic/lifecycle`. If the requested version is supported, return it; otherwise return a version the server implements. An unknown version is never echoed back.

### Errors

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    UnknownKind(String),
    RiskyDir { reason: RiskyReason, path: String },
    NeedAgents,
    TooManyAgy,
    BadParallelism(u8),
    BadBind(String),
    BadTeam(String),
    MissingGoal,
    MissingPrompt,
    MissingSession,
    UnverifiedSession,
    BadPass(String),
    EmptyReply,
    Parse(String),
    NotFound,
    Cancelled,
    Timeout,
    AgentMissing(String),
    AgentFailed { exit: Option<i32>, message: String },
    Cycle(String),
    Io(String),
}
impl ContractError {
    pub fn code(&self) -> &'static str; // see the table
}
impl std::fmt::Display for ContractError {}
impl std::error::Error for ContractError {}
```

| variant | `code()` |
|---|---|
| UnknownKind | `unknown_kind` |
| RiskyDir | `risky_dir` |
| NeedAgents | `need_agents` |
| TooManyAgy | `too_many_agy` |
| BadParallelism | `bad_parallelism` |
| BadBind | `bad_bind` |
| BadTeam | `bad_team` |
| MissingGoal | `missing_goal` |
| MissingPrompt | `missing_prompt` |
| MissingSession | `missing_session` |
| UnverifiedSession | `unverified_session` |
| BadPass | `bad_pass` |
| EmptyReply | `empty_reply` |
| Parse | `parse` |
| NotFound | `not_found` |
| Cancelled | `cancelled` |
| Timeout | `timeout` |
| AgentMissing | `agent_missing` |
| AgentFailed | `agent_failed` |
| Cycle | `cycle` |
| Io | `io` |

`Display` is a short sentence, without the home path when it can be avoided, and without any environment value. `RiskyDir` may quote the refused path: that is what the refusal is about.

### Kinds, modes, statuses

All of them: `Clone + Copy + Debug + PartialEq + Eq + Hash`, `Serialize + Deserialize`, `rename_all = "snake_case"`, except `Kind`, `Auto` and `RelayMode`, which use `rename_all = "lowercase"` (their tags have no separator).

```rust
pub enum Kind { Claude, Codex, Agy, Grok, Opencode }
impl Kind {
    pub fn as_str(self) -> &'static str;   // claude, codex, agy, grok, opencode
    pub fn bin(self) -> &'static str;      // same strings
    pub fn label(self) -> &'static str;    // Claude, Codex, Agy, Grok, OpenCode
    pub fn parse(s: &str) -> Option<Self>; // trim + ASCII lowercase
    pub fn all() -> [Kind; 5];
}
pub enum Auto { Full, Safe }
impl Auto { pub fn parse(s: &str) -> Option<Self>; pub fn as_str(self) -> &'static str; }
pub enum RelayMode { Pair, Force, Review }
impl RelayMode { pub fn parse(s: &str) -> Option<Self>; pub fn as_str(self) -> &'static str; }
pub enum RunKind { Ask, Relay, Team }
pub enum RunStatus { Queued, Running, Succeeded, Failed, Cancelled, TimedOut }
pub enum TaskStatus { Pending, Ready, Running, Succeeded, Failed, Cancelled, Skipped, TimedOut }
impl RunStatus { pub fn as_str(self) -> &'static str; pub fn parse(s: &str) -> Option<Self>; }
impl TaskStatus { pub fn as_str(self) -> &'static str; pub fn parse(s: &str) -> Option<Self>; }
impl RunKind { pub fn as_str(self) -> &'static str; pub fn parse(s: &str) -> Option<Self>; }
```

`as_str` = the serde form. `Queued` → `queued`, `TimedOut` → `timed_out`.

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RiskyReason { Home, Root }
impl RiskyReason { pub fn as_str(self) -> &'static str; } // "home" | "root"
```

### Pure security functions

```rust
pub fn risky_dir(dir: &std::path::Path) -> Option<RiskyReason>;
pub fn check_work_dir(dir: &std::path::Path) -> Result<std::path::PathBuf, ContractError>;
pub fn validate_pass(kind: Kind, tokens: &[String]) -> Result<(), ContractError>;
pub fn check_bind(host: &str) -> Result<(), ContractError>;
pub fn tokens_equal(a: &[u8], b: &[u8]) -> bool;
pub fn signals_done(text: &str) -> bool;
pub fn clamp_parallelism(n: u8) -> Result<u8, ContractError>;
pub fn state_dir() -> std::path::PathBuf;
pub fn new_id() -> Result<String, ContractError>;
pub fn new_token() -> Result<String, ContractError>;
pub fn error_json(err: &ContractError) -> String;
```

Behavior: `docs/CONTRACTS.md` sections 7 and 9, and `docs/SECURITY.md`.

- `check_work_dir` and `risky_dir`: `docs/CONTRACTS.md` section 9. No mode parameter, no bypass. `check_work_dir` is called before any spawn.
- `validate_pass`: `docs/CONTRACTS.md` section 8. Same function for the CLI, MCP and TOML.
- `check_bind`: Ok only if `host == "127.0.0.1"`. Any other string, including `localhost`, `0.0.0.0`, `::1` and `::`, is `BadBind`.
- `tokens_equal`: if the lengths differ, false, with no short-circuit on the content. Otherwise XOR of all bytes, result 0. No early return.
- `clamp_parallelism`: `n == 0` or `n > 6` → `BadParallelism`. Otherwise Ok(n). Do not silently lower 7 to 6.
- `state_dir`: if `XDG_STATE_HOME` is absolute, not empty, and is neither `/` nor `$HOME`, `{XDG}/rainbow`. Otherwise, if `HOME` is absolute, `{HOME}/.local/state/rainbow`. Otherwise, `Io` cannot be raised here: returning `{std::env::temp_dir()}/rainbow-state` is **forbidden**. With neither XDG nor HOME: an empty `PathBuf`, which the caller treats as `Io`. Documented: `state_dir()` returns an empty path in that case and creates nothing.

`XDG_STATE_HOME` and `HOME` are read, never logged. They are the only two environment reads in `types`. `new_id` and `new_token` read `/dev/urandom`, not a variable.

`new_id`: 16 bytes. Byte 6 = `(b & 0x0f) | 0x40`. Byte 8 = `(b & 0x3f) | 0x80`. Lowercase hex, dashes after 8, 12, 16 and 20 characters. This is a UUID v4, required by Grok's `--session-id` (docs: a UUID). Read failure → `Io`.

`new_token`: 32 bytes, lowercase hex, 64 characters. Same source. No `getrandom` or `uuid` crate.

`error_json`: compact `serde_json::to_string` of `{"ok":false,"error":{"code","message"}}`. `message` = the error's `Display`. No pretty-printing.

### Argv and parsers

```rust
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSlot {
    pub kind: Kind,
    pub name: String,
    pub model: Option<String>,
    pub session: Option<String>,
    pub preset: bool,
    pub has_run: bool,
    pub extra: Vec<String>,
}
impl AgentSlot {
    pub fn new(kind: Kind, name: impl Into<String>) -> Self;
    // model/session None, preset false, has_run false, extra empty
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Argv {
    pub bin: String,
    pub args: Vec<String>,
}

pub fn build_args(
    slot: &AgentSlot,
    prompt: &str,
    auto: Auto,
    dir: &std::path::Path,
    codex_last: Option<&std::path::Path>,
    timeout_sec: u64,
) -> Result<Argv, ContractError>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseOutcome {
    pub text: String,
    pub session: Option<String>,
    pub stats: String,
    pub is_error: bool,
    pub error: Option<String>,
}

pub fn parse_claude(stdout: &str) -> ParseOutcome;
pub fn parse_codex(stdout: &str, last_message: &str) -> ParseOutcome;
pub fn parse_agy(stdout: &str) -> ParseOutcome;
pub fn parse_grok(stdout: &str, preset_session: Option<&str>) -> ParseOutcome;
pub fn parse_opencode(stdout: &str) -> ParseOutcome;
pub fn strip_ansi(s: &str) -> String;
pub fn tail_one_line(s: &str, max_chars: usize) -> String;
```

`build_args` calls `validate_pass` and follows `docs/CONTRACTS.md` to the letter, including the rejection of a Codex or OpenCode prompt equal to `-` or starting with `-`. A `BadPass` comes from here, not from a `TurnResult`. The parsers follow the same file. `timeout_sec < 1` is treated as `DEFAULT_TIMEOUT_SEC` for the agy flag. Codex without `codex_last` → `MissingSession` (the `-o` path is mandatory). Grok `has_run` without `session` → `MissingSession`. An `extra` element containing a NUL byte → `BadPass`. `bin` in `Argv` = `slot.kind.bin()`.

`strip_ansi`: same algorithm as the Go version (`ESC` up to an ASCII letter). `tail_one_line`: ANSI removed, line breaks → spaces, `…` prefix if truncated.

`parse_grok` ignores the content for the session and returns `preset_session` cloned into `session`.

### Prompts

```rust
pub fn role_for(mode: RelayMode, idx: usize) -> (&'static str, &'static str);
pub fn frame_relay(
    slot: &AgentSlot,
    prev_name: &str,
    prev_text: &str,
    goal: &str,
    team: &str,
    mode: RelayMode,
    idx: usize,
    seed: bool,
) -> String;
pub fn frame_ask(slot: &AgentSlot, prompt: &str) -> String;
```

Exact texts: `docs/CONTRACTS.md` section 11. `frame_ask` only adds a frame if `!slot.has_run`.

### Records (SQLite rows)

Public fields, `Clone + Debug + PartialEq + Serialize + Deserialize`. Dates are RFC3339 `String`s in UTC (`2026-12-26T08:00:00Z`). No `chrono` in `types`.

```rust
pub struct RunRecord {
    pub id: String,
    pub kind: RunKind,
    pub status: RunStatus,
    pub goal: String,
    pub dir: String,
    pub mode: Option<RelayMode>,
    pub auto: Auto,
    pub created_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
    pub error: Option<String>,
    pub parallelism: u8,
    pub agree: u32,
    pub rounds: u32,
    pub timeout_sec: u64,
    pub parent_client: Option<Kind>,
    pub cancel_requested: bool,
}
pub struct TaskRecord {
    pub id: String,
    pub run_id: String,
    pub name: String,
    pub kind: Kind,
    pub status: TaskStatus,
    pub depends: Vec<String>,
    pub prompt: String,
    pub model: Option<String>,
    pub session_id: Option<String>,
    pub worktree: Option<String>,
    pub exit_code: Option<i32>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub error: Option<String>,
    pub text: Option<String>,
}
pub struct EventRecord {
    pub id: i64,
    pub run_id: String,
    pub task_id: Option<String>,
    pub ts: String,
    pub kind: String,
    pub payload_json: String,
}
pub struct SessionRow {
    pub kind: Kind,
    pub dir: String,
    pub session_id: String,
    pub updated_at: String,
}
```

Event `kind`, a closed set (strings, not an enum, so the log stays extensible **without** changing `types`; consumers do not add variants):

`turn_start`, `reply`, `error`, `done`, `task_ready`, `task_start`, `task_end`, `run_status`, `log`, `cancel`.

```rust
pub const EVENT_KINDS: &[&str] = &[
    "turn_start", "reply", "error", "done", "task_ready",
    "task_start", "task_end", "run_status", "log", "cancel",
];
```

### Team TOML

```rust
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TeamFile {
    pub schema: u32,
    pub goal: String,
    pub dir: Option<String>,
    #[serde(default)]
    pub auto: Option<String>,
    #[serde(default)]
    pub parallelism: Option<u8>,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
    #[serde(default)]
    pub task: Vec<TeamTask>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TeamTask {
    pub id: String,
    pub kind: String,
    pub prompt: String,
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub pass: Vec<String>,
    #[serde(default)]
    pub worktree: bool,
}
pub fn parse_team(text: &str) -> Result<TeamFile, ContractError>;
pub fn validate_team(file: &TeamFile) -> Result<(), ContractError>;
```

`parse_team`: `toml` → `TeamFile`, syntax error = `BadTeam`. `validate_team`:

- `schema == 1`, otherwise `BadTeam`.
- `goal` not empty once trimmed, otherwise `MissingGoal`.
- at least one task, unique non-empty ids, `[A-Za-z0-9_-]+`.
- `kind` parses, at most one `agy`.
- `prompt` not empty once trimmed.
- each `depends` entry refers to an existing id. No cycle (`Cycle` with the ids joined by `,`).
- `parallelism` missing → do not fill it in here; the caller applies `DEFAULT_PARALLELISM`. Present → `clamp_parallelism`.
- `auto` missing → the caller applies `Safe` (stricter than the Go relay, which was `full`). Present and unreadable → `BadTeam`.
- `pass`: `validate_pass` on the parsed kind. A refused token is `BadPass`, not an argv.

The file format is in section 6.

### JSON envelope

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ErrorBody { pub code: String, pub message: String }
#[derive(Clone, Debug, Serialize)]
pub struct Envelope<T: Serialize> { pub ok: bool, pub data: Option<T>, pub error: Option<ErrorBody> }
impl<T: Serialize> Envelope<T> {
    pub fn success(data: T) -> Self;
    pub fn failure(err: &ContractError) -> Envelope<()>;
}
```

`--json` stdout: one object, either `ok` true with `data` and no `error`, or `ok` false with `error` and no `data`. No ANSI. No emoji.

### Detection (type only)

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientHit { pub kind: Kind, pub pid: u32, pub exe: String }
```

The ppid walk is in `cli`, not in `types` (I/O).

### Fixed SQL

```rust
pub const SCHEMA_SQL: &str = "<SQL from section 5, exact text of the block, without the markdown fences>";
pub const SCHEMA_VERSION: &str = "1";
```

The skeleton copies the SQL from section 5 into this constant without reformatting it.

### In-process cancellation

```rust
#[derive(Clone, Debug)]
pub struct CancelFlag { /* Arc<AtomicBool>, private field */ }
impl CancelFlag {
    pub fn new() -> Self;
    pub fn cancel(&self);
    pub fn is_cancelled(&self) -> bool;
}
```

## 3. `rainbow-store`

```rust
pub struct Store { /* private */ }
impl Store {
    pub fn open(dir: &Path) -> Result<Self, ContractError>;
    pub fn open_readonly(dir: &Path) -> Result<Self, ContractError>;
    pub fn insert_run(&self, run: &RunRecord) -> Result<(), ContractError>;
    pub fn update_run(&self, run: &RunRecord) -> Result<(), ContractError>;
    pub fn get_run(&self, id: &str) -> Result<RunRecord, ContractError>;
    pub fn request_cancel(&self, id: &str) -> Result<(), ContractError>;
    pub fn cancel_requested(&self, id: &str) -> Result<bool, ContractError>;
    pub fn upsert_task(&self, task: &TaskRecord) -> Result<(), ContractError>;
    pub fn tasks(&self, run_id: &str) -> Result<Vec<TaskRecord>, ContractError>;
    pub fn append_event(&self, run_id: &str, task_id: Option<&str>, kind: &str, payload_json: &str) -> Result<EventRecord, ContractError>;
    pub fn events_after(&self, run_id: &str, after_id: i64, limit: u32) -> Result<Vec<EventRecord>, ContractError>;
    pub fn put_session(&self, row: &SessionRow) -> Result<(), ContractError>;
    pub fn get_session(&self, kind: Kind, dir: &str) -> Result<Option<SessionRow>, ContractError>;
    pub fn put_origin(&self, row: &SessionRow) -> Result<(), ContractError>;
    pub fn has_origin(&self, kind: Kind, dir: &str, session_id: &str) -> Result<bool, ContractError>;
    pub fn list_runs(&self, limit: u32) -> Result<Vec<RunRecord>, ContractError>;
}
```

`open` creates the directory as `0700` and the file as `0600`, runs the pragmas and `SCHEMA_SQL`, and inserts `meta.schema = 1` if missing. `open_readonly`: `PRAGMA query_only = ON`, creates nothing. Missing file → `NotFound`. Unknown id → `NotFound`. `events_after` caps `limit` at 500.

`sessions` is the last id of an `ask --continue` for `(kind, dir)`. `put_session` replaces that row. `session_origins` replaces nothing: `put_origin` inserts `(kind, dir, session_id)` and, if the key exists, leaves `created_at` unchanged. `SessionRow.updated_at` is written to `created_at` on insert only. `has_origin` is the only durable proof that an id supplied from outside was issued by rAInbow for this canonical directory. Two Codex agents in the same directory make two rows.

## 4. `rainbow-agents`

```rust
pub struct TurnIo {
    pub dir: std::path::PathBuf,
    pub timeout: std::time::Duration,
    pub cancel: rainbow_types::CancelFlag,
    pub codex_last: Option<std::path::PathBuf>,
}
pub struct TurnResult {
    pub outcome: rainbow_types::ParseOutcome,
    pub exit: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
}
pub fn run_turn(slot: &rainbow_types::AgentSlot, prompt: &str, auto: rainbow_types::Auto, io: &TurnIo) -> Result<TurnResult, rainbow_types::ContractError>;
pub fn which(kind: rainbow_types::Kind) -> Option<std::path::PathBuf>;
```

`run_turn` requires `io.dir` to already be the return value of `check_work_dir`. It calls `build_args`, which calls `validate_pass`. An `Err` from `build_args` (`BadPass`, `MissingSession`, other) is returned as is, without a spawn. Then a spawn without a shell, null stdin, setpgid, SIGKILL of the group on timeout or `cancel`. Then the parser for that kind. If the exit code is `Some(n)` and `n != 0`, `Ok` with `outcome.is_error = true` even if `text` is not empty; `text` is kept. Timeout and cancellation are also `Ok`, with the matching boolean, not an `Err` that would erase the diagnostic. `which` walks `PATH` and returns the first executable file whose file name is `kind.bin()`. It runs nothing. It writes nothing. Missing binary: `Err(AgentMissing)`, without a spawn.

Production environment variables: `run_turn` sets none. The child inherits the parent's environment. Copying it into a log, an event or a file is forbidden. `RAINBOW_FAKE_ARGV` is read only by the fake test binaries, never by `rainbow`.

## 5. SQLite

File: `{state_dir}/state.sqlite`. WAL journal: `state.sqlite-wal` and `state.sqlite-shm`, all `0600` after each open (recreating them must not leave them as `0644`).

Pragmas on read-write open:

```sql
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
```

`SCHEMA_SQL`:

```sql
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
```

`depends` is serialized as a JSON array of strings in `depends_json`. `cancel_requested`: 0 or 1.

Run identifiers: `rainbow_types::new_id()`. No `uuid` crate. Not generated by SQLite.

## 6. Team TOML

```toml
schema = 1
goal = "Fix the tests in api/ and show the command."
dir = "."
auto = "safe"
parallelism = 2
timeout_sec = 900

[[task]]
id = "impl"
kind = "claude"
prompt = "Make the tests in api/ pass. Do not widen the diff."
depends = []

[[task]]
id = "review"
kind = "codex"
prompt = "Review the diff. List concrete defects."
depends = ["impl"]
model = "gpt-5.1-codex"
pass = []
worktree = false
```

The `model` in the example is not a flag we made up: it is a value the operator passes. The binary does not pick a default model.

`worktree = true`: `git` with argv `["worktree", "add", "--detach", "{state_dir}/worktrees/{run_id}/{task_id}"]`, cwd = the repository. No shell. Git failure → task `failed`. No merge. No automatic `worktree remove`. The agent's cwd becomes this worktree. `risky_dir` applies to the worktree too.

`parallelism` defaults to 2, max 6, rejected above that. A task is ready when all its `depends` are `succeeded`. A dependency that is `failed`, `cancelled`, `skipped` or `timed_out` → the task becomes `skipped`. At most N tasks `running`.

## 7. Orchestration

`rainbow-orch`:

```rust
pub struct RelayIn {
    pub goal: String,
    pub agents: Vec<rainbow_types::AgentSlot>,
    pub mode: rainbow_types::RelayMode,
    pub auto: rainbow_types::Auto,
    pub dir: std::path::PathBuf,
    pub rounds: u32,
    pub agree: u32,
    pub timeout_sec: u64,
    pub cancel: rainbow_types::CancelFlag,
    pub store: Option<std::sync::Arc<rainbow_store::Store>>,
    pub run_id: Option<String>,
}
pub struct RelayOut {
    pub run_id: String,
    pub converged: bool,
    pub interrupted: bool,
    pub limit_hit: bool,
    pub turns_run: u32,
    pub transcript: String,
}
pub fn relay(input: RelayIn) -> Result<RelayOut, rainbow_types::ContractError>;

pub struct TeamIn {
    pub file: rainbow_types::TeamFile,
    pub dir: std::path::PathBuf,
    pub cancel: rainbow_types::CancelFlag,
    pub store: std::sync::Arc<rainbow_store::Store>,
    pub run_id: String,
    pub parallelism: u8,
}
pub fn team_start(input: TeamIn) -> Result<(), rainbow_types::ContractError>;
```

`relay` is synchronous. It calls `check_work_dir` before any spawn, whatever `auto` is. It refuses `agents.len() < 2` (`NeedAgents`) and more than one agy. For each `Grok` slot without a `session`, it calls `new_id` and sets `session` and `preset = true` before the first turn. Codex resume follows `docs/CONTRACTS.md`: the slot id set by the previous turn of the same slot, even if `store` is `None`. An id prefilled by the caller without `has_origin` is `UnverifiedSession`, without a spawn. `relay` does not call `put_session`. If `store` is Some, it calls `put_origin` after a turn that returned an id, and it polls `cancel_requested` every 200 ms. Convergence: `docs/CONTRACTS.md` section 7.

`RelayOut.transcript` starts with the exact line `rAInbow`, then a newline. No suffix, no emoji.

`team_start` calls `check_work_dir`, validates, inserts the tasks as `pending`, then loops until everything is done, a blocking failure, or a cancellation. Same UUID pre-allocation for each `grok` task without a session. Same resume rule as `relay`: the slot id, `put_origin` if the store is there, no `put_session`. A task whose process exits non-zero is `failed`, even if text was parsed; that text stays in `TaskRecord.text`. Its dependents become `skipped`. It polls `store.cancel_requested` every 200 ms and calls `cancel.cancel()`. It does not merge. It does not push.

Cancellation: SIGKILL of the running groups, `running` tasks → `cancelled`, `pending`/`ready` → `skipped`, run → `cancelled`.

## 8. MCP

`rainbow mcp`. stdio. JSON-RPC 2.0. **One line = one message, no newline inside the JSON.** Verified: `https://modelcontextprotocol.io/specification/2025-06-18/basic/transports` ("Messages are delimited by newlines, and MUST NOT contain embedded newlines."). The Go version already did this. No `Content-Length` framing is written (old LSP form, not this revision).

Server stdout = MCP messages only. Logs go to stderr, without the environment.

Methods: `initialize`, `notifications/initialized` (no response), `notifications/cancelled` (no response), `ping`, `tools/list`, `tools/call`. Any other method: error `-32601`. Invalid JSON: `-32700`.

`initialize` result:

```json
{
  "protocolVersion": "2025-06-18",
  "capabilities": { "tools": { "listChanged": false } },
  "serverInfo": { "name": "rAInbow", "version": "0.2.0" }
}
```

If `params.protocolVersion` is in `SUPPORTED_PROTOCOLS`, return that value. Otherwise return `MCP_PROTOCOL`. Never return a version missing from `SUPPORTED_PROTOCOLS`. Fixture: `initialize` with `"protocolVersion": "1999-01-01"` produces `protocolVersion` = `2025-06-18`. Fixture: `"2025-06-18"` is echoed back.

The read loop keeps going while a tool runs (thread). `run_status` is still served. So is `run_cancel`, but it targets a `run_id` that was already returned: `team_run`, or `rainbow relay`, which writes `run_id <uuid>` to stderr before the first spawn. A client blocked in the `tools/call` of `ask_*` or `rainbow_relay` does not have that id. It cancels with `notifications/cancelled`.

Verified: `https://modelcontextprotocol.io/specification/2025-06-18/basic/utilities/cancellation`. Params: `requestId` (the one from the `tools/call`), optional `reason`. The server maps this id to the `CancelFlag` of that call, calls `cancel`, and kills the group. It sends no response to the cancelled `tools/call`, nor to the notification. Unknown id, call already finished, or `initialize`: ignored. No other notification is emitted. `reason` goes to stderr, truncated to 200 characters, not to SQLite.

Fixture: a fake binary that sleeps, `notifications/cancelled` with the `requestId` of the `tools/call`, SIGKILL of the group before the timeout, no JSON-RPC response afterwards.

Tools, a stable list (even if the binary is missing; the call then returns `agent_missing`):

| tool | arguments | returns |
|---|---|---|
| `ask_claude` `ask_codex` `ask_agy` `ask_grok` `ask_opencode` | `prompt` (required), `cwd`, `session`, `auto` (`full`\|`safe`, default `full`), `model`, `timeout`, `pass` (array of strings) | text, `session`, `stats`, `ok` |
| `rainbow_relay` | `goal` (required), `agents` (default `["claude","codex"]`), `mode` (default `pair`), `rounds` (default 8), `agree` (default 2), `cwd`, `auto` (default `full`), `timeout` (default 900) | transcript whose first line is `rAInbow`, `run_id`, `converged` |
| `list_ais` | none | `{kind, label, bin, on_path}[]` |
| `team_run` | `path` **or** `toml`, not both | `run_id`, `status` = `running`. Returns immediately, the work runs in a thread |
| `run_status` | `run_id` | run + tasks |
| `run_logs` | `run_id`, `after` (default 0) | events |
| `run_cancel` | `run_id` | `cancel_requested: true` |
| `doctor` | none | same object as `rainbow doctor --json`, `data` field |

No parameter overrides the refusal of the home directory and `/`. `ask_*`, `rainbow_relay` and `team_run` call `check_work_dir` before any spawn, in both modes. `pass` goes through `validate_pass`.

An MCP tool result is a `content: [{type:"text", text}]`. If the tool fails, `isError: true` and the text is the `ok: false` JSON envelope. Neither the stack nor the environment is included.

The Go version's `install` wrote to the clients' configs. **Removed.** `rainbow print-mcp` writes to stdout a JSON that describes the `rainbow mcp` command, and creates no file.

## 9. CLI

```
rainbow --version
rainbow version [--json]
rainbow doctor [--json]
rainbow list-ais [--json]
rainbow ask <kind> [--json] [--dir DIR] [--auto full|safe] [--safe] [--session ID] [--continue] [--model M] [--timeout SEC] [--pass KIND=TOKEN]... [--] <prompt...>
rainbow relay [--json] [--agents LIST] [--dir DIR] [--mode pair|force|review] [--rounds N] [--agree N] [--auto full|safe] [--safe] [--timeout SEC] [--model KIND=MODEL]... [--pass KIND=TOKEN]... [--goal-file F] [--dry-run] [--] <goal...>
rainbow team run [--json] <file.toml>
rainbow run status [--json] <run_id>
rainbow run logs [--json] <run_id> [--after N]
rainbow run cancel [--json] <run_id>
rainbow web [--port N]
rainbow mcp
rainbow print-mcp [--json]
```

`rainbow --version` and `rainbow version` write exactly `rAInbow 0.2.0` and a newline to stdout, nothing else. `rainbow version --json` writes `{"ok":true,"data":{"name":"rAInbow","version":"0.2.0"}}`. No suffix.

CLI relay defaults: agents `claude,codex`, mode `pair`, rounds 12, agree 2, auto `full`, timeout 900, dir `.`. `--safe` = `--auto safe`. `--dry-run` prints the argv of turn 1 as JSON with `--json`, otherwise one argument per line, and does not run it.

`--json`: envelope from section 2, exit code 0 if `ok`, 1 otherwise. Without `--json`: plain text on stdout, errors on stderr, no emoji, no color if `NO_COLOR` is set (carried over from Go; `NO_COLOR` is not an agent CLI variable). Do not print the value of `NO_COLOR`.

`ask --continue` without `--session`: `get_session` for `(kind, dir)` only. For agy, this becomes a `--conversation` if there is an id, otherwise the agy CLI's `--continue`. `ask --session` is an external id: `has_origin`, otherwise `UnverifiedSession`. After an ask launched by rAInbow, `put_session` and `put_origin`.

## 10. Open client: PATH + ppid

`rainbow_cli::detect_open_client() -> Option<ClientHit>`.

1. pid = `std::process::id()`.
2. Up to 32 hops. Parent through argv, not through a shell: on macOS and Linux, `ps` with args `["-o", "ppid=", "-p", pid]`. Name: `ps` args `["-o", "comm=", "-p", pid]`. Do not go through `sh -c`.
3. Compare the file name (last component, without the `(deleted)` suffix) with `Kind::bin()`. First match → `ClientHit`.
4. Stop at ppid 0, 1, or equal to the current pid.
5. Availability is separate: `which()` on `PATH`. Do not read `~/.claude`, `~/.codex`, `~/.grok`, `~/.gemini`, or any client config file.
6. No environment variable is a detection signal. The criterion says PATH + ppid, nothing else.

`doctor` includes `open_client` (kind + pid, not the full command line: it may contain a secret) and `ais[].on_path`.

## 11. Environment variables

Read by rAInbow, never written to a log, an event, a transcript, or doctor:

| variable | status | use |
|---|---|---|
| `HOME` | needed by `risky_dir` and `state_dir` | path only, not logged |
| `XDG_STATE_HOME` | XDG convention, read if absolute | path of the state directory, not logged |
| `PATH` | detection and `which` | not logged |
| `NO_COLOR` | carried over from Go, not from an agent's docs | presence only, to turn off ANSI in **our** CLI |

Seen in the agents' docs, **neither read nor set** by rAInbow (the child inherits them if it already has them):

| variable | where it was verified |
|---|---|
| `XAI_API_KEY` | `https://docs.x.ai/build/overview` and the ACP example in `https://docs.grok.com/build/cli/headless-scripting` |
| `GROK_HOME` | `https://docs.x.ai/build/settings/reference` |
| `CODEX_HOME` | `https://learn.chatgpt.com/docs/developer-commands?surface=cli` |
| `ANTHROPIC_API_KEY` | CI example in `https://opencode.ai/docs/cli/commands.md` |

Do not add any other variable. Do not copy them into the web dashboard.

## 12. Web

`rainbow web [--port N]`. Binds **only** to `127.0.0.1`. No flag to change the host. Default port 7391. `0` is allowed (ephemeral port) for tests; the actual address is printed to stdout on one line, `127.0.0.1:<port>`, then the server runs until SIGTERM.

Token: `new_token()`, file `{state_dir}/web.token`, mode `0600`. Rules for creating, comparing and displaying it: `docs/SECURITY.md` sections 4 and 5. Query `token=` or header `Authorization: Bearer <token>`. Missing or wrong: **401**, empty body. No cookie. No 0.0.0.0. No tunnel.

No route answers 200 without a valid token. There is no separate static file: `GET /app.css` and `GET /app.js` do not exist (404, even with a token).

- `GET /?token=` or `Authorization: Bearer`: a single HTML document. The CSS and JS are inlined (`include_str!` pasted into the page), not loaded by a second request. `<title>rAInbow</title>`. The JS receives the token as an escaped string, only in this already authenticated response.
- `GET /api/runs` and `GET /api/runs/{id}`: same token, `Authorization: Bearer` header (this is how the JS sends it) or query `token`. JSON.
- `GET /events?token=&after=N`: SSE. `EventSource` cannot set a header, so the token is in the query, compared like the others. `event: rainbow`, then `data: ` + the JSON of an `EventRecord`. `: ping` comment every 15 s. Re-reads SQLite.

Page: vanilla HTML + CSS + JS, embedded. No framework, no CDN, no remote font, no external URL, no emoji. List of runs, tasks, status, excerpt of the last text. Read-only. The JS never uses `eval`. It inserts output with `textContent`.

Proof: 401 on `/`, `/api/runs` and `/events` without a token; 200 on `/?token=` with the title `rAInbow` and no external URL; an SSE event received with the token; process killed afterwards. Nothing is left running.

## 13. What the Go version did and this one does not

- Writing the Claude / Codex / Grok configs (`install.go`). Replaced by `print-mcp` on stdout.
- Rainbow colors, emoji, a chatty skill, marketing-style markdown subagents. Not carried over. The prompts are the ones in `CONTRACTS.md`.
- Codex `-c sandbox_mode` / `-c approval_policy`. Replaced by the verified flags.
- Grok `--permission-mode acceptEdits`. Not reconfirmed, not sent.
- Grok / Agy parser on raw stdout only. Agy moves to documented JSON. Grok stays on `plain` because the JSON schema is not documented.
- An invented MCP framing. The newline spec of 2025-06-18 is followed, and only that revision is announced.
- A bypass of the home / `/` refusal. It is not carried over.
- Codex resume of an id we did not issue for this directory. Refused: no verified flag removes the inherited roots.
