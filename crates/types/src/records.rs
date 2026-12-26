use serde::{Deserialize, Serialize};

use crate::{Auto, Kind, MessageRole, ModelSource, RelayMode, RunKind, RunStatus, Tag, TaskStatus};

/// One agent in a conversation, as the adapters need it to build a command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSlot {
    pub kind: Kind,
    pub name: String,
    /// The model passed to the CLI. `None` leaves the CLI on its own default.
    pub model: Option<String>,
    pub session: Option<String>,
    /// The session ID was chosen by rAInbow before the first turn (Grok).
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
            extra: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Argv {
    pub bin: String,
    pub args: Vec<String>,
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
    pub room_id: Option<String>,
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
    /// The model asked for. `None` means the CLI default.
    pub model: Option<String>,
    /// The model the CLI said it used, when it says so.
    pub model_used: Option<String>,
    pub session_id: Option<String>,
    pub worktree: Option<String>,
    pub exit_code: Option<i32>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub error: Option<String>,
    pub text: Option<String>,
    pub stats: Option<String>,
}

impl TaskRecord {
    pub fn new(run_id: &str, id: &str, name: &str, kind: Kind) -> Self {
        Self {
            id: id.to_owned(),
            run_id: run_id.to_owned(),
            name: name.to_owned(),
            kind,
            status: TaskStatus::Pending,
            depends: Vec::new(),
            prompt: String::new(),
            model: None,
            model_used: None,
            session_id: None,
            worktree: None,
            exit_code: None,
            started_at: None,
            finished_at: None,
            error: None,
            text: None,
            stats: None,
        }
    }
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
pub struct RoomRecord {
    pub id: String,
    pub name: String,
    pub topic: String,
    pub dir: String,
    pub auto: Auto,
    pub timeout_sec: u64,
    pub created_at: String,
    pub updated_at: String,
    pub closed_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemberRecord {
    pub room_id: String,
    pub name: String,
    pub kind: Kind,
    pub model: Option<String>,
    /// The persona the member speaks as: a built-in role, or one its brief describes.
    pub role: Option<String>,
    pub brief: String,
    pub seat: u32,
    pub session_id: Option<String>,
    /// The last room message this member has been shown.
    pub seen_message: i64,
    pub joined_at: String,
    pub left_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageRecord {
    pub id: i64,
    pub room_id: String,
    pub run_id: Option<String>,
    pub author: String,
    pub role: MessageRole,
    pub kind: Option<Kind>,
    pub model: Option<String>,
    pub text: String,
    pub stats: Option<String>,
    /// What the message is within a council.
    pub tag: Option<Tag>,
    pub ts: String,
}

/// A model rAInbow knows about for one CLI: listed by the CLI, added by hand, or seen in use.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelRow {
    pub kind: Kind,
    pub model: String,
    /// The display name the CLI gives the model, if it gives one.
    pub label: Option<String>,
    /// The full model name an alias turned out to run.
    pub resolved: Option<String>,
    pub source: ModelSource,
    pub used_at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentPref {
    /// The model passed when a request names none. `None` leaves the CLI default.
    pub default_model: Option<String>,
    /// The model the CLI reported when it ran on its own default.
    pub observed_default: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientHit {
    pub kind: Kind,
    pub pid: u32,
    pub exe: String,
}
