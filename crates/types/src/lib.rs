use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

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
pub const EVENT_KINDS: &[&str] = &[
    "turn_start",
    "reply",
    "error",
    "done",
    "task_ready",
    "task_start",
    "task_end",
    "run_status",
    "log",
    "cancel",
];
pub const SCHEMA_SQL: &str = include_str!("schema.sql");
pub const SCHEMA_VERSION: &str = "1";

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
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownKind(_) => "unknown_kind",
            Self::RiskyDir { .. } => "risky_dir",
            Self::NeedAgents => "need_agents",
            Self::TooManyAgy => "too_many_agy",
            Self::BadParallelism(_) => "bad_parallelism",
            Self::BadBind(_) => "bad_bind",
            Self::BadTeam(_) => "bad_team",
            Self::MissingGoal => "missing_goal",
            Self::MissingPrompt => "missing_prompt",
            Self::MissingSession => "missing_session",
            Self::UnverifiedSession => "unverified_session",
            Self::BadPass(_) => "bad_pass",
            Self::EmptyReply => "empty_reply",
            Self::Parse(_) => "parse",
            Self::NotFound => "not_found",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::AgentMissing(_) => "agent_missing",
            Self::AgentFailed { .. } => "agent_failed",
            Self::Cycle(_) => "cycle",
            Self::Io(_) => "io",
        }
    }
}
impl std::fmt::Display for ContractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownKind(s) => write!(f, "Unknown agent kind: {s}"),
            Self::RiskyDir { reason, path } => {
                write!(f, "Refusing {} directory: {path}", reason.as_str())
            }
            Self::NeedAgents => write!(f, "At least two agents are required"),
            Self::TooManyAgy => write!(f, "Only one Agy agent is allowed"),
            Self::BadParallelism(n) => write!(f, "Invalid parallelism: {n}"),
            Self::BadBind(s) => write!(f, "Invalid bind host: {s}"),
            Self::BadTeam(s) => write!(f, "Invalid team: {s}"),
            Self::MissingGoal => write!(f, "Goal is required"),
            Self::MissingPrompt => write!(f, "Prompt is required"),
            Self::MissingSession => write!(f, "Session or output path is required"),
            Self::UnverifiedSession => write!(f, "Session origin is not verified"),
            Self::BadPass(s) => write!(f, "Invalid argument: {s}"),
            Self::EmptyReply => write!(f, "Agent reply is empty"),
            Self::Parse(s) => write!(f, "Parse error: {s}"),
            Self::NotFound => write!(f, "Not found"),
            Self::Cancelled => write!(f, "Cancelled"),
            Self::Timeout => write!(f, "Timed out"),
            Self::AgentMissing(s) => write!(f, "Agent not found: {s}"),
            Self::AgentFailed { exit, message } => {
                write!(f, "Agent failed (exit {exit:?}): {message}")
            }
            Self::Cycle(s) => write!(f, "Dependency cycle: {s}"),
            Self::Io(s) => write!(f, "I/O error: {s}"),
        }
    }
}
impl std::error::Error for ContractError {}

macro_rules! named_enum {
    ($name:ident, $rename:literal, { $($variant:ident => $name_str:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = $rename)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub fn as_str(self) -> &'static str { match self { $(Self::$variant => $name_str),+ } }
            pub fn parse(s: &str) -> Option<Self> { match s.trim().to_ascii_lowercase().as_str() { $($name_str => Some(Self::$variant),)+ _ => None } }
        }
    };
}
named_enum!(Kind, "lowercase", { Claude => "claude", Codex => "codex", Agy => "agy", Grok => "grok", Opencode => "opencode" });
impl Kind {
    pub fn bin(self) -> &'static str {
        self.as_str()
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Agy => "Agy",
            Self::Grok => "Grok",
            Self::Opencode => "OpenCode",
        }
    }
    pub fn all() -> [Kind; 5] {
        [
            Self::Claude,
            Self::Codex,
            Self::Agy,
            Self::Grok,
            Self::Opencode,
        ]
    }
}
named_enum!(Auto, "lowercase", { Full => "full", Safe => "safe" });
named_enum!(RelayMode, "lowercase", { Pair => "pair", Force => "force", Review => "review" });
named_enum!(RunKind, "snake_case", { Ask => "ask", Relay => "relay", Team => "team" });
named_enum!(RunStatus, "snake_case", { Queued => "queued", Running => "running", Succeeded => "succeeded", Failed => "failed", Cancelled => "cancelled", TimedOut => "timed_out" });
named_enum!(TaskStatus, "snake_case", { Pending => "pending", Ready => "ready", Running => "running", Succeeded => "succeeded", Failed => "failed", Cancelled => "cancelled", Skipped => "skipped", TimedOut => "timed_out" });
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RiskyReason {
    Home,
    Root,
}
impl RiskyReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Root => "root",
        }
    }
}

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
    pub fn new(kind: Kind, name: impl Into<String>) -> Self {
        Self {
            kind,
            name: name.into(),
            model: None,
            session: None,
            preset: false,
            has_run: false,
            extra: vec![],
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Argv {
    pub bin: String,
    pub args: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseOutcome {
    pub text: String,
    pub session: Option<String>,
    pub stats: String,
    pub is_error: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventRecord {
    pub id: i64,
    pub run_id: String,
    pub task_id: Option<String>,
    pub ts: String,
    pub kind: String,
    pub payload_json: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionRow {
    pub kind: Kind,
    pub dir: String,
    pub session_id: String,
    pub updated_at: String,
}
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
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Envelope<T: Serialize> {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}
impl<T: Serialize> Envelope<T> {
    pub fn success(data: T) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }
    pub fn failure(err: &ContractError) -> Envelope<()> {
        Envelope {
            ok: false,
            data: None,
            error: Some(ErrorBody {
                code: err.code().into(),
                message: err.to_string(),
            }),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientHit {
    pub kind: Kind,
    pub pid: u32,
    pub exe: String,
}
#[derive(Clone, Debug)]
pub struct CancelFlag {
    flag: Arc<AtomicBool>,
}
impl CancelFlag {
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
        }
    }
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}
impl Default for CancelFlag {
    fn default() -> Self {
        Self::new()
    }
}

mod args;
mod parse;
mod prompts;
mod security;
mod team;
pub use args::build_args;
pub use parse::{
    parse_agy, parse_claude, parse_codex, parse_grok, parse_opencode, strip_ansi, tail_one_line,
};
pub use prompts::{frame_ask, frame_relay, role_for};
pub use security::{
    check_bind, check_work_dir, clamp_parallelism, error_json, new_id, new_token, risky_dir,
    signals_done, state_dir, tokens_equal, validate_pass,
};
pub use team::{parse_team, validate_team};

#[cfg(test)]
mod tests;
