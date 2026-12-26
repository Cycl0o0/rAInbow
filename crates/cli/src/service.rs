use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rainbow_agents::{TurnIo, TurnResult, run_turn, which};
use rainbow_orch::{RelayIn, TeamIn, relay, team_start};
use rainbow_store::Store;
use rainbow_types::{
    ASK_TIMEOUT_SEC, AgentSlot, Argv, Auto, CANCEL_POLL, CancelFlag, ContractError as E,
    DEFAULT_PARALLELISM, DEFAULT_TIMEOUT_SEC, Kind, NAME, RELAY_AGREE_DEFAULT, RelayMode, RunKind,
    RunRecord, RunStatus, SessionRow, VERSION, build_args, check_work_dir, frame_ask, frame_relay,
    new_id, parse_team, state_dir, validate_pass, validate_team,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub type Result<T> = std::result::Result<T, E>;

pub fn invalid(message: impl Into<String>) -> E {
    E::Parse(message.into())
}

pub fn parse_kind(s: &str) -> Result<Kind> {
    Kind::parse(s).ok_or_else(|| E::UnknownKind(s.to_owned()))
}

pub fn version() -> Value {
    json!({"name": NAME, "version": VERSION})
}

pub fn list_ais() -> Value {
    json!(Kind::all().map(|kind| json!({
        "kind":kind, "label":kind.label(), "bin":kind.bin(), "on_path":which(kind).is_some(),
    })))
}

pub fn doctor() -> Value {
    let client = crate::detect_open_client().map(|hit| json!({"kind":hit.kind,"pid":hit.pid}));
    json!({"name":NAME,"version":VERSION,"ais":list_ais(),"open_client":client})
}

pub fn print_mcp() -> Value {
    json!({"mcpServers":{"rainbow":{"command":"rainbow","args":["mcp"]}}})
}

fn store() -> Result<Arc<Store>> {
    Store::open(&state_dir()).map(Arc::new)
}

fn dir_string(dir: &Path) -> Result<String> {
    dir.to_str()
        .map(str::to_owned)
        .ok_or_else(|| E::Io("Directory is not UTF-8".into()))
}

fn cwd() -> PathBuf {
    PathBuf::from(".")
}
fn full() -> Auto {
    Auto::Full
}
fn ask_timeout() -> u64 {
    ASK_TIMEOUT_SEC
}
fn timeout(secs: u64) -> u64 {
    if secs == 0 { DEFAULT_TIMEOUT_SEC } else { secs }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    pub prompt: String,
    #[serde(default = "cwd")]
    pub cwd: PathBuf,
    pub session: Option<String>,
    #[serde(default = "full")]
    pub auto: Auto,
    pub model: Option<String>,
    #[serde(default = "ask_timeout")]
    pub timeout: u64,
    #[serde(default)]
    pub pass: Vec<String>,
    #[serde(skip)]
    pub resume_latest: bool,
}

impl Default for Ask {
    fn default() -> Self {
        Self {
            prompt: String::new(),
            cwd: cwd(),
            session: None,
            auto: full(),
            model: None,
            timeout: ask_timeout(),
            pass: Vec::new(),
            resume_latest: false,
        }
    }
}

pub fn ask(kind: Kind, options: Ask, cancel: CancelFlag) -> Result<Value> {
    let dir = check_work_dir(&options.cwd)?;
    let canonical = dir_string(&dir)?;
    if options.prompt.trim().is_empty() {
        return Err(E::MissingPrompt);
    }
    if matches!(kind, Kind::Codex | Kind::Opencode) && options.prompt.starts_with('-') {
        return Err(E::BadPass("Prompt begins with '-'".into()));
    }
    validate_pass(kind, &options.pass)?;
    let store = store()?;
    let mut slot = AgentSlot::new(kind, kind.label());
    slot.model = options.model;
    slot.extra = options.pass;
    if let Some(id) = options.session {
        if id.trim().is_empty() || !store.has_origin(kind, &canonical, &id)? {
            return Err(E::UnverifiedSession);
        }
        slot.session = Some(id);
        slot.has_run = true;
    } else if options.resume_latest {
        if let Some(row) = store.get_session(kind, &canonical)? {
            if !store.has_origin(kind, &canonical, &row.session_id)? {
                return Err(E::UnverifiedSession);
            }
            slot.session = Some(row.session_id);
            slot.has_run = true;
        } else if kind == Kind::Agy {
            slot.has_run = true;
        } else {
            return Err(E::MissingSession);
        }
    }
    if kind == Kind::Grok && slot.session.is_none() {
        slot.session = Some(new_id()?);
        slot.preset = true;
    }
    let mut run = record(
        RunKind::Ask,
        canonical,
        options.prompt.clone(),
        options.auto,
        timeout(options.timeout),
    )?;
    store.insert_run(&run)?;
    let result = (|| {
        event(&store, &run.id, "run_status", json!({"status":"running"}))?;
        event(
            &store,
            &run.id,
            "turn_start",
            json!({"agent":kind, "turn":1}),
        )?;
        let io = TurnIo {
            dir,
            timeout: Duration::from_secs(run.timeout_sec),
            cancel,
            codex_last: None,
        };
        let turn = watched_turn(
            &store,
            &run.id,
            &slot,
            &frame_ask(&slot, &options.prompt),
            run.auto,
            &io,
        )?;
        let reply = &turn.outcome;
        if let Some(id) = reply.session.as_ref().filter(|id| !id.trim().is_empty())
            && (kind != Kind::Grok || turn.exit.is_some())
        {
            let row = SessionRow {
                kind,
                dir: run.dir.clone(),
                session_id: id.clone(),
                updated_at: now(),
            };
            store.put_origin(&row)?;
            store.put_session(&row)?;
        }
        if let Some(error) = turn_error(&turn) {
            event(
                &store,
                &run.id,
                "error",
                json!({"code":error.code(),"message":error.to_string(),"text":reply.text}),
            )?;
            return Err(error);
        }
        event(
            &store,
            &run.id,
            "reply",
            json!({"text":reply.text,"session":reply.session,"stats":reply.stats}),
        )?;
        Ok(
            json!({"run_id":run.id,"ok":true,"text":reply.text,"session":reply.session,"stats":reply.stats}),
        )
    })();
    finish(&store, &mut run, result.as_ref().err())?;
    result
}

fn watched_turn(
    store: &Store,
    id: &str,
    slot: &AgentSlot,
    prompt: &str,
    auto: Auto,
    io: &TurnIo,
) -> Result<TurnResult> {
    if store.cancel_requested(id)? {
        io.cancel.cancel();
    }
    thread::scope(|scope| {
        let (stop, check) = mpsc::channel::<()>();
        let watcher = thread::Builder::new()
            .name("rainbow-ask-cancel".into())
            .spawn_scoped(scope, move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) = check.recv_timeout(CANCEL_POLL) {
                    match store.cancel_requested(id) {
                        Ok(false) => continue,
                        Ok(true) => {
                            io.cancel.cancel();
                            break;
                        }
                        Err(error) => {
                            io.cancel.cancel();
                            return Err(error);
                        }
                    }
                }
                Ok(())
            })
            .map_err(|_| E::Io("Could not start cancellation watcher".into()))?;
        let result = run_turn(slot, prompt, auto, io);
        drop(stop);
        watcher
            .join()
            .map_err(|_| E::Io("Cancellation watcher stopped unexpectedly".into()))??;
        result
    })
}

fn turn_error(turn: &TurnResult) -> Option<E> {
    if turn.cancelled {
        Some(E::Cancelled)
    } else if turn.timed_out {
        Some(E::Timeout)
    } else if turn.exit != Some(0) {
        Some(E::AgentFailed {
            exit: turn.exit,
            message: turn.outcome.error.clone().unwrap_or_default(),
        })
    } else if turn.outcome.is_error {
        let message = turn.outcome.error.clone().unwrap_or_default();
        if message.starts_with(&E::EmptyReply.to_string()) {
            Some(E::EmptyReply)
        } else {
            Some(E::Parse(message))
        }
    } else {
        None
    }
}

pub fn relay_options(rounds: u32) -> RelayIn {
    RelayIn {
        goal: String::new(),
        agents: vec![],
        mode: RelayMode::Pair,
        auto: Auto::Full,
        dir: cwd(),
        rounds,
        agree: RELAY_AGREE_DEFAULT,
        timeout_sec: DEFAULT_TIMEOUT_SEC,
        cancel: CancelFlag::new(),
        store: None,
        run_id: None,
    }
}

pub fn roster(
    kinds: impl IntoIterator<Item = Kind>,
    models: &HashMap<Kind, String>,
    pass: &HashMap<Kind, Vec<String>>,
) -> Result<Vec<AgentSlot>> {
    for (&kind, extra) in pass {
        validate_pass(kind, extra)?;
    }
    let mut counts = HashMap::new();
    let mut slots = Vec::new();
    for kind in kinds {
        let count = counts.entry(kind).or_insert(0);
        *count += 1;
        if kind == Kind::Agy && *count > 1 {
            return Err(E::TooManyAgy);
        }
        let name = if *count == 1 {
            kind.label().into()
        } else {
            format!("{} #{}", kind.label(), count)
        };
        let mut slot = AgentSlot::new(kind, name);
        slot.model = models.get(&kind).cloned();
        slot.extra = pass.get(&kind).cloned().unwrap_or_default();
        slots.push(slot);
    }
    if slots.len() < 2 {
        return Err(E::NeedAgents);
    }
    Ok(slots)
}

fn check_relay(input: &mut RelayIn) -> Result<()> {
    input.dir = check_work_dir(&input.dir)?;
    if input.goal.trim().is_empty() {
        return Err(E::MissingGoal);
    }
    Ok(())
}

pub fn dry_relay(mut input: RelayIn) -> Result<Argv> {
    check_relay(&mut input)?;
    let names = input
        .agents
        .iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let mut slot = input.agents[0].clone();
    if slot.kind == Kind::Grok {
        slot.session = Some(new_id()?);
        slot.preset = true;
    }
    let prompt = frame_relay(&slot, "", "", &input.goal, &names, input.mode, 0, true);
    let output = std::env::temp_dir().join(format!("rainbow-last-{}.txt", new_id()?));
    build_args(
        &slot,
        &prompt,
        input.auto,
        &input.dir,
        Some(&output),
        timeout(input.timeout_sec),
    )
}

pub fn execute_relay(mut input: RelayIn, announce: bool) -> Result<Value> {
    check_relay(&mut input)?;
    let store = store()?;
    let mut run = record(
        RunKind::Relay,
        dir_string(&input.dir)?,
        input.goal.clone(),
        input.auto,
        timeout(input.timeout_sec),
    )?;
    run.mode = Some(input.mode);
    run.rounds = input.rounds;
    run.agree = input.agree.max(1);
    store.insert_run(&run)?;
    input.run_id = Some(run.id.clone());
    input.store = Some(store.clone());
    if announce {
        eprintln!("run_id {}", run.id);
    }
    let out = match relay(input) {
        Ok(out) => out,
        Err(error) => {
            finish_if_active(&store, &run.id, &error)?;
            return Err(error);
        }
    };
    if out.interrupted {
        return Err(E::Cancelled);
    }
    Ok(
        json!({"run_id":out.run_id,"converged":out.converged,"interrupted":out.interrupted,
        "limit_hit":out.limit_hit,"turns_run":out.turns_run,"transcript":out.transcript}),
    )
}

pub fn make_team(source: &str, cancel: CancelFlag) -> Result<TeamIn> {
    let file = parse_team(source)?;
    validate_team(&file)?;
    let dir = check_work_dir(&PathBuf::from(file.dir.as_deref().unwrap_or(".")))?;
    let store = store()?;
    let parallelism = file.parallelism.unwrap_or(DEFAULT_PARALLELISM);
    let mut run = record(
        RunKind::Team,
        dir_string(&dir)?,
        file.goal.clone(),
        file.auto
            .as_deref()
            .and_then(Auto::parse)
            .unwrap_or(Auto::Safe),
        timeout(file.timeout_sec.unwrap_or(0)),
    )?;
    run.parallelism = parallelism;
    store.insert_run(&run)?;
    Ok(TeamIn {
        file,
        dir,
        cancel,
        store,
        run_id: run.id,
        parallelism,
    })
}

pub fn file_text(path: &Path) -> Result<String> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let io_error = |err| E::Io(format!("Could not read file: {err}"));
    if !fs::metadata(path).map_err(io_error)?.is_file() {
        return Err(E::Io("Expected a regular file".into()));
    }
    let mut text = String::new();
    fs::File::open(path)
        .map_err(io_error)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(io_error)?;
    if text.len() as u64 > LIMIT {
        return Err(E::Io("Input file exceeds 4 MiB".into()));
    }
    Ok(text)
}

pub fn execute_team(input: TeamIn) -> Result<Value> {
    let id = input.run_id.clone();
    let store = input.store.clone();
    if let Err(error) = team_start(input) {
        finish_if_active(&store, &id, &error)?;
        return Err(error);
    }
    status(&store, &id)
}

pub fn abort_team(input: &TeamIn, error: &E) -> Result<()> {
    finish_if_active(&input.store, &input.run_id, error)
}

fn status(store: &Store, id: &str) -> Result<Value> {
    Ok(json!({"run":store.get_run(id)?,"tasks":store.tasks(id)?}))
}
pub fn run_status(id: &str) -> Result<Value> {
    status(&Store::open_readonly(&state_dir())?, id)
}
pub fn run_logs(id: &str, after: i64) -> Result<Value> {
    Ok(json!(
        Store::open_readonly(&state_dir())?.events_after(id, after, 500)?
    ))
}
pub fn run_cancel(id: &str) -> Result<Value> {
    let state = state_dir();
    Store::open_readonly(&state)?.get_run(id)?;
    Store::open(&state)?.request_cancel(id)?;
    Ok(json!({"run_id":id,"cancel_requested":true}))
}

fn event(store: &Store, id: &str, kind: &str, payload: Value) -> Result<()> {
    store.append_event(id, None, kind, &payload.to_string())?;
    Ok(())
}

fn record(
    kind: RunKind,
    dir: String,
    goal: String,
    auto: Auto,
    timeout_sec: u64,
) -> Result<RunRecord> {
    let timestamp = now();
    Ok(RunRecord {
        id: new_id()?,
        kind,
        status: RunStatus::Running,
        goal,
        dir,
        mode: None,
        auto,
        created_at: timestamp.clone(),
        updated_at: timestamp,
        finished_at: None,
        error: None,
        parallelism: 1,
        agree: 0,
        rounds: 0,
        timeout_sec,
        parent_client: crate::detect_open_client().map(|client| client.kind),
        cancel_requested: false,
    })
}

fn finish_if_active(store: &Store, id: &str, error: &E) -> Result<()> {
    let mut run = store.get_run(id)?;
    if matches!(run.status, RunStatus::Queued | RunStatus::Running) {
        finish(store, &mut run, Some(error))?;
    }
    Ok(())
}

fn finish(store: &Store, run: &mut RunRecord, error: Option<&E>) -> Result<()> {
    run.status = match error {
        None => RunStatus::Succeeded,
        Some(E::Cancelled) => RunStatus::Cancelled,
        Some(E::Timeout) => RunStatus::TimedOut,
        Some(_) => RunStatus::Failed,
    };
    run.updated_at = now();
    run.finished_at = Some(run.updated_at.clone());
    run.error = error.map(ToString::to_string);
    run.cancel_requested |= run.status == RunStatus::Cancelled;
    store.update_run(run)?;
    if run.status == RunStatus::Cancelled {
        event(store, &run.id, "cancel", json!({}))?;
    }
    event(store, &run.id, "run_status", json!({"status":run.status}))?;
    event(store, &run.id, "done", json!({"status":run.status}))
}

// UTC timestamps use the same Gregorian 400-year cycles and format as the orchestrator.
fn now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let days = secs.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let y = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let doy = day_of_era - (365 * y + y / 4 - y / 100);
    let m = (5 * doy + 2) / 153;
    let day = doy - (153 * m + 2) / 5 + 1;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = y + era * 400 + i64::from(month <= 2);
    let sod = secs.rem_euclid(86_400);
    let (h, m, s) = (sod / 3600, sod / 60 % 60, sod % 60);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}Z")
}

pub fn default_agents() -> Vec<Kind> {
    vec![Kind::Claude, Kind::Codex]
}
