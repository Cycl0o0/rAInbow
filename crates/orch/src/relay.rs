use std::fmt::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rainbow_agents::{TurnIo, run_turn};
use rainbow_store::Store;
use rainbow_types::{
    AgentSlot, Auto, CancelFlag, ContractError, Kind, NAME, RelayMode, RunKind, RunRecord,
    RunStatus, check_work_dir, frame_relay, new_id, signals_done, validate_pass,
};

use crate::state::{CancelWatch, Result, Run, now, object, path_string};
use crate::{preset_grok, timeout_secs, turn_error};

pub struct RelayIn {
    pub goal: String,
    pub agents: Vec<AgentSlot>,
    pub mode: RelayMode,
    pub auto: Auto,
    pub dir: PathBuf,
    pub rounds: u32,
    pub agree: u32,
    pub timeout_sec: u64,
    pub cancel: CancelFlag,
    pub store: Option<Arc<Store>>,
    pub run_id: Option<String>,
}

#[derive(Debug)]
pub struct RelayOut {
    pub run_id: String,
    pub converged: bool,
    pub interrupted: bool,
    pub limit_hit: bool,
    pub turns_run: u32,
    pub transcript: String,
}

pub fn relay(mut input: RelayIn) -> Result<RelayOut> {
    let dir = check_work_dir(&input.dir)?;
    let dir_string = path_string(&dir)?;
    if input.goal.trim().is_empty() {
        return Err(ContractError::MissingGoal);
    }
    if input.agents.len() < 2 {
        return Err(ContractError::NeedAgents);
    }
    if input
        .agents
        .iter()
        .filter(|slot| slot.kind == Kind::Agy)
        .count()
        > 1
    {
        return Err(ContractError::TooManyAgy);
    }
    for slot in &mut input.agents {
        validate_pass(slot.kind, &slot.extra)?;
        if let Some(id) = &slot.session {
            let Some(store) = &input.store else {
                return Err(ContractError::UnverifiedSession);
            };
            if id.trim().is_empty() || !store.has_origin(slot.kind, &dir_string, id)? {
                return Err(ContractError::UnverifiedSession);
            }
        }
        preset_grok(slot)?;
    }
    let run_id = match input.run_id.take() {
        Some(id) => id,
        None => new_id()?,
    };
    let timestamp = now();
    let store = input.store.clone();
    let mut run = Run {
        store: store.as_deref(),
        record: RunRecord {
            id: run_id.clone(),
            kind: RunKind::Relay,
            status: RunStatus::Running,
            goal: input.goal.clone(),
            dir: dir_string,
            mode: Some(input.mode),
            auto: input.auto,
            created_at: timestamp.clone(),
            updated_at: timestamp,
            finished_at: None,
            error: None,
            parallelism: 1,
            agree: input.agree.max(1),
            rounds: input.rounds,
            timeout_sec: timeout_secs(input.timeout_sec),
            parent_client: None,
            cancel_requested: false,
        },
    };
    run.start()?;

    let mut out = RelayOut {
        run_id,
        converged: false,
        interrupted: false,
        limit_hit: false,
        turns_run: 0,
        transcript: format!("{NAME}\n"),
    };
    let io = TurnIo {
        dir,
        timeout: Duration::from_secs(run.record.timeout_sec),
        cancel: input.cancel.clone(),
        codex_last: None,
    };
    let mut play = || -> Result<()> {
        run.refresh_cancel(&input.cancel)?;
        let mut watch = input
            .store
            .as_ref()
            .map(|store| {
                CancelWatch::start(store.clone(), out.run_id.clone(), input.cancel.clone())
            })
            .transpose()?;
        let result = turns(&mut input, &io, &run, &mut out);
        if let Some(watch) = &mut watch {
            watch.stop()?;
        }
        run.refresh_cancel(&input.cancel)?;
        result
    };
    let result = match play() {
        Ok(()) if input.cancel.is_cancelled() => Err(ContractError::Cancelled),
        result => result,
    };
    match result {
        Err(ContractError::Cancelled) => {
            out.interrupted = true;
            out.converged = false;
            run.finish(RunStatus::Cancelled, Some(&ContractError::Cancelled))?;
            Ok(out)
        }
        Ok(()) => {
            out.limit_hit = !out.converged;
            run.finish(RunStatus::Succeeded, None)?;
            Ok(out)
        }
        Err(error) => {
            let status = if error == ContractError::Timeout {
                RunStatus::TimedOut
            } else {
                RunStatus::Failed
            };
            run.finish(status, Some(&error))?;
            Err(error)
        }
    }
}

fn turns(input: &mut RelayIn, io: &TurnIo, run: &Run<'_>, out: &mut RelayOut) -> Result<()> {
    let roster = input
        .agents
        .iter()
        .map(|slot| slot.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let agent_count = input.agents.len();
    let (mut previous_name, mut previous_text) = (String::new(), String::new());
    let mut consecutive = 0;
    for turn in 0..input.rounds {
        if input.cancel.is_cancelled() {
            return Err(ContractError::Cancelled);
        }
        let index = turn as usize % agent_count;
        let slot = &mut input.agents[index];
        let prompt = frame_relay(
            slot,
            &previous_name,
            &previous_text,
            &input.goal,
            &roster,
            input.mode,
            index,
            turn == 0,
        );
        let ordinal = (turn + 1).to_string();
        run.event(
            None,
            "turn_start",
            &object(&[("agent", &slot.name), ("turn", &ordinal)]),
        )?;
        out.turns_run += 1;
        let result = run_turn(slot, &prompt, input.auto, io);
        if let Ok(result) = &result {
            run.record_origin(slot.kind, &io.dir, result)?;
        }
        let error = match &result {
            Ok(result) => turn_error(result),
            Err(error) => Some(error.clone()),
        };
        if let Some(error) = error {
            let text = result
                .as_ref()
                .map(|r| r.outcome.text.as_str())
                .unwrap_or_default();
            run.event(
                None,
                "error",
                &object(&[
                    ("agent", &slot.name),
                    ("turn", &ordinal),
                    ("code", error.code()),
                    ("message", &error.to_string()),
                    ("text", text),
                ]),
            )?;
            return Err(error);
        }
        let result = result?;
        if let Some(session) = result.outcome.session.filter(|id| !id.trim().is_empty()) {
            slot.session = Some(session);
        }
        slot.has_run = true;
        previous_text = result.outcome.text;
        previous_name.clone_from(&slot.name);
        let _ = write!(
            out.transcript,
            "\n{ordinal}. {previous_name}\n{previous_text}\n"
        );
        run.event(
            None,
            "reply",
            &object(&[
                ("agent", &slot.name),
                ("turn", &ordinal),
                ("text", &previous_text),
                ("stats", &result.outcome.stats),
            ]),
        )?;
        consecutive = if signals_done(&previous_text) {
            consecutive + 1
        } else {
            0
        };
        if consecutive >= run.record.agree {
            out.converged = true;
            break;
        }
    }
    Ok(())
}
