//! One agent turn inside a run: the task row, the events and what the turn taught us
//! about sessions and models.
use rainbow_agents::{TurnIo, run_turn, which};
use rainbow_types::{
    AgentSlot, Auto, Catalog, Error, Kind, Result, SessionRow, TaskRecord, TaskStatus, build_args,
    new_id, now,
};
use serde_json::{Map, Value, json};

use crate::run::{Run, path_string};

/// What a finished turn produced.
#[derive(Clone, Debug)]
pub(crate) struct Played {
    pub text: String,
    pub session: Option<String>,
    pub stats: String,
    pub model_used: Option<String>,
}

/// An agent ready for its first turn: model chosen, pass-through arguments attached.
pub(crate) fn new_slot(
    catalog: &Catalog,
    kind: Kind,
    name: &str,
    model: Option<&str>,
    pass: &[String],
) -> AgentSlot {
    let mut slot = AgentSlot::new(kind, name);
    slot.model = catalog.choose(kind, model);
    slot.extra = pass.to_vec();
    slot
}

/// Grok does not print its session ID, so rAInbow picks one before the first turn.
pub(crate) fn preset_grok(slot: &mut AgentSlot) -> Result<()> {
    if slot.kind == Kind::Grok && slot.session.is_none() {
        slot.session = Some(new_id()?);
        slot.preset = true;
    }
    Ok(())
}

/// Refuse, before anything is stored or started, a turn that could never run.
pub(crate) fn check_turn(slot: &AgentSlot, prompt: &str, auto: Auto, io: &TurnIo) -> Result<()> {
    let last = io.dir.join("last-message");
    build_args(
        slot,
        prompt,
        auto,
        &io.dir,
        Some(&last),
        io.timeout.as_secs(),
    )?;
    if which(slot.kind).is_none() {
        return Err(Error::AgentMissing(slot.kind.bin().to_owned()));
    }
    Ok(())
}

/// The task row of a turn that has not started.
pub(crate) fn new_task(run_id: &str, id: &str, slot: &AgentSlot, prompt: &str) -> TaskRecord {
    let mut task = TaskRecord::new(run_id, id, &slot.name, slot.kind);
    task.prompt = prompt.to_owned();
    task.model.clone_from(&slot.model);
    task
}

/// Every turn event says who it is about, so a reader needs nothing but the event.
fn payload(slot: &AgentSlot, extra: &Value, fields: Value) -> Value {
    let mut all = Map::new();
    all.insert("agent".into(), json!(slot.name));
    all.insert("kind".into(), json!(slot.kind));
    all.insert("model".into(), json!(slot.model));
    for source in [extra, &fields] {
        if let Value::Object(map) = source {
            all.extend(map.clone());
        }
    }
    Value::Object(all)
}

/// Run one turn of `slot` as `task`. The task row and the event log follow the turn
/// from start to end. `extra` is added to every event, for example the turn number.
pub(crate) fn play(
    run: &Run,
    task: &mut TaskRecord,
    slot: &AgentSlot,
    prompt: &str,
    io: &TurnIo,
    extra: &Value,
) -> Result<Played> {
    task.status = TaskStatus::Running;
    task.started_at = Some(now());
    task.model.clone_from(&slot.model);
    run.store.upsert_task(task)?;
    run.event(
        Some(&task.id),
        "task_start",
        payload(slot, extra, json!({})),
    )?;
    let turn = match run_turn(slot, prompt, run.record.auto, io) {
        Ok(turn) => turn,
        Err(error) => {
            report(run, task, slot, extra, &error, "")?;
            return Err(error);
        }
    };
    let session = turn.session.filter(|id| !id.trim().is_empty());
    // An ID the CLI reported exists. One rAInbow chose only exists if the CLI got to use it.
    if let Some(id) = &session
        && (!slot.preset || turn.exit.is_some())
    {
        run.store.put_origin(&SessionRow {
            kind: slot.kind,
            dir: path_string(&io.dir)?,
            session_id: id.clone(),
            updated_at: now(),
        })?;
    }
    task.exit_code = turn.exit;
    task.session_id.clone_from(&session);
    task.model_used.clone_from(&turn.model);
    task.stats = Some(turn.stats.clone()).filter(|stats| !stats.is_empty());
    task.text = Some(turn.text.clone()).filter(|text| !text.is_empty());
    if let Some(error) = turn.error {
        report(run, task, slot, extra, &error, &turn.diagnostic)?;
        return Err(error);
    }
    run.store
        .note_model_use(slot.kind, slot.model.as_deref(), turn.model.as_deref())?;
    run.event(
        Some(&task.id),
        "reply",
        payload(
            slot,
            extra,
            json!({"text": turn.text, "stats": turn.stats, "model_used": turn.model}),
        ),
    )?;
    run.end_task(task, None)?;
    Ok(Played {
        text: turn.text,
        session,
        stats: turn.stats,
        model_used: turn.model,
    })
}

fn report(
    run: &Run,
    task: &mut TaskRecord,
    slot: &AgentSlot,
    extra: &Value,
    error: &Error,
    diagnostic: &str,
) -> Result<()> {
    run.event(
        Some(&task.id),
        "error",
        payload(
            slot,
            extra,
            json!({
                "code": error.code(),
                "message": error.to_string(),
                "diagnostic": diagnostic,
            }),
        ),
    )?;
    run.end_task(task, Some(error))
}
