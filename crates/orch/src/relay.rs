use std::collections::HashMap;
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::Arc;

use rainbow_agents::TurnIo;
use rainbow_store::Store;
use rainbow_types::{
    AgentSlot, AgentSpec, Argv, Auto, CancelFlag, Catalog, Error, Kind, NAME, RelayMode, RelayTurn,
    Result, RunKind, build_args, check_work_dir, frame_relay, roster_names, signals_done,
    validate_pass,
};
use serde::Serialize;
use serde_json::json;

use crate::run::{Run, new_record, timeout_or_default};
use crate::turn::{check_turn, new_slot, new_task, play, preset_grok};

pub struct RelayIn {
    pub goal: String,
    pub agents: Vec<AgentSpec>,
    /// Extra arguments for every agent of a kind.
    pub pass: HashMap<Kind, Vec<String>>,
    pub mode: RelayMode,
    pub auto: Auto,
    pub dir: PathBuf,
    /// The most turns the agents may take between them.
    pub rounds: u32,
    /// Consecutive sign-offs that end the relay.
    pub agree: u32,
    pub timeout_sec: u64,
    pub cancel: CancelFlag,
    pub parent_client: Option<Kind>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RelayReply {
    pub turn: u32,
    pub agent: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct RelayOut {
    pub run_id: String,
    /// The agents signed off before the turns ran out.
    pub converged: bool,
    pub limit_hit: bool,
    pub turns_run: u32,
    pub turns: Vec<RelayReply>,
    pub transcript: String,
}

/// A relay that is checked and stored, ready to run.
pub struct Relay {
    run: Run,
    slots: Vec<AgentSlot>,
    io: TurnIo,
    goal: String,
    mode: RelayMode,
}

fn roster(catalog: &Catalog, input: &RelayIn) -> Result<(PathBuf, Vec<AgentSlot>)> {
    let dir = check_work_dir(&input.dir)?;
    if input.goal.trim().is_empty() {
        return Err(Error::MissingGoal);
    }
    if input.agents.len() < 2 {
        return Err(Error::NeedAgents);
    }
    // Antigravity continues "the latest conversation", which two of them would share.
    if input.agents.iter().filter(|a| a.kind == Kind::Agy).count() > 1 {
        return Err(Error::TooManyAgy);
    }
    for (kind, pass) in &input.pass {
        validate_pass(*kind, pass)?;
    }
    let names = roster_names(&input.agents)?;
    let mut slots = Vec::with_capacity(names.len());
    for (spec, name) in input.agents.iter().zip(&names) {
        let pass = input.pass.get(&spec.kind).map_or(&[][..], Vec::as_slice);
        let mut slot = new_slot(catalog, spec.kind, name, spec.model.as_deref(), pass);
        preset_grok(&mut slot)?;
        slots.push(slot);
    }
    Ok((dir, slots))
}

fn opening(slots: &[AgentSlot], goal: &str, mode: RelayMode) -> String {
    frame_relay(
        &slots[0],
        &RelayTurn {
            goal,
            team: &team(slots),
            mode,
            index: 0,
            previous: None,
        },
    )
}

fn team(slots: &[AgentSlot]) -> String {
    slots
        .iter()
        .map(|slot| slot.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The command a relay would start with, without storing or running anything.
pub fn relay_preview(catalog: &Catalog, input: &RelayIn) -> Result<Argv> {
    let (dir, slots) = roster(catalog, input)?;
    let last = std::env::temp_dir().join("rainbow-last-preview.txt");
    build_args(
        &slots[0],
        &opening(&slots, &input.goal, input.mode),
        input.auto,
        &dir,
        Some(&last),
        timeout_or_default(input.timeout_sec),
    )
}

pub fn relay_prepare(store: &Arc<Store>, input: RelayIn) -> Result<Relay> {
    let (dir, slots) = roster(&store.catalog()?, &input)?;
    let mut record = new_record(
        RunKind::Relay,
        &input.goal,
        &dir,
        input.auto,
        input.timeout_sec,
        input.parent_client,
    )?;
    record.mode = Some(input.mode);
    record.rounds = input.rounds.max(1);
    record.agree = input.agree.max(1);
    let io = TurnIo {
        dir,
        timeout: std::time::Duration::from_secs(record.timeout_sec),
        cancel: input.cancel.clone(),
        codex_last: None,
    };
    let first = opening(&slots, &input.goal, input.mode);
    for slot in &slots {
        check_turn(slot, &first, input.auto, &io)?;
    }
    Ok(Relay {
        run: Run::start(store, record, input.cancel)?,
        slots,
        io,
        goal: input.goal,
        mode: input.mode,
    })
}

/// Let the agents take turns on a goal until enough of them sign off in a row.
pub fn relay(store: &Arc<Store>, input: RelayIn) -> Result<RelayOut> {
    relay_prepare(store, input)?.execute()
}

impl Relay {
    pub fn id(&self) -> &str {
        self.run.id()
    }

    pub fn execute(mut self) -> Result<RelayOut> {
        let mut out = RelayOut {
            run_id: self.run.id().to_owned(),
            converged: false,
            limit_hit: false,
            turns_run: 0,
            turns: Vec::new(),
            transcript: format!("{NAME}\n"),
        };
        let result = self.turns(&mut out);
        self.run.finish(result.as_ref().err())?;
        result?;
        out.limit_hit = !out.converged;
        Ok(out)
    }

    fn turns(&mut self, out: &mut RelayOut) -> Result<()> {
        let team = team(&self.slots);
        let mut previous: Option<(String, String)> = None;
        let mut signed_off = 0;
        for turn in 1..=self.run.record.rounds {
            if self.run.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let index = (turn as usize - 1) % self.slots.len();
            let slot = &self.slots[index];
            let prompt = frame_relay(
                slot,
                &RelayTurn {
                    goal: &self.goal,
                    team: &team,
                    mode: self.mode,
                    index,
                    previous: previous
                        .as_ref()
                        .map(|(who, text)| (who.as_str(), text.as_str())),
                },
            );
            let mut task = new_task(self.run.id(), &format!("turn-{turn}"), slot, "");
            out.turns_run = turn;
            let played = play(
                &self.run,
                &mut task,
                slot,
                &prompt,
                &self.io,
                &json!({"turn": turn}),
            )?;
            let slot = &mut self.slots[index];
            if played.session.is_some() {
                slot.session = played.session;
            }
            slot.has_run = true;
            let _ = write!(out.transcript, "\n{turn}. {}\n{}\n", slot.name, played.text);
            signed_off = if signals_done(&played.text) {
                signed_off + 1
            } else {
                0
            };
            out.turns.push(RelayReply {
                turn,
                agent: slot.name.clone(),
                text: played.text.clone(),
            });
            previous = Some((slot.name.clone(), played.text));
            if signed_off >= self.run.record.agree {
                out.converged = true;
                break;
            }
        }
        Ok(())
    }
}
