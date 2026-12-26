use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rainbow_agents::TurnIo;
use rainbow_store::Store;
use rainbow_types::{
    AgentSlot, Auto, CancelFlag, Error, Kind, Result, RunKind, SessionRow, check_work_dir,
    frame_ask, now,
};
use serde::Serialize;
use serde_json::json;

use crate::run::{Run, new_record, path_string};
use crate::turn::{check_turn, new_slot, new_task, play, preset_grok};

/// Which conversation a question belongs to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Resume {
    /// A new conversation.
    #[default]
    New,
    /// The latest conversation this CLI had in the directory.
    Latest,
    /// A conversation rAInbow started earlier in the directory.
    Session(String),
}

pub struct AskIn {
    pub kind: Kind,
    pub prompt: String,
    pub dir: PathBuf,
    pub auto: Auto,
    /// `None` uses the default chosen for this CLI, if any.
    pub model: Option<String>,
    pub resume: Resume,
    pub pass: Vec<String>,
    pub timeout_sec: u64,
    pub cancel: CancelFlag,
    pub parent_client: Option<Kind>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AskOut {
    pub run_id: String,
    /// The agent with its model, for example `Claude (Opus 5.5)`.
    pub agent: String,
    pub text: String,
    pub session: Option<String>,
    pub stats: String,
    /// The model passed to the CLI. `None` left the CLI on its own default.
    pub model: Option<String>,
    /// The model the CLI reported, when it reports one.
    pub model_used: Option<String>,
}

/// A question that passed every check and has a run on record.
pub struct Ask {
    store: Arc<Store>,
    run: Run,
    slot: AgentSlot,
    io: TurnIo,
    asked: String,
    prompt: String,
    dir_text: String,
}

/// Check a question and record its run, without starting the agent.
pub fn ask_prepare(store: &Arc<Store>, input: AskIn) -> Result<Ask> {
    let kind = input.kind;
    let dir = check_work_dir(&input.dir)?;
    let dir_text = path_string(&dir)?;
    if input.prompt.trim().is_empty() {
        return Err(Error::MissingPrompt);
    }
    let catalog = store.catalog()?;
    let mut slot = new_slot(
        &catalog,
        kind,
        kind.label(),
        input.model.as_deref(),
        &input.pass,
    );
    let session = match &input.resume {
        Resume::New => None,
        Resume::Session(id) => Some(id.clone()),
        Resume::Latest => match store.get_session(kind, &dir_text)? {
            Some(id) => Some(id),
            // Antigravity can pick up its latest conversation in a directory by itself.
            None if kind == Kind::Agy => {
                slot.has_run = true;
                None
            }
            None => return Err(Error::MissingSession),
        },
    };
    if let Some(id) = session {
        if id.trim().is_empty() || !store.has_origin(kind, &dir_text, &id)? {
            return Err(Error::UnverifiedSession);
        }
        slot.session = Some(id);
        slot.has_run = true;
    }
    preset_grok(&mut slot)?;

    let record = new_record(
        RunKind::Ask,
        &input.prompt,
        &dir,
        input.auto,
        input.timeout_sec,
        input.parent_client,
    )?;
    let io = TurnIo {
        dir,
        timeout: Duration::from_secs(record.timeout_sec),
        cancel: input.cancel.clone(),
        codex_last: None,
    };
    let prompt = frame_ask(&slot, &input.prompt);
    check_turn(&slot, &prompt, input.auto, &io)?;
    Ok(Ask {
        store: store.clone(),
        run: Run::start(store, record, input.cancel)?,
        slot,
        io,
        asked: input.prompt,
        prompt,
        dir_text,
    })
}

impl Ask {
    pub fn id(&self) -> &str {
        self.run.id()
    }

    /// Run the agent and wait for its answer.
    pub fn execute(mut self) -> Result<AskOut> {
        let kind = self.slot.kind;
        let mut task = new_task(self.run.id(), "turn-1", &self.slot, &self.asked);
        let played = play(
            &self.run,
            &mut task,
            &self.slot,
            &self.prompt,
            &self.io,
            &json!({"turn": 1}),
        );
        // The conversation exists even when its last turn failed, so `--continue` finds it.
        if let Some(id) = &task.session_id {
            self.store.put_session(&SessionRow {
                kind,
                dir: self.dir_text,
                session_id: id.clone(),
                updated_at: now(),
            })?;
        }
        self.run.finish(played.as_ref().err())?;
        let played = played?;
        Ok(AskOut {
            run_id: self.run.id().to_owned(),
            agent: self.store.catalog()?.title_after(
                kind,
                self.slot.model.as_deref(),
                played.model_used.as_deref(),
            ),
            text: played.text,
            session: played.session,
            stats: played.stats,
            model: self.slot.model,
            model_used: played.model_used,
        })
    }
}

/// Ask one agent one question and wait for the answer.
pub fn ask(store: &Arc<Store>, input: AskIn) -> Result<AskOut> {
    ask_prepare(store, input)?.execute()
}
