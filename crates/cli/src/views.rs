//! What rAInbow shows about its state. The terminal, MCP clients and the dashboard all
//! receive these shapes; `agent` is always the CLI with its model in parentheses.
use rainbow_agents::which;
use rainbow_orch::Tally;
use rainbow_store::{RunFilter, Store};
use rainbow_types::{
    Catalog, Decided, EventRecord, Kind, MemberRecord, MessageRecord, MessageRole, ModelSource,
    Result, RoomRecord, RunKind, RunRecord, RunStatus, TaskRecord, TaskStatus, builtin_models,
    model_list_args, model_title, role_title,
};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, Serialize)]
pub struct AgentView {
    pub kind: Kind,
    pub label: &'static str,
    /// For example `Codex (ChatGPT, GPT-6.2 Sol)`: what a request that names no model runs.
    pub agent: String,
    pub bin: &'static str,
    pub on_path: bool,
    pub path: Option<String>,
    /// The model chosen with `rainbow models default`, if any.
    pub default_model: Option<String>,
    /// The model the CLI reported when it last ran on its own default.
    pub observed_default: Option<String>,
}

pub fn agents(catalog: &Catalog) -> Vec<AgentView> {
    Kind::ALL
        .iter()
        .map(|&kind| {
            let path = which(kind);
            let pref = catalog.pref(kind);
            AgentView {
                kind,
                label: kind.label(),
                agent: catalog.default_title(kind),
                bin: kind.bin(),
                on_path: path.is_some(),
                path: path.map(|path| path.display().to_string()),
                default_model: pref.default_model,
                observed_default: pref.observed_default,
            }
        })
        .collect()
}

/// A name shown next to an agent title when the two differ: `reviewer · Claude (Sonnet)`.
pub fn speaker(name: &str, kind: Kind, title: &str) -> String {
    if name.eq_ignore_ascii_case(kind.label()) {
        title.to_owned()
    } else {
        format!("{name} · {title}")
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TaskView {
    #[serde(flatten)]
    pub record: TaskRecord,
    pub agent: String,
}

fn task_view(catalog: &Catalog, record: TaskRecord) -> TaskView {
    TaskView {
        agent: catalog.title_after(
            record.kind,
            record.model.as_deref(),
            record.model_used.as_deref(),
        ),
        record,
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Progress {
    pub total: u32,
    pub open: u32,
    pub running: u32,
    pub succeeded: u32,
    pub failed: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct RunSummary {
    #[serde(flatten)]
    pub record: RunRecord,
    /// The name of the room this run belongs to.
    pub room: Option<String>,
    /// Who takes part, each with their model.
    pub agents: Vec<String>,
    pub progress: Progress,
}

#[derive(Clone, Debug, Serialize)]
pub struct RunView {
    pub run: RunSummary,
    pub tasks: Vec<TaskView>,
}

pub fn run_view(store: &Store, catalog: &Catalog, record: RunRecord) -> Result<RunView> {
    let tasks: Vec<TaskView> = store
        .tasks(&record.id)?
        .into_iter()
        .map(|task| task_view(catalog, task))
        .collect();
    let mut progress = Progress::default();
    let mut agents = Vec::new();
    for task in &tasks {
        progress.total += 1;
        match task.record.status {
            TaskStatus::Running => progress.running += 1,
            TaskStatus::Succeeded => progress.succeeded += 1,
            TaskStatus::Failed | TaskStatus::TimedOut => progress.failed += 1,
            _ => {}
        }
        if task.record.status.is_open() {
            progress.open += 1;
        }
        if !agents.contains(&task.agent) {
            agents.push(task.agent.clone());
        }
    }
    let room = match &record.room_id {
        Some(id) => store.get_room(id).ok().map(|room| room.name),
        None => None,
    };
    Ok(RunView {
        run: RunSummary {
            record,
            room,
            agents,
            progress,
        },
        tasks,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct EventView {
    pub id: i64,
    pub run_id: String,
    pub task_id: Option<String>,
    pub ts: String,
    pub kind: String,
    pub payload: Value,
}

impl From<EventRecord> for EventView {
    fn from(event: EventRecord) -> Self {
        Self {
            payload: serde_json::from_str(&event.payload_json).unwrap_or(Value::Null),
            id: event.id,
            run_id: event.run_id,
            task_id: event.task_id,
            ts: event.ts,
            kind: event.kind,
        }
    }
}

/// What a member of a room is doing, judged by the room's current or latest run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MemberState {
    Idle,
    Queued,
    Working,
    Replied,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemberView {
    pub name: String,
    pub kind: Kind,
    pub agent: String,
    /// The member's own model. `None` follows the default for the CLI.
    pub model: Option<String>,
    /// The role the member speaks as, and that role as people read it.
    pub role: Option<String>,
    pub role_title: Option<String>,
    pub brief: String,
    pub seat: u32,
    pub installed: bool,
    pub joined_at: String,
    pub left_at: Option<String>,
    /// The member has a conversation with its CLI to come back to.
    pub has_session: bool,
    pub state: MemberState,
    /// When the member started working, while it works.
    pub since: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RoomView {
    #[serde(flatten)]
    pub record: RoomRecord,
    pub members: Vec<MemberView>,
    /// The run that holds the room while its members work.
    pub active_run: Option<String>,
    pub messages: u32,
    /// Where the latest council held in the room stands.
    pub council: Option<CouncilState>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CouncilState {
    pub run_id: String,
    pub status: RunStatus,
    pub motion: String,
    /// Voting rounds the council may take before the chair decides.
    pub rounds: u32,
    /// Approvals a proposal needs, in percent of the voting members.
    pub threshold: u32,
    pub tallies: Vec<Tally>,
    pub outcome: Option<Decided>,
    /// The message that holds the decision.
    pub decision: Option<i64>,
}

fn council_state(store: &Store, room_id: &str) -> Result<Option<CouncilState>> {
    let Some(run) = store
        .list_runs(&RunFilter {
            kind: Some(RunKind::Council),
            room_id: Some(room_id.to_owned()),
            limit: 1,
            ..RunFilter::default()
        })?
        .pop()
    else {
        return Ok(None);
    };
    let tallies = store
        .events_of(&run.id, "tally")?
        .iter()
        .filter_map(|event| serde_json::from_str(&event.payload_json).ok())
        .collect();
    let decided: Option<Value> = store
        .events_of(&run.id, "decision")?
        .last()
        .and_then(|event| serde_json::from_str(&event.payload_json).ok());
    let field = |name: &str| decided.as_ref().and_then(|value| value.get(name));
    Ok(Some(CouncilState {
        outcome: field("outcome")
            .and_then(Value::as_str)
            .and_then(Decided::parse),
        decision: field("decision").and_then(Value::as_i64),
        tallies,
        status: run.status,
        motion: run.goal,
        rounds: run.rounds,
        threshold: run.agree,
        run_id: run.id,
    }))
}

pub fn room_view(store: &Store, catalog: &Catalog, record: RoomRecord) -> Result<RoomView> {
    let active = store.room_active_run(&record.id)?;
    let latest = match &active {
        Some(run) => Some(run.clone()),
        None => store
            .list_runs(&RunFilter {
                room_id: Some(record.id.clone()),
                limit: 1,
                ..RunFilter::default()
            })?
            .pop(),
    };
    let tasks = match &latest {
        Some(run) => store.tasks(&run.id)?,
        None => Vec::new(),
    };
    let members = store
        .members(&record.id, false)?
        .into_iter()
        .map(|member| member_view(catalog, member, active.is_some(), &tasks))
        .collect();
    Ok(RoomView {
        messages: store.message_count(&record.id)?,
        council: council_state(store, &record.id)?,
        active_run: active.map(|run| run.id),
        members,
        record,
    })
}

fn member_view(
    catalog: &Catalog,
    member: MemberRecord,
    working: bool,
    tasks: &[TaskRecord],
) -> MemberView {
    // A member can have several turns in one run; the last one says where it stands.
    let task = tasks.iter().rfind(|task| task.name == member.name);
    let (state, since, error) = match task.map(|task| (task.status, task)) {
        Some((TaskStatus::Running, task)) => (MemberState::Working, task.started_at.clone(), None),
        Some((TaskStatus::Pending | TaskStatus::Ready, _)) if working => {
            (MemberState::Queued, None, None)
        }
        Some((TaskStatus::Succeeded, _)) if working => (MemberState::Replied, None, None),
        Some((TaskStatus::Failed | TaskStatus::TimedOut, task)) => {
            (MemberState::Failed, None, task.error.clone())
        }
        _ => (MemberState::Idle, None, None),
    };
    let model = catalog.choose(member.kind, member.model.as_deref());
    MemberView {
        agent: catalog.title(member.kind, model.as_deref()),
        installed: which(member.kind).is_some(),
        has_session: member.session_id.is_some(),
        name: member.name,
        kind: member.kind,
        model: member.model,
        role_title: member.role.as_deref().map(role_title),
        role: member.role,
        brief: member.brief,
        seat: member.seat,
        joined_at: member.joined_at,
        left_at: member.left_at,
        state,
        since,
        error,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MessageView {
    #[serde(flatten)]
    pub record: MessageRecord,
    /// For a message from an agent: the CLI with the model that wrote it.
    pub agent: Option<String>,
}

pub fn message_view(catalog: &Catalog, record: MessageRecord) -> MessageView {
    let agent = match (record.role, record.kind) {
        (MessageRole::Agent, Some(kind)) => Some(catalog.title(kind, record.model.as_deref())),
        _ => None,
    };
    MessageView { record, agent }
}

#[derive(Clone, Debug, Serialize)]
pub struct RoomDetail {
    pub room: RoomView,
    pub messages: Vec<MessageView>,
    /// The room has messages older than the ones returned.
    pub earlier: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelView {
    pub model: String,
    pub title: String,
    /// The full name an alias turned out to run.
    pub resolved: Option<String>,
    /// `builtin`, `discovered`, `added` or `used`.
    pub source: &'static str,
    pub used_at: Option<String>,
    pub is_default: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct KindModels {
    pub kind: Kind,
    pub label: &'static str,
    pub agent: String,
    pub installed: bool,
    pub default_model: Option<String>,
    pub observed_default: Option<String>,
    /// The CLI has a command that lists its models.
    pub can_discover: bool,
    pub models: Vec<ModelView>,
}

pub fn kind_models(catalog: &Catalog, kind: Kind) -> KindModels {
    let pref = catalog.pref(kind);
    let is_default = |model: &str| pref.default_model.as_deref() == Some(model);
    let mut models: Vec<ModelView> = catalog
        .models(kind)
        .map(|row| ModelView {
            model: row.model.clone(),
            title: row
                .label
                .clone()
                .unwrap_or_else(|| model_title(row.resolved.as_deref().unwrap_or(&row.model))),
            resolved: row.resolved.clone(),
            source: match row.source {
                ModelSource::Discovered => "discovered",
                ModelSource::Added => "added",
                ModelSource::Used => "used",
            },
            used_at: row.used_at.clone(),
            is_default: is_default(&row.model),
        })
        .collect();
    for name in builtin_models(kind) {
        if !models.iter().any(|known| known.model == *name) {
            models.push(ModelView {
                model: (*name).to_owned(),
                title: model_title(name),
                resolved: None,
                source: "builtin",
                used_at: None,
                is_default: is_default(name),
            });
        }
    }
    KindModels {
        kind,
        label: kind.label(),
        agent: catalog.default_title(kind),
        installed: which(kind).is_some(),
        default_model: pref.default_model,
        observed_default: pref.observed_default,
        can_discover: model_list_args(kind).is_some(),
        models,
    }
}

/// Whether a run is over, and how.
pub fn outcome(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => "queued",
        RunStatus::Running => "running",
        RunStatus::Succeeded => "succeeded",
        RunStatus::Failed => "failed",
        RunStatus::Cancelled => "cancelled",
        RunStatus::TimedOut => "timed out",
    }
}
