//! Types and rules shared by every rAInbow crate: agent kinds, records, command lines,
//! output parsers, prompts and the checks that keep agents out of risky places.

mod args;
mod cancel;
mod council;
mod error;
mod kinds;
mod parse;
mod prompts;
mod records;
mod security;
mod spec;
mod team;
mod time;

#[cfg(test)]
mod tests;

use std::time::Duration;

pub use args::{build_args, model_list_args};
pub use cancel::{CancelFlag, request_shutdown, shutdown_requested};
pub use council::{
    CHAIR, COUNCIL_ADAPTIVE_SEATS, COUNCIL_FIX_ROUNDS, COUNCIL_MAX_ROUNDS, COUNCIL_PARALLELISM,
    COUNCIL_ROUNDS, COUNCIL_SCHEMA, COUNCIL_THRESHOLD, Consensus, CouncilFile, CouncilMember,
    PERSONAS, Persona, approvals_needed, parse_council, parse_review, parse_roles, parse_vote,
    persona, role_name, role_title, threshold_percent, validate_role,
};
pub use error::{Error, Result, RiskyReason};
pub use kinds::{
    Auto, CouncilMode, Decided, Division, Kind, MessageRole, ModelSource, RelayMode, RunKind,
    RunStatus, SayMode, Tag, TaskStatus,
};
pub use parse::{
    Fault, Reply, parse_agy, parse_claude, parse_codex, parse_grok, parse_model_list,
    parse_opencode, strip_ansi, tail_one_line,
};
pub use prompts::{
    RelayTurn, RoomAsk, RoomTurn, frame_ask, frame_handoff, frame_relay, frame_room,
};
pub use records::{
    AgentPref, AgentSlot, Argv, ClientHit, EventRecord, MemberRecord, MessageRecord, ModelRow,
    RoomRecord, RunRecord, SessionRow, TaskRecord,
};
pub use security::{
    check_work_dir, clamp_parallelism, new_id, new_token, no_follow, risky_dir, signals_done,
    state_dir, tokens_equal, validate_pass,
};
pub use spec::{
    AgentSpec, Catalog, DEFAULT_MODEL, agent_title, builtin_models, model_title, roster_names,
    validate_model, validate_name,
};
pub use team::{TeamFile, TeamTask, parse_team};
pub use time::{now, parse_utc, unix_now, utc};

pub const NAME: &str = "rAInbow";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// An agent ends its reply with this token to say the goal is met.
pub const STOP_TOKEN: &str = "<<RAINBOW_DONE>>";
/// The author of messages typed by the person running rAInbow.
pub const OPERATOR: &str = "you";

pub const DEFAULT_TIMEOUT_SEC: u64 = 900;
pub const ASK_TIMEOUT_SEC: u64 = 600;
pub const RELAY_ROUNDS_CLI: u32 = 12;
pub const RELAY_ROUNDS_MCP: u32 = 8;
pub const RELAY_AGREE_DEFAULT: u32 = 2;
pub const ROOM_RELAY_ROUNDS: u32 = 8;
/// Seats around the table of a room.
pub const ROOM_MAX_MEMBERS: usize = 16;
pub const DEFAULT_PARALLELISM: u8 = 2;
pub const MIN_PARALLELISM: u8 = 1;
pub const MAX_PARALLELISM: u8 = 6;
pub const TEAM_SCHEMA: u32 = 1;
/// Largest piece of earlier conversation quoted into one prompt, in bytes.
pub const PROMPT_CLAMP: usize = 120_000;

pub const STATE_DIR_NAME: &str = "rainbow";
pub const STATE_DIR_MODE: u32 = 0o700;
pub const STATE_FILE_MODE: u32 = 0o600;
pub const DB_FILENAME: &str = "state.sqlite";
pub const SCHEMA_SQL: &str = include_str!("schema.sql");
pub const SCHEMA_VERSION: u32 = 2;
pub const TOKEN_FILENAME: &str = "web.token";
pub const WEB_TOKEN_BYTES: usize = 32;
pub const WEB_PORT_DEFAULT: u16 = 7391;

/// How often a blocked turn checks whether its run was cancelled.
pub const CANCEL_POLL: Duration = Duration::from_millis(200);
/// How long a killed process is waited for before it is left to a reaper thread.
pub const KILL_WAIT: Duration = Duration::from_secs(5);
/// A run tells the store it is alive this often, in seconds.
pub const HEARTBEAT_SEC: i64 = 5;
/// A run that has not done so for this long belongs to a process that is gone.
pub const STALE_AFTER_SEC: i64 = 30;

pub const EVENT_KINDS: &[&str] = &[
    "reply",
    "error",
    "done",
    "task_ready",
    "task_start",
    "task_end",
    "run_status",
    "log",
    "cancel",
    "tally",
    "decision",
];
