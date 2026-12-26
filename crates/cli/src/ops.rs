//! Every operation rAInbow offers, once. The terminal, the MCP server and the dashboard
//! all end up here, so they cannot drift apart.
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rainbow_agents::{list_models, which};
use rainbow_orch::{
    AskIn, AskOut, CouncilIn, CouncilOut, CouncilPlan, CouncilRules, RelayIn, RelayOut, Resume,
    RoomNew, SayIn, SayOut, Seat, TeamIn, TeamPlan, ask_prepare, council_plan, council_prepare,
    relay_prepare, relay_preview, say_prepare, team_plan, team_prepare,
};
use rainbow_store::{RunFilter, Store};
use rainbow_types::{
    ASK_TIMEOUT_SEC, AgentSpec, Argv, Auto, CANCEL_POLL, COUNCIL_MAX_ROUNDS, COUNCIL_PARALLELISM,
    COUNCIL_THRESHOLD, CancelFlag, CouncilFile, CouncilMode, DEFAULT_MODEL, DEFAULT_TIMEOUT_SEC,
    Error, Kind, NAME, PERSONAS, Persona, RELAY_AGREE_DEFAULT, RELAY_ROUNDS_CLI, RELAY_ROUNDS_MCP,
    ROOM_MAX_MEMBERS, RelayMode, Result, RunKind, RunStatus, SCHEMA_VERSION, SayMode, TeamFile,
    VERSION, check_work_dir, parse_council, parse_team, threshold_percent, validate_model,
    validate_pass,
};
use serde::{Deserialize, Serialize};

use crate::app::{Call, Caller, Slot};
use crate::views::{
    AgentView, EventView, KindModels, MessageView, RoomDetail, RoomView, RunSummary, RunView,
    agents, kind_models, message_view, room_view, run_view,
};

/// How long `run_wait` waits when an MCP client or the dashboard names no limit.
const WAIT_DEFAULT_SEC: u64 = 300;
const TEAM_FILE_LIMIT: u64 = 4 * 1024 * 1024;

/// A run that carries on in the background.
#[derive(Clone, Debug, Serialize)]
pub struct Started {
    pub run_id: String,
    pub status: RunStatus,
}

/// What an operation that starts a run returns: its result, or the run to watch.
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum Outcome<T> {
    Done(T),
    Started(Started),
}

fn usage(message: impl Into<String>) -> Error {
    Error::Usage(message.into())
}

/// The dashboard drives agents in full mode only when it was started to allow that.
fn allow(call: &Call, auto: Auto) -> Result<()> {
    match call.caller {
        Caller::Web {
            allow_full: false, ..
        } if auto == Auto::Full => Err(Error::Forbidden(
            "Agents in full mode can be driven from the dashboard only when it runs with --allow-full"
                .into(),
        )),
        _ => Ok(()),
    }
}

/// The dashboard never waits; an MCP client chooses; the terminal always does.
fn background(call: &Call, wait: Option<bool>, wait_default: bool) -> Result<Option<Slot>> {
    let detach = match call.caller {
        Caller::Cli => false,
        Caller::Mcp => !wait.unwrap_or(wait_default),
        Caller::Web { .. } => true,
    };
    detach.then(|| call.app.jobs().reserve()).transpose()
}

fn cancel_for(call: &Call, slot: &Option<Slot>) -> CancelFlag {
    match slot {
        Some(_) => CancelFlag::new(),
        None => call.cancel.clone(),
    }
}

fn launch<T: Send + 'static>(
    call: &Call,
    slot: Option<Slot>,
    run_id: &str,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<Outcome<T>> {
    (call.started)(run_id);
    match slot {
        Some(slot) => {
            // Whatever the run ends with is on record; nobody waits for the value.
            slot.run(move || drop(work()))?;
            Ok(Outcome::Started(Started {
                run_id: run_id.to_owned(),
                status: RunStatus::Running,
            }))
        }
        None => work().map(Outcome::Done),
    }
}

fn dir_or_current(dir: Option<PathBuf>) -> PathBuf {
    dir.unwrap_or_else(|| PathBuf::from("."))
}

fn reader(call: &Call, what: impl FnOnce() -> String) -> Result<Arc<Store>> {
    call.app.read()?.ok_or_else(|| Error::not_found(what()))
}

// ---------------------------------------------------------------- about this installation

#[derive(Clone, Debug, Serialize)]
pub struct VersionView {
    pub name: &'static str,
    pub version: &'static str,
}

pub fn version() -> VersionView {
    VersionView {
        name: NAME,
        version: VERSION,
    }
}

pub fn list_ais(call: &Call) -> Result<Vec<AgentView>> {
    Ok(agents(&call.app.catalog()?))
}

#[derive(Clone, Debug, Serialize)]
pub struct ClientView {
    pub kind: Kind,
    pub label: &'static str,
    pub pid: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct DoctorView {
    pub name: &'static str,
    pub version: &'static str,
    pub ais: Vec<AgentView>,
    /// The supported client this process runs under, if any.
    pub open_client: Option<ClientView>,
    pub state_dir: String,
    pub state_exists: bool,
    pub schema: u32,
    pub mcp_protocols: Vec<&'static str>,
}

pub fn doctor(call: &Call) -> Result<DoctorView> {
    let store = call.app.read()?;
    Ok(DoctorView {
        name: NAME,
        version: VERSION,
        ais: list_ais(call)?,
        open_client: crate::client::detect().map(|hit| ClientView {
            kind: hit.kind,
            label: hit.kind.label(),
            pid: hit.pid,
        }),
        state_dir: call.app.state_dir().display().to_string(),
        state_exists: store.is_some(),
        schema: SCHEMA_VERSION,
        mcp_protocols: crate::mcp::protocols().collect(),
    })
}

// ---------------------------------------------------------------- ask

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskArgs {
    pub prompt: String,
    pub cwd: Option<PathBuf>,
    pub session: Option<String>,
    #[serde(default, rename = "continue")]
    pub resume: bool,
    pub model: Option<String>,
    pub auto: Option<Auto>,
    pub timeout: Option<u64>,
    #[serde(default)]
    pub pass: Vec<String>,
    pub wait: Option<bool>,
}

/// Refuses, before the state is touched, a request for a CLI that is not installed.
fn installed(kinds: impl IntoIterator<Item = Kind>) -> Result<()> {
    match kinds.into_iter().find(|kind| which(*kind).is_none()) {
        Some(kind) => Err(Error::AgentMissing(kind.bin().into())),
        None => Ok(()),
    }
}

pub fn ask(call: &Call, kind: Kind, args: AskArgs) -> Result<Outcome<AskOut>> {
    let auto = args.auto.unwrap_or(Auto::Safe);
    allow(call, auto)?;
    let resume = match (args.session, args.resume) {
        (Some(_), true) => return Err(usage("Continue the latest session or name one, not both")),
        (Some(id), false) => Resume::Session(id),
        (None, true) => Resume::Latest,
        (None, false) => Resume::New,
    };
    // Checked before the state is touched, so a refused request leaves nothing behind.
    let dir = check_work_dir(&dir_or_current(args.cwd))?;
    validate_pass(kind, &args.pass)?;
    if args.prompt.trim().is_empty() {
        return Err(Error::MissingPrompt);
    }
    installed([kind])?;
    let slot = background(call, args.wait, true)?;
    let prepared = ask_prepare(
        &call.app.store()?,
        AskIn {
            kind,
            prompt: args.prompt,
            dir,
            auto,
            model: args.model,
            resume,
            pass: args.pass,
            timeout_sec: args.timeout.unwrap_or(ASK_TIMEOUT_SEC),
            cancel: cancel_for(call, &slot),
            parent_client: call.app.parent_client(),
        },
    )?;
    let id = prepared.id().to_owned();
    launch(call, slot, &id, move || prepared.execute())
}

// ---------------------------------------------------------------- relay

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayArgs {
    pub goal: String,
    pub agents: Option<Vec<AgentSpec>>,
    /// A model for every agent of a kind that names none itself.
    #[serde(default)]
    pub models: BTreeMap<Kind, String>,
    #[serde(default)]
    pub pass: HashMap<Kind, Vec<String>>,
    pub mode: Option<RelayMode>,
    pub rounds: Option<u32>,
    pub agree: Option<u32>,
    pub cwd: Option<PathBuf>,
    pub auto: Option<Auto>,
    pub timeout: Option<u64>,
    pub wait: Option<bool>,
}

fn relay_input(call: &Call, args: RelayArgs, cancel: CancelFlag) -> Result<RelayIn> {
    let auto = args.auto.unwrap_or(Auto::Safe);
    allow(call, auto)?;
    let mut agents = args
        .agents
        .unwrap_or_else(|| vec![AgentSpec::of(Kind::Claude), AgentSpec::of(Kind::Codex)]);
    for (kind, model) in &args.models {
        validate_model(model)?;
        for agent in agents.iter_mut().filter(|a| a.kind == *kind) {
            agent.model.get_or_insert_with(|| model.clone());
        }
    }
    for (kind, tokens) in &args.pass {
        validate_pass(*kind, tokens)?;
    }
    Ok(RelayIn {
        goal: args.goal,
        agents,
        pass: args.pass,
        mode: args.mode.unwrap_or(RelayMode::Pair),
        auto,
        dir: check_work_dir(&dir_or_current(args.cwd))?,
        rounds: args.rounds.unwrap_or(match call.caller {
            Caller::Cli => RELAY_ROUNDS_CLI,
            Caller::Mcp | Caller::Web { .. } => RELAY_ROUNDS_MCP,
        }),
        agree: args.agree.unwrap_or(RELAY_AGREE_DEFAULT),
        timeout_sec: args.timeout.unwrap_or(DEFAULT_TIMEOUT_SEC),
        cancel,
        parent_client: call.app.parent_client(),
    })
}

pub fn relay(call: &Call, args: RelayArgs) -> Result<Outcome<RelayOut>> {
    let slot = background(call, args.wait, true)?;
    let input = relay_input(call, args, cancel_for(call, &slot))?;
    installed(input.agents.iter().map(|agent| agent.kind))?;
    let prepared = relay_prepare(&call.app.store()?, input)?;
    let id = prepared.id().to_owned();
    launch(call, slot, &id, move || prepared.execute())
}

/// The command line the first turn of a relay would run. Nothing is stored or started.
pub fn relay_dry(call: &Call, args: RelayArgs) -> Result<Argv> {
    let input = relay_input(call, args, CancelFlag::new())?;
    relay_preview(&call.app.catalog()?, &input)
}

// ---------------------------------------------------------------- team

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamArgs {
    /// A team file on this machine.
    pub path: Option<PathBuf>,
    /// The text of a team file.
    pub toml: Option<String>,
    pub cwd: Option<PathBuf>,
    pub parallelism: Option<u8>,
    pub wait: Option<bool>,
}

fn file_text(path: &Path) -> Result<String> {
    let io =
        |e: std::io::Error| Error::Io(format!("Could not read {}: {}", path.display(), e.kind()));
    if !fs::metadata(path).map_err(io)?.is_file() {
        return Err(Error::Io(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let mut text = String::new();
    fs::File::open(path)
        .map_err(io)?
        .take(TEAM_FILE_LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(io)?;
    if text.len() as u64 > TEAM_FILE_LIMIT {
        return Err(Error::Io(format!(
            "{} is larger than 4 MiB",
            path.display()
        )));
    }
    Ok(text)
}

/// The text of a file given on the command line, such as a goal or a team file.
pub fn read_text_file(path: &Path) -> Result<String> {
    file_text(path)
}

fn team_file(args: &TeamArgs) -> Result<TeamFile> {
    let text = match (&args.path, &args.toml) {
        (Some(path), None) => file_text(path)?,
        (None, Some(toml)) => toml.clone(),
        _ => {
            return Err(Error::BadTeam(
                "Give a team file by path or as text, one of the two".into(),
            ));
        }
    };
    parse_team(&text)
}

pub fn team_check(call: &Call, args: TeamArgs) -> Result<TeamPlan> {
    let file = team_file(&args)?;
    Ok(team_plan(&call.app.catalog()?, &file))
}

pub fn team_run(call: &Call, args: TeamArgs) -> Result<Outcome<RunView>> {
    let file = team_file(&args)?;
    allow(call, file.auto.unwrap_or(Auto::Safe))?;
    let dir = dir_or_current(args.cwd);
    check_work_dir(&match &file.dir {
        Some(dir) => PathBuf::from(dir),
        None => dir.clone(),
    })?;
    installed(file.task.iter().map(|task| task.kind))?;
    // An MCP client gets the run ID at once unless it asks to wait, as before 0.3.
    let slot = background(call, args.wait, false)?;
    let store = call.app.store()?;
    let prepared = team_prepare(
        &store,
        TeamIn {
            file,
            dir,
            parallelism: args.parallelism,
            cancel: cancel_for(call, &slot),
            parent_client: call.app.parent_client(),
        },
    )?;
    let id = prepared.id().to_owned();
    let run_id = id.clone();
    launch(call, slot, &id, move || {
        prepared.execute()?;
        run_view(&store, &store.catalog()?, store.get_run(&run_id)?)
    })
}

// ---------------------------------------------------------------- runs

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunListArgs {
    pub status: Option<RunStatus>,
    pub kind: Option<RunKind>,
    /// A room's name or ID: only the runs of that room.
    pub room: Option<String>,
    #[serde(default)]
    pub active: bool,
    pub limit: Option<u32>,
}

pub fn run_list(call: &Call, args: RunListArgs) -> Result<Vec<RunSummary>> {
    let Some(store) = call.app.read()? else {
        return Ok(Vec::new());
    };
    let room_id = match &args.room {
        Some(room) => Some(store.find_room(room)?.id),
        None => None,
    };
    let catalog = store.catalog()?;
    store
        .list_runs(&RunFilter {
            status: args.status,
            kind: args.kind,
            room_id,
            active: args.active,
            limit: args.limit.unwrap_or(30).clamp(1, 500),
        })?
        .into_iter()
        .map(|record| Ok(run_view(&store, &catalog, record)?.run))
        .collect()
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRef {
    /// A run ID, or its first characters.
    pub run_id: String,
}

fn find_run(call: &Call, key: &str) -> Result<(Arc<Store>, rainbow_types::RunRecord)> {
    let store = reader(call, || format!("Run {key}"))?;
    let record = store.find_run(key)?;
    Ok((store, record))
}

pub fn run_status(call: &Call, args: RunRef) -> Result<RunView> {
    let (store, record) = find_run(call, &args.run_id)?;
    run_view(&store, &store.catalog()?, record)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunLogsArgs {
    pub run_id: String,
    /// Only events after this event ID.
    #[serde(default)]
    pub after: u64,
    pub limit: Option<u32>,
}

pub fn run_logs(call: &Call, args: RunLogsArgs) -> Result<Vec<EventView>> {
    let (store, record) = find_run(call, &args.run_id)?;
    let after = i64::try_from(args.after).map_err(|_| usage("The event cursor is too large"))?;
    Ok(store
        .events_after(&record.id, after, args.limit.unwrap_or(500).clamp(1, 2000))?
        .into_iter()
        .map(EventView::from)
        .collect())
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunWaitArgs {
    pub run_id: String,
    /// Stop waiting after this many seconds and report the run as it is.
    pub timeout: Option<u64>,
}

pub fn run_wait(call: &Call, args: RunWaitArgs) -> Result<RunView> {
    let (store, mut record) = find_run(call, &args.run_id)?;
    (call.started)(&record.id);
    let limit = match (args.timeout, call.caller) {
        (Some(seconds), _) => Some(seconds),
        (None, Caller::Cli) => None,
        (None, Caller::Mcp | Caller::Web { .. }) => Some(WAIT_DEFAULT_SEC),
    }
    .map(Duration::from_secs);
    let start = Instant::now();
    while record.status.is_active() && limit.is_none_or(|limit| start.elapsed() < limit) {
        if call.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        thread::sleep(CANCEL_POLL);
        // The owner of the run may have died; reading through the app notices that.
        call.app.read()?;
        record = store.get_run(&record.id)?;
    }
    run_view(&store, &store.catalog()?, record)
}

#[derive(Clone, Debug, Serialize)]
pub struct CancelView {
    pub run_id: String,
    pub status: RunStatus,
    /// False when the run was already over.
    pub cancel_requested: bool,
}

pub fn run_cancel(call: &Call, args: RunRef) -> Result<CancelView> {
    let (_, record) = find_run(call, &args.run_id)?;
    let active = record.status.is_active();
    if active {
        call.app.store()?.request_cancel(&record.id)?;
    }
    Ok(CancelView {
        run_id: record.id,
        status: record.status,
        cancel_requested: active,
    })
}

// ---------------------------------------------------------------- models

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelsArgs {
    pub kind: Option<Kind>,
}

fn kinds(kind: Option<Kind>) -> Vec<Kind> {
    match kind {
        Some(kind) => vec![kind],
        None => Kind::ALL.to_vec(),
    }
}

pub fn models(call: &Call, args: ModelsArgs) -> Result<Vec<KindModels>> {
    let catalog = call.app.catalog()?;
    Ok(kinds(args.kind)
        .into_iter()
        .map(|kind| kind_models(&catalog, kind))
        .collect())
}

#[derive(Clone, Debug, Serialize)]
pub struct Discovery {
    pub kind: Kind,
    pub label: &'static str,
    /// How many models the CLI listed. `None` when it was not asked or could not answer.
    pub found: Option<usize>,
    /// Why there is no listing: not installed, no such command, or the CLI's own error.
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiscoverView {
    pub asked: Vec<Discovery>,
    pub models: Vec<KindModels>,
}

/// Ask the installed CLIs which models they offer and remember the answers.
pub fn discover_models(call: &Call, args: ModelsArgs) -> Result<DiscoverView> {
    // The CLIs only print a list; a neutral directory keeps them out of any project.
    let dir = std::env::temp_dir();
    let mut asked = Vec::new();
    for kind in kinds(args.kind) {
        let (found, note) = if which(kind).is_none() {
            (
                None,
                Some(Error::AgentMissing(kind.bin().into()).to_string()),
            )
        } else {
            match list_models(kind, &dir, &call.cancel) {
                Ok(Some(listed)) => {
                    call.app.store()?.put_discovered(kind, &listed)?;
                    (Some(listed.len()), None)
                }
                Ok(None) => (
                    None,
                    Some(format!("{} has no command that lists models", kind.label())),
                ),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => (None, Some(error.to_string())),
            }
        };
        asked.push(Discovery {
            kind,
            label: kind.label(),
            found,
            note,
        });
    }
    Ok(DiscoverView {
        asked,
        models: models(call, args)?,
    })
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefaultModelArgs {
    pub kind: Kind,
    /// `null` or `default` goes back to the CLI's own default.
    pub model: Option<String>,
}

pub fn set_default_model(call: &Call, args: DefaultModelArgs) -> Result<KindModels> {
    let model = args.model.filter(|model| model != DEFAULT_MODEL);
    if let Some(model) = &model {
        validate_model(model)?;
    }
    let store = call.app.store()?;
    store.set_default_model(args.kind, model.as_deref())?;
    Ok(kind_models(&store.catalog()?, args.kind))
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelArgs {
    pub kind: Kind,
    pub model: String,
    /// A readable name for the model.
    pub label: Option<String>,
}

pub fn add_model(call: &Call, args: ModelArgs) -> Result<KindModels> {
    validate_model(&args.model)?;
    if args.model == DEFAULT_MODEL {
        return Err(Error::BadModel("\"default\" is not a model name".into()));
    }
    let store = call.app.store()?;
    store.add_model(args.kind, &args.model, args.label.as_deref())?;
    Ok(kind_models(&store.catalog()?, args.kind))
}

pub fn remove_model(call: &Call, args: ModelArgs) -> Result<KindModels> {
    let store = reader(call, || format!("Model {}", args.model))?;
    // Looked up read-only first, so a typo does not create the state.
    if !store
        .catalog()?
        .models(args.kind)
        .any(|row| row.model == args.model)
    {
        return Err(Error::not_found(format!("Model {}", args.model)));
    }
    let store = call.app.store()?;
    store.remove_model(args.kind, &args.model)?;
    if store.catalog()?.pref(args.kind).default_model.as_deref() == Some(&args.model) {
        store.set_default_model(args.kind, None)?;
    }
    Ok(kind_models(&store.catalog()?, args.kind))
}

// ---------------------------------------------------------------- rooms

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomCreateArgs {
    pub name: String,
    #[serde(default)]
    pub agents: Vec<AgentSpec>,
    #[serde(default)]
    pub topic: String,
    pub cwd: Option<PathBuf>,
    pub auto: Option<Auto>,
    pub timeout: Option<u64>,
}

pub fn room_create(call: &Call, args: RoomCreateArgs) -> Result<RoomView> {
    let auto = args.auto.unwrap_or(Auto::Safe);
    allow(call, auto)?;
    let dir = check_work_dir(&dir_or_current(args.cwd))?;
    let store = call.app.store()?;
    let room = rainbow_orch::room_create(
        &store,
        RoomNew {
            name: args.name,
            topic: args.topic,
            dir,
            auto,
            timeout_sec: args.timeout.unwrap_or(DEFAULT_TIMEOUT_SEC),
            members: args.agents.into_iter().map(Seat::from).collect(),
        },
    )?;
    room_view(&store, &store.catalog()?, room)
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomListArgs {
    /// Closed rooms too.
    #[serde(default)]
    pub all: bool,
}

pub fn room_list(call: &Call, args: RoomListArgs) -> Result<Vec<RoomView>> {
    let Some(store) = call.app.read()? else {
        return Ok(Vec::new());
    };
    let catalog = store.catalog()?;
    store
        .list_rooms(args.all)?
        .into_iter()
        .map(|room| room_view(&store, &catalog, room))
        .collect()
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomShowArgs {
    /// The room's name or ID.
    pub room: String,
    /// Only messages after this message ID.
    pub after: Option<u64>,
    /// How many messages at most; the newest ones when `after` is not given.
    pub limit: Option<u32>,
}

pub fn room_show(call: &Call, args: RoomShowArgs) -> Result<RoomDetail> {
    let store = reader(call, || format!("Room {}", args.room))?;
    let room = store.find_room(&args.room)?;
    let catalog = store.catalog()?;
    let limit = args.limit.unwrap_or(100).clamp(1, 5000);
    let messages = match args.after {
        Some(after) => {
            let after =
                i64::try_from(after).map_err(|_| usage("The message cursor is too large"))?;
            store.messages_after(&room.id, after, limit)?
        }
        None => store.last_messages(&room.id, 0, limit)?,
    };
    let room = room_view(&store, &catalog, room)?;
    Ok(RoomDetail {
        earlier: args.after.is_none() && (messages.len() as u32) < room.messages,
        messages: messages
            .into_iter()
            .map(|message| message_view(&catalog, message))
            .collect(),
        room,
    })
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomSayArgs {
    pub room: String,
    pub text: String,
    /// Members to address. Empty: those mentioned with `@name`, else everyone.
    #[serde(default)]
    pub to: Vec<String>,
    pub mode: Option<SayMode>,
    pub rounds: Option<u32>,
    pub agree: Option<u32>,
    /// Council only: the share of the voting members that must approve, from 0.5 to 1.
    pub threshold: Option<f64>,
    /// Council only: how many members think at once.
    pub parallelism: Option<u8>,
    /// Council only: have the decision carried out and reviewed.
    pub execute: Option<bool>,
    pub wait: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SayView {
    pub run_id: String,
    pub room: String,
    pub mode: SayMode,
    pub replies: Vec<MessageView>,
    pub failures: Vec<rainbow_orch::SayFailure>,
    /// For a relay: whether the members signed off before the turn limit.
    pub converged: Option<bool>,
    /// For a council: how it decided, and the decision itself.
    pub council: Option<CouncilOut>,
    pub decision: Option<MessageView>,
}

fn say_view(store: &Store, out: SayOut) -> Result<SayView> {
    let catalog = store.catalog()?;
    let replies: Vec<MessageView> = out
        .replies
        .into_iter()
        .map(|message| message_view(&catalog, message))
        .collect();
    let decided = out.council.as_ref().map(|council| council.decision);
    Ok(SayView {
        decision: replies
            .iter()
            .find(|reply| Some(reply.record.id) == decided)
            .cloned(),
        run_id: out.run_id,
        room: out.room,
        mode: out.mode,
        replies,
        failures: out.failures,
        converged: out.converged,
        council: out.council,
    })
}

fn threshold(share: Option<f64>) -> Result<Option<u32>> {
    share
        .map(|share| {
            threshold_percent(share)
                .ok_or_else(|| usage("The threshold is a share of the votes between 0.5 and 1"))
        })
        .transpose()
}

pub fn room_say(call: &Call, args: RoomSayArgs) -> Result<Outcome<SayView>> {
    let mode = args.mode.unwrap_or(SayMode::Round);
    let council = CouncilRules {
        threshold: threshold(args.threshold)?.unwrap_or(0),
        parallelism: args.parallelism.unwrap_or(0),
        execute: args.execute.unwrap_or(false),
        convene: Vec::new(),
    };
    if mode != SayMode::Council
        && (args.threshold.is_some() || args.parallelism.is_some() || args.execute.is_some())
    {
        return Err(usage(
            "A threshold, a parallelism and carrying out belong to a council; say so with the mode",
        ));
    }
    let slot = background(call, args.wait, true)?;
    // Refused before the state is created or changed when there is no such room.
    let room = reader(call, || format!("Room {}", args.room))?.find_room(&args.room)?;
    allow(call, room.auto)?;
    let store = call.app.store()?;
    let prepared = say_prepare(
        &store,
        SayIn {
            room: room.id,
            text: args.text,
            to: args.to,
            mode,
            rounds: args.rounds.unwrap_or(0),
            agree: args.agree.unwrap_or(0),
            council,
            cancel: cancel_for(call, &slot),
            parent_client: call.app.parent_client(),
        },
    )?;
    let id = prepared.id().to_owned();
    launch(call, slot, &id, move || {
        say_view(&store, prepared.execute()?)
    })
}

// ---------------------------------------------------------------- councils

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CouncilArgs {
    /// The motion to decide. Without one, the goal of the council file.
    #[serde(default)]
    pub motion: String,
    /// A council file, by path or as text.
    pub path: Option<PathBuf>,
    pub toml: Option<String>,
    /// The name of the room the council sits in.
    pub name: Option<String>,
    pub mode: Option<CouncilMode>,
    #[serde(default)]
    pub agents: Vec<AgentSpec>,
    pub rounds: Option<u32>,
    pub threshold: Option<f64>,
    pub parallelism: Option<u8>,
    pub execute: Option<bool>,
    pub cwd: Option<PathBuf>,
    pub auto: Option<Auto>,
    pub timeout: Option<u64>,
    pub wait: Option<bool>,
}

fn council_in(call: &Call, args: CouncilArgs, cancel: CancelFlag) -> Result<CouncilIn> {
    let file: Option<CouncilFile> = match (&args.path, &args.toml) {
        (Some(_), Some(_)) => {
            return Err(Error::BadCouncil(
                "Give a council file by path or as text, not both".into(),
            ));
        }
        (Some(path), None) => Some(parse_council(&file_text(path)?)?),
        (None, Some(toml)) => Some(parse_council(toml)?),
        (None, None) => None,
    };
    Ok(CouncilIn {
        motion: args.motion,
        file,
        name: args.name,
        mode: args.mode,
        agents: args.agents,
        rounds: args.rounds,
        threshold: threshold(args.threshold)?,
        parallelism: args.parallelism,
        execute: args.execute,
        dir: args.cwd,
        current_dir: dir_or_current(None),
        auto: args.auto,
        timeout_sec: args.timeout,
        cancel,
        parent_client: call.app.parent_client(),
    })
}

/// Who would sit on a council and by which rules, without calling it.
pub fn council_check(call: &Call, args: CouncilArgs) -> Result<CouncilPlan> {
    let input = council_in(call, args, CancelFlag::new())?;
    let mut plan = council_plan(&call.app.catalog()?, &input)?;
    plan.dir = check_work_dir(&plan.dir)?;
    Ok(plan)
}

pub fn council_run(call: &Call, args: CouncilArgs) -> Result<Outcome<SayView>> {
    let wait = args.wait;
    let mut input = council_in(call, args, CancelFlag::new())?;
    // Everything that can be refused is refused before the state is created.
    let plan = council_plan(&call.app.catalog()?, &input)?;
    allow(call, plan.auto)?;
    check_work_dir(&plan.dir)?;
    // A council sits as long as one member can answer.
    if plan.seats.iter().all(|seat| !seat.installed) {
        installed(plan.seats.iter().map(|seat| seat.kind))?;
    }
    let slot = background(call, wait, true)?;
    input.cancel = cancel_for(call, &slot);
    let store = call.app.store()?;
    // The room keeps the name it was just given, also when none was asked for.
    input.name = Some(plan.name);
    let prepared = council_prepare(&store, input)?;
    let id = prepared.id().to_owned();
    launch(call, slot, &id, move || {
        say_view(&store, prepared.execute()?)
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct LineUp {
    pub mode: CouncilMode,
    /// The roles seated, the chair first. An adaptive council lets the chair pick.
    pub roles: &'static [&'static str],
    pub rounds: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct RolesView {
    pub roles: &'static [Persona],
    pub modes: Vec<LineUp>,
    /// What a council goes by when nothing else is said.
    pub threshold: f64,
    pub parallelism: u8,
    pub max_rounds: u32,
    pub max_members: usize,
}

/// The roles a member can speak as and the stock councils made of them.
pub fn council_roles() -> RolesView {
    RolesView {
        roles: PERSONAS,
        modes: CouncilMode::ALL
            .iter()
            .map(|mode| LineUp {
                mode: *mode,
                roles: mode.roster(),
                rounds: mode.rounds(),
            })
            .collect(),
        threshold: f64::from(COUNCIL_THRESHOLD) / 100.0,
        parallelism: COUNCIL_PARALLELISM,
        max_rounds: COUNCIL_MAX_ROUNDS,
        max_members: ROOM_MAX_MEMBERS,
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomInviteArgs {
    pub room: String,
    pub agent: AgentSpec,
    /// The role the member speaks as. `council_roles` lists the built-in ones.
    pub role: Option<String>,
    /// What this member is here for. They are told when they join.
    #[serde(default)]
    pub brief: String,
}

fn writable_room(call: &Call, key: &str) -> Result<(Arc<Store>, rainbow_types::RoomRecord)> {
    let room = reader(call, || format!("Room {key}"))?.find_room(key)?;
    Ok((call.app.store()?, room))
}

pub fn room_invite(call: &Call, args: RoomInviteArgs) -> Result<RoomView> {
    let (store, room) = writable_room(call, &args.room)?;
    let seat = Seat {
        spec: AgentSpec {
            role: args
                .role
                .filter(|role| !role.trim().is_empty())
                .or(args.agent.role.clone()),
            ..args.agent
        },
        brief: args.brief,
    };
    rainbow_orch::room_invite(&store, &room, &seat)?;
    room_view(&store, &store.catalog()?, room)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomMemberRef {
    pub room: String,
    pub member: String,
}

pub fn room_dismiss(call: &Call, args: RoomMemberRef) -> Result<RoomView> {
    let (store, room) = writable_room(call, &args.room)?;
    rainbow_orch::room_dismiss(&store, &room, &args.member)?;
    room_view(&store, &store.catalog()?, room)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomMemberArgs {
    pub room: String,
    pub member: String,
    /// A model name, or `default` to follow the default for the CLI again.
    pub model: Option<String>,
    pub brief: Option<String>,
    /// The role the member speaks as, or `none` to take it away.
    pub role: Option<String>,
}

pub fn room_set_member(call: &Call, args: RoomMemberArgs) -> Result<RoomView> {
    if args.model.is_none() && args.brief.is_none() && args.role.is_none() {
        return Err(usage("Give a model, a brief or a role"));
    }
    if let Some(model) = &args.model {
        validate_model(model)?;
    }
    let (store, room) = writable_room(call, &args.room)?;
    let member = rainbow_orch::room_member(&store, &room, &args.member)?;
    if let Some(model) = &args.model {
        let model = Some(model.as_str()).filter(|model| *model != DEFAULT_MODEL);
        store.set_member_model(&room.id, &member.name, model)?;
    }
    // The brief first: a role that is not built in needs one to describe it.
    if let Some(brief) = &args.brief {
        rainbow_orch::room_set_brief(&store, &room, &member.name, brief)?;
    }
    if let Some(role) = &args.role {
        let role = match role.trim() {
            role if role.eq_ignore_ascii_case("none") => "",
            role => role,
        };
        rainbow_orch::room_set_role(&store, &room, &member.name, role)?;
    }
    room_view(&store, &store.catalog()?, room)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomUpdateArgs {
    pub room: String,
    pub topic: Option<String>,
    /// `true` closes the room, `false` opens it again.
    pub closed: Option<bool>,
}

pub fn room_update(call: &Call, args: RoomUpdateArgs) -> Result<RoomView> {
    if args.topic.is_none() && args.closed.is_none() {
        return Err(usage("Give a topic, a closed state, or both"));
    }
    let (store, room) = writable_room(call, &args.room)?;
    if let Some(topic) = &args.topic {
        rainbow_orch::room_set_topic(&store, &room, topic)?;
    }
    if let Some(closed) = args.closed {
        if closed && store.room_active_run(&room.id)?.is_some() {
            return Err(Error::Busy(format!(
                "the members of {} are still working; stop the run first",
                room.name
            )));
        }
        store.set_room_closed(&room.id, closed)?;
    }
    room_view(&store, &store.catalog()?, store.get_room(&room.id)?)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomRef {
    pub room: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Deleted {
    pub room: String,
    pub deleted: bool,
}

pub fn room_delete(call: &Call, args: RoomRef) -> Result<Deleted> {
    let (store, room) = writable_room(call, &args.room)?;
    store.delete_room(&room.id)?;
    Ok(Deleted {
        room: room.name,
        deleted: true,
    })
}

/// The whole transcript of a room, oldest message first.
pub fn room_transcript(call: &Call, key: &str) -> Result<(RoomView, Vec<MessageView>)> {
    let store = reader(call, || format!("Room {key}"))?;
    let room = store.find_room(key)?;
    let catalog = store.catalog()?;
    let mut messages = Vec::new();
    let mut cursor = 0;
    loop {
        let page = store.messages_after(&room.id, cursor, 500)?;
        let Some(last) = page.last() else { break };
        cursor = last.id;
        messages.extend(page.into_iter().map(|m| message_view(&catalog, m)));
    }
    Ok((room_view(&store, &catalog, room)?, messages))
}
