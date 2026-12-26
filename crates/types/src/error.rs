use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

/// Every failure rAInbow reports. `code` is stable and meant for scripts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Usage(String),
    UnknownKind(String),
    RiskyDir { reason: RiskyReason, path: String },
    NeedAgents,
    TooManyAgy,
    BadParallelism(u8),
    BadTeam(String),
    BadCouncil(String),
    BadRole(String),
    BadModel(String),
    BadName(String),
    BadPass(String),
    Cycle(String),
    MissingGoal,
    MissingPrompt,
    MissingSession,
    UnverifiedSession,
    NotFound(String),
    Ambiguous(String),
    Exists(String),
    Busy(String),
    RoomClosed(String),
    Forbidden(String),
    AgentMissing(String),
    AgentFailed { exit: Option<i32>, message: String },
    AgentError(String),
    EmptyReply,
    Parse(String),
    Cancelled,
    Timeout,
    Io(String),
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Usage(_) => "usage",
            Self::UnknownKind(_) => "unknown_kind",
            Self::RiskyDir { .. } => "risky_dir",
            Self::NeedAgents => "need_agents",
            Self::TooManyAgy => "too_many_agy",
            Self::BadParallelism(_) => "bad_parallelism",
            Self::BadTeam(_) => "bad_team",
            Self::BadCouncil(_) => "bad_council",
            Self::BadRole(_) => "bad_role",
            Self::BadModel(_) => "bad_model",
            Self::BadName(_) => "bad_name",
            Self::BadPass(_) => "bad_pass",
            Self::Cycle(_) => "cycle",
            Self::MissingGoal => "missing_goal",
            Self::MissingPrompt => "missing_prompt",
            Self::MissingSession => "missing_session",
            Self::UnverifiedSession => "unverified_session",
            Self::NotFound(_) => "not_found",
            Self::Ambiguous(_) => "ambiguous",
            Self::Exists(_) => "exists",
            Self::Busy(_) => "busy",
            Self::RoomClosed(_) => "room_closed",
            Self::Forbidden(_) => "forbidden",
            Self::AgentMissing(_) => "agent_missing",
            Self::AgentFailed { .. } => "agent_failed",
            Self::AgentError(_) => "agent_error",
            Self::EmptyReply => "empty_reply",
            Self::Parse(_) => "parse",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::Io(_) => "io",
        }
    }

    pub fn not_found(what: impl Into<String>) -> Self {
        Self::NotFound(what.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(s) | Self::Forbidden(s) => f.write_str(s),
            Self::UnknownKind(s) => write!(
                f,
                "Unknown agent kind: {s} (expected claude, codex, agy, grok or opencode)"
            ),
            Self::RiskyDir { reason, path } => {
                write!(
                    f,
                    "Refusing to run agents in the {} directory: {path}",
                    reason.as_str()
                )
            }
            Self::NeedAgents => f.write_str("At least two agents are required"),
            Self::TooManyAgy => f.write_str("A relay takes at most one Antigravity agent"),
            Self::BadParallelism(n) => write!(f, "Invalid parallelism: {n}"),
            Self::BadTeam(s) => write!(f, "Invalid team: {s}"),
            Self::BadCouncil(s) => write!(f, "Invalid council: {s}"),
            Self::BadRole(s) => write!(
                f,
                "Unknown role: {s}. `rainbow council roles` lists the built-in ones; any other needs a brief that describes it."
            ),
            Self::BadModel(s) => write!(f, "Invalid model name: {s}"),
            Self::BadName(s) => write!(f, "Invalid name: {s}"),
            Self::BadPass(s) => write!(f, "Argument is not allowed: {s}"),
            Self::Cycle(s) => write!(f, "Dependency cycle: {s}"),
            Self::MissingGoal => f.write_str("A goal is required"),
            Self::MissingPrompt => f.write_str("A prompt is required"),
            Self::MissingSession => f.write_str("No session to resume"),
            Self::UnverifiedSession => {
                f.write_str("Session was not created by rAInbow in this directory")
            }
            Self::NotFound(s) => write!(f, "{s} not found"),
            Self::Ambiguous(s) => write!(f, "More than one match for {s}"),
            Self::Exists(s) => write!(f, "{s} already exists"),
            Self::Busy(s) => write!(f, "Busy: {s}"),
            Self::RoomClosed(s) => write!(f, "Room {s} is closed"),
            Self::AgentMissing(s) => write!(f, "{s} is not installed or not on PATH"),
            Self::AgentFailed { exit, message } => {
                match exit {
                    Some(code) => write!(f, "Agent exited with status {code}")?,
                    None => f.write_str("Agent stopped abnormally")?,
                }
                if message.is_empty() {
                    Ok(())
                } else {
                    write!(f, ": {message}")
                }
            }
            Self::AgentError(s) => write!(f, "Agent reported an error: {s}"),
            Self::EmptyReply => f.write_str("Agent reply is empty"),
            Self::Parse(s) => write!(f, "Could not read the agent output: {s}"),
            Self::Cancelled => f.write_str("Cancelled"),
            Self::Timeout => f.write_str("Timed out"),
            Self::Io(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Error {}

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
