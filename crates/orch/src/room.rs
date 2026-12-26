//! Rooms: a standing group of agents around one transcript. Each message to the room
//! is a run in which the addressed members answer in turn.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use rainbow_agents::{TurnIo, which};
use rainbow_store::{NewMessage, Store};
use rainbow_types::{
    AgentSpec, Auto, CHAIR, COUNCIL_MAX_ROUNDS, COUNCIL_PARALLELISM, COUNCIL_ROUNDS,
    COUNCIL_THRESHOLD, CancelFlag, Error, Kind, MemberRecord, MessageRecord, MessageRole, OPERATOR,
    RELAY_AGREE_DEFAULT, ROOM_MAX_MEMBERS, ROOM_RELAY_ROUNDS, Result, RoomAsk, RoomRecord,
    RoomTurn, RunKind, RunStatus, SayMode, Tag, TaskRecord, check_work_dir, clamp_parallelism,
    frame_room, new_id, now, persona, role_name, role_title, roster_names, signals_done,
    validate_name, validate_role,
};
use serde::Serialize;
use serde_json::json;

use crate::council::CouncilOut;
use crate::run::{Run, new_record, path_string, run_status, timeout_or_default};
use crate::turn::{new_slot, new_task, play, preset_grok};

/// The author of what the room itself says: who joined, who left, who did not reply.
const ROOM_AUTHOR: &str = "room";
/// How many unread messages are looked at when a prompt is put together.
const BACKLOG: u32 = 400;
const MAX_TOPIC: usize = 500;
const MAX_BRIEF: usize = 2000;

pub struct RoomNew {
    pub name: String,
    pub topic: String,
    pub dir: PathBuf,
    pub auto: Auto,
    pub timeout_sec: u64,
    pub members: Vec<Seat>,
}

/// An agent to seat and what it is in the room for.
#[derive(Clone, Debug)]
pub struct Seat {
    pub spec: AgentSpec,
    pub brief: String,
}

impl From<AgentSpec> for Seat {
    fn from(spec: AgentSpec) -> Self {
        Self {
            spec,
            brief: String::new(),
        }
    }
}

fn member(room_id: &str, name: &str, seat: &Seat, number: u32) -> Result<MemberRecord> {
    let brief = clip(&seat.brief, MAX_BRIEF);
    let role = match &seat.spec.role {
        Some(role) => Some(validate_role(role, !brief.is_empty())?),
        None => None,
    };
    Ok(MemberRecord {
        room_id: room_id.to_owned(),
        name: name.to_owned(),
        kind: seat.spec.kind,
        model: seat.spec.model.clone(),
        role,
        brief,
        seat: number,
        session_id: None,
        seen_message: 0,
        joined_at: now(),
        left_at: None,
    })
}

fn clip(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

pub(crate) fn notice(store: &Store, room_id: &str, run_id: Option<&str>, text: &str) -> Result<()> {
    store.post_message(&NewMessage {
        room_id,
        run_id,
        author: ROOM_AUTHOR,
        role: MessageRole::Notice,
        kind: None,
        model: None,
        text,
        stats: None,
        tag: None,
    })?;
    Ok(())
}

/// Create a room in a working directory and seat its first members.
pub fn room_create(store: &Store, input: RoomNew) -> Result<RoomRecord> {
    validate_name(&input.name)?;
    let dir = check_work_dir(&input.dir)?;
    if input.members.len() > ROOM_MAX_MEMBERS {
        return Err(Error::Usage(format!(
            "A room seats at most {ROOM_MAX_MEMBERS} agents"
        )));
    }
    let specs: Vec<AgentSpec> = input.members.iter().map(|m| m.spec.clone()).collect();
    let names = roster_names(&specs)?;
    for name in &names {
        validate_name(name)?;
    }
    let timestamp = now();
    let room = RoomRecord {
        id: new_id()?,
        name: input.name,
        topic: clip(&input.topic, MAX_TOPIC),
        dir: path_string(&dir)?,
        auto: input.auto,
        timeout_sec: timeout_or_default(input.timeout_sec),
        created_at: timestamp.clone(),
        updated_at: timestamp,
        closed_at: None,
    };
    let members = input
        .members
        .iter()
        .zip(&names)
        .enumerate()
        .map(|(number, (seat, name))| member(&room.id, name, seat, number as u32))
        .collect::<Result<Vec<MemberRecord>>>()?;
    store.create_room(&room, &members)?;
    Ok(room)
}

/// Seat one more agent. Without a name it takes its role or else its product name,
/// numbered if taken.
pub fn room_invite(store: &Store, room: &RoomRecord, seat: &Seat) -> Result<MemberRecord> {
    let seated = store.members(&room.id, false)?;
    let taken = |name: &str| seated.iter().any(|m| m.name.eq_ignore_ascii_case(name));
    let name = match &seat.spec.name {
        Some(name) => name.clone(),
        None => {
            let base = match &seat.spec.role {
                Some(role) => role_name(role),
                None => seat.spec.kind.label().to_owned(),
            };
            (1..)
                .map(|n| match n {
                    1 => base.clone(),
                    n => format!("{base}-{n}"),
                })
                .find(|name| !taken(name))
                .expect("a free name exists among infinitely many")
        }
    };
    validate_name(&name)?;
    let member = store.add_member(&member(&room.id, &name, seat, 0)?)?;
    notice(
        store,
        &room.id,
        None,
        &format!("{} joined the room.", member.name),
    )?;
    Ok(member)
}

/// The seated member with this name, whatever case it is typed in.
pub fn room_member(store: &Store, room: &RoomRecord, name: &str) -> Result<MemberRecord> {
    store
        .members(&room.id, false)?
        .into_iter()
        .find(|m| m.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| Error::not_found(format!("Member {name} in room {}", room.name)))
}

/// Change what the room is about. The room says so, which is how members who are
/// already in a conversation with their CLI learn of it.
pub fn room_set_topic(store: &Store, room: &RoomRecord, topic: &str) -> Result<()> {
    let topic = clip(topic, MAX_TOPIC);
    if topic == room.topic {
        return Ok(());
    }
    store.set_room_topic(&room.id, &topic)?;
    let text = if topic.is_empty() {
        "The room no longer has a topic.".to_owned()
    } else {
        format!("The topic of the room is now: {topic}")
    };
    notice(store, &room.id, None, &text)
}

/// Change what a member is in the room for. The room says so, as for the topic.
pub fn room_set_brief(store: &Store, room: &RoomRecord, name: &str, brief: &str) -> Result<()> {
    let member = room_member(store, room, name)?;
    let brief = clip(brief, MAX_BRIEF);
    if brief == member.brief {
        return Ok(());
    }
    store.set_member_brief(&room.id, &member.name, &brief)?;
    let text = if brief.is_empty() {
        format!("{} no longer has a brief.", member.name)
    } else {
        format!("The brief of {} is now: {brief}", member.name)
    };
    notice(store, &room.id, None, &text)
}

/// Change the role a member speaks as, or take it away with an empty one. The room
/// says so, as for the topic.
pub fn room_set_role(store: &Store, room: &RoomRecord, name: &str, role: &str) -> Result<()> {
    let member = room_member(store, room, name)?;
    let role = match role.trim() {
        "" => None,
        role => Some(validate_role(role, !member.brief.is_empty())?),
    };
    if role == member.role {
        return Ok(());
    }
    store.set_member_role(&room.id, &member.name, role.as_deref())?;
    let text = match role.as_deref() {
        None => format!("{} no longer has a role.", member.name),
        Some(role) => match persona(role) {
            Some(known) => format!(
                "{} now speaks as {}. {}",
                member.name, known.title, known.brief
            ),
            None => format!("{} now speaks as {role}.", member.name),
        },
    };
    notice(store, &room.id, None, &text)
}

/// Take an agent's seat away. What they said stays in the transcript.
pub fn room_dismiss(store: &Store, room: &RoomRecord, name: &str) -> Result<()> {
    let member = room_member(store, room, name)?;
    store.remove_member(&room.id, &member.name)?;
    notice(
        store,
        &room.id,
        None,
        &format!("{} left the room.", member.name),
    )
}

pub struct SayIn {
    /// The room's name or ID.
    pub room: String,
    pub text: String,
    /// Who should answer. Empty means everyone mentioned with `@`, or else everyone.
    pub to: Vec<String>,
    pub mode: SayMode,
    /// Relay only: the most turns the agents may take. Zero means the default.
    pub rounds: u32,
    /// Relay only: consecutive sign-offs that end it. Zero means the default.
    pub agree: u32,
    pub council: CouncilRules,
    pub cancel: CancelFlag,
    pub parent_client: Option<Kind>,
}

/// How a council decides. `SayIn::rounds` is the number of voting rounds.
#[derive(Clone, Debug, Default)]
pub struct CouncilRules {
    /// Approvals a proposal needs, in percent of the voting members. Zero means the default.
    pub threshold: u32,
    /// Members who think at once where they cannot see each other. Zero means the default.
    pub parallelism: u8,
    /// Have the decision carried out and reviewed once it is made.
    pub execute: bool,
    /// Let the chair pick who else sits on the council and seat them on these agents in turn.
    pub convene: Vec<AgentSpec>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SayFailure {
    pub agent: String,
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SayOut {
    pub run_id: String,
    pub room: String,
    pub mode: SayMode,
    pub replies: Vec<MessageRecord>,
    pub failures: Vec<SayFailure>,
    /// Relay only: whether the agents signed off before the turns ran out.
    pub converged: Option<bool>,
    /// Council only: how the motion was decided.
    pub council: Option<CouncilOut>,
}

/// A message to a room that is checked and stored, with the room reserved for it.
pub struct Say {
    pub(crate) run: Run,
    pub(crate) room: RoomRecord,
    dir: PathBuf,
    /// Who answers, in speaking order. In a council the chair comes first.
    pub(crate) speakers: Vec<String>,
    mode: SayMode,
    /// Round only: one task per speaker, in speaking order.
    tasks: Vec<TaskRecord>,
    pub(crate) rules: CouncilRules,
    /// The message that opened the run.
    pub(crate) opening: i64,
    turns: AtomicU32,
}

/// One turn of a member: what it is asked and how the reply is filed.
pub(crate) struct Step<'a> {
    /// The task that records the turn, when none was made in advance.
    pub id: String,
    pub number: u32,
    /// The voting round of a council the turn belongs to.
    pub round: u32,
    pub ask: RoomAsk<'a>,
    /// The last message the member may read. Later ones stay unread for now.
    pub horizon: Option<i64>,
    pub tag: fn(&str) -> Option<Tag>,
}

impl<'a> Step<'a> {
    fn reply(number: u32, ask: RoomAsk<'a>) -> Self {
        Self {
            id: format!("turn-{number}"),
            number,
            round: 0,
            ask,
            horizon: None,
            tag: |_| None,
        }
    }
}

fn everyone(word: &str) -> bool {
    word.eq_ignore_ascii_case("all") || word.eq_ignore_ascii_case("everyone")
}

/// Names written after `@` in a message. An `@` inside a word, as in an email
/// address, is not a mention.
fn mentions(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut previous = None;
    for (at, c) in text.char_indices() {
        if c == '@' && !previous.is_some_and(char::is_alphanumeric) {
            let rest = &text[at + 1..];
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || "_-.".contains(c)))
                .unwrap_or(rest.len());
            let name = rest[..end].trim_end_matches(['.', '-']);
            if !name.is_empty() {
                found.push(name);
            }
        }
        previous = Some(c);
    }
    found
}

/// Who answers a message, in speaking order: the members named in `to`, else those
/// mentioned in the text, else everyone by seat.
fn recipients<'a>(
    members: &'a [MemberRecord],
    to: &[String],
    text: &str,
) -> Result<Vec<&'a MemberRecord>> {
    let named: Vec<&str> = if to.is_empty() {
        mentions(text)
    } else {
        to.iter().map(|name| name.trim()).collect()
    };
    let mut chosen: Vec<&MemberRecord> = Vec::new();
    for name in named {
        if everyone(name) {
            return Ok(members.iter().collect());
        }
        match members.iter().find(|m| m.name.eq_ignore_ascii_case(name)) {
            Some(member) if chosen.iter().any(|c| c.name == member.name) => {}
            Some(member) => chosen.push(member),
            None if to.is_empty() => {}
            None => return Err(Error::not_found(format!("Member {name}"))),
        }
    }
    if chosen.is_empty() {
        return Ok(members.iter().collect());
    }
    Ok(chosen)
}

pub fn say_prepare(store: &Arc<Store>, input: SayIn) -> Result<Say> {
    let room = store.find_room(&input.room)?;
    if room.closed_at.is_some() {
        return Err(Error::RoomClosed(room.name));
    }
    let text = input.text.trim();
    if text.is_empty() {
        return Err(Error::MissingPrompt);
    }
    let dir = check_work_dir(Path::new(&room.dir))?;
    let members = store.members(&room.id, false)?;
    if members.is_empty() {
        return Err(Error::Usage(format!(
            "Room {} has no agents yet; invite one first",
            room.name
        )));
    }
    let mut speakers = recipients(&members, &input.to, text)?;
    let mut rules = input.council;
    match input.mode {
        SayMode::Round => {}
        SayMode::Relay if speakers.len() < 2 => return Err(Error::NeedAgents),
        SayMode::Relay => {}
        SayMode::Council => {
            if speakers.len() < 2 && rules.convene.is_empty() {
                return Err(Error::NeedAgents);
            }
            if input.rounds > COUNCIL_MAX_ROUNDS {
                return Err(Error::Usage(format!(
                    "A council votes for at most {COUNCIL_MAX_ROUNDS} rounds"
                )));
            }
            rules.threshold = match rules.threshold {
                0 => COUNCIL_THRESHOLD,
                percent @ 50..=100 => percent,
                _ => {
                    return Err(Error::Usage(
                        "The threshold is a share of the votes between 0.5 and 1".into(),
                    ));
                }
            };
            rules.parallelism = clamp_parallelism(match rules.parallelism {
                0 => COUNCIL_PARALLELISM,
                n => n,
            })?;
            // The chair speaks first: whoever holds that role, else the first seat.
            if let Some(chair) = speakers
                .iter()
                .position(|m| m.role.as_deref() == Some(CHAIR))
            {
                speakers[..=chair].rotate_right(1);
            }
        }
    }
    if !speakers.iter().any(|m| which(m.kind).is_some()) {
        return Err(Error::AgentMissing(speakers[0].kind.bin().to_owned()));
    }
    // A message for some of the room says so, for the members who read it later.
    let mut opening = String::new();
    if speakers.len() < members.len() {
        let mentioned = mentions(text);
        for speaker in &speakers {
            if !mentioned
                .iter()
                .any(|m| m.eq_ignore_ascii_case(&speaker.name))
            {
                opening.push_str(&format!("@{} ", speaker.name));
            }
        }
    }
    opening.push_str(text);

    let mut record = new_record(
        match input.mode {
            SayMode::Council => RunKind::Council,
            SayMode::Round | SayMode::Relay => RunKind::Room,
        },
        &opening,
        &dir,
        room.auto,
        room.timeout_sec,
        input.parent_client,
    )?;
    record.room_id = Some(room.id.clone());
    let catalog = store.catalog()?;
    let mut tasks = Vec::new();
    match input.mode {
        SayMode::Round => {
            record.rounds = speakers.len() as u32;
            for (index, speaker) in speakers.iter().enumerate() {
                let slot = new_slot(
                    &catalog,
                    speaker.kind,
                    &speaker.name,
                    speaker.model.as_deref(),
                    &[],
                );
                tasks.push(new_task(
                    &record.id,
                    &format!("turn-{}", index + 1),
                    &slot,
                    "",
                ));
            }
        }
        SayMode::Relay => {
            record.rounds = match input.rounds {
                0 => ROOM_RELAY_ROUNDS,
                n => n,
            };
            record.agree = match input.agree {
                0 => RELAY_AGREE_DEFAULT,
                n => n,
            };
        }
        SayMode::Council => {
            record.rounds = match input.rounds {
                0 => COUNCIL_ROUNDS,
                n => n,
            };
            record.agree = rules.threshold;
            record.parallelism = rules.parallelism;
        }
    }
    let opened = store.begin_room_run(
        &record,
        &tasks,
        &NewMessage {
            room_id: &room.id,
            run_id: Some(&record.id),
            author: OPERATOR,
            role: MessageRole::Operator,
            kind: None,
            model: None,
            text: &opening,
            stats: None,
            tag: None,
        },
    )?;
    let speakers = speakers.into_iter().map(|m| m.name.clone()).collect();
    Ok(Say {
        run: Run::attach(store, record, input.cancel)?,
        room,
        dir,
        speakers,
        mode: input.mode,
        tasks,
        rules,
        opening: opened.id,
        turns: AtomicU32::new(0),
    })
}

/// Say something in a room and wait until the addressed members have answered.
pub fn say(store: &Arc<Store>, input: SayIn) -> Result<SayOut> {
    say_prepare(store, input)?.execute()
}

impl Say {
    pub fn id(&self) -> &str {
        self.run.id()
    }

    pub fn room(&self) -> &RoomRecord {
        &self.room
    }

    pub fn execute(mut self) -> Result<SayOut> {
        let mut out = SayOut {
            run_id: self.run.id().to_owned(),
            room: self.room.name.clone(),
            mode: self.mode,
            replies: Vec::new(),
            failures: Vec::new(),
            converged: None,
            council: None,
        };
        let mut failed: Vec<(String, Error)> = Vec::new();
        let result = match self.mode {
            SayMode::Round => self.round(&mut out, &mut failed),
            SayMode::Relay => self.relay(&mut out, &mut failed),
            SayMode::Council => self.council(&mut out, &mut failed),
        };
        // A council that decided has done its job, whoever was missing. Only work
        // that was asked for and did not pass review turns that into a failure.
        let reviewed = out.council.as_ref().map(|council| {
            council
                .work
                .as_ref()
                .is_none_or(|work| work.passed == Some(true))
        });
        let (status, message) = match (&result, failed.as_slice()) {
            (Err(error), _) => (run_status(Some(error)), Some(error.to_string())),
            (Ok(()), _) if reviewed == Some(true) => (RunStatus::Succeeded, None),
            (Ok(()), _) if reviewed == Some(false) => (
                RunStatus::Failed,
                Some("The work did not pass review".to_owned()),
            ),
            (Ok(()), []) => (RunStatus::Succeeded, None),
            (Ok(()), failed) => (
                if failed.iter().all(|(_, error)| *error == Error::Timeout) {
                    RunStatus::TimedOut
                } else {
                    RunStatus::Failed
                },
                Some(match failed {
                    [(agent, error)] => format!("{agent} did not reply: {error}"),
                    many => format!(
                        "{} of {} agents did not reply",
                        many.len(),
                        self.speakers.len()
                    ),
                }),
            ),
        };
        self.run.close(status, message)?;
        result?;
        if out.replies.is_empty()
            && let Some((_, error)) = failed.first()
        {
            return Err(error.clone());
        }
        out.failures = failed
            .into_iter()
            .map(|(agent, error)| SayFailure {
                agent,
                code: error.code(),
                message: error.to_string(),
            })
            .collect();
        Ok(out)
    }

    /// Every speaker answers once. One who fails is noted and the others go on.
    fn round(&mut self, out: &mut SayOut, failed: &mut Vec<(String, Error)>) -> Result<()> {
        let mut tasks = std::mem::take(&mut self.tasks);
        let mut outcome = Ok(());
        for (index, task) in tasks.iter_mut().enumerate() {
            if outcome.is_err() || self.run.cancel.is_cancelled() {
                self.run.skip_task(task, "Cancelled")?;
                outcome = Err(Error::Cancelled);
                continue;
            }
            let name = self.speakers[index].clone();
            let step = Step::reply(index as u32 + 1, RoomAsk::Reply);
            match self.turn(&name, Some(task), &step) {
                Ok(Some(reply)) => out.replies.push(reply),
                Ok(None) => {}
                Err(Error::Cancelled) => outcome = Err(Error::Cancelled),
                Err(error) => self.missed(&name, error, failed)?,
            }
        }
        outcome
    }

    /// The speakers alternate until enough of them sign off in a row, the turns run
    /// out, or one of them fails.
    fn relay(&mut self, out: &mut SayOut, failed: &mut Vec<(String, Error)>) -> Result<()> {
        let mut signed_off = 0;
        out.converged = Some(false);
        for turn in 1..=self.run.record.rounds {
            if self.run.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let name = self.speakers[(turn as usize - 1) % self.speakers.len()].clone();
            match self.turn(&name, None, &Step::reply(turn, RoomAsk::Relay)) {
                Ok(Some(reply)) => {
                    signed_off = if signals_done(&reply.text) {
                        signed_off + 1
                    } else {
                        0
                    };
                    out.replies.push(reply);
                    if signed_off >= self.run.record.agree {
                        out.converged = Some(true);
                        break;
                    }
                }
                Ok(None) => {}
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    self.missed(&name, error, failed)?;
                    break;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn missed(
        &self,
        name: &str,
        error: Error,
        failed: &mut Vec<(String, Error)>,
    ) -> Result<()> {
        notice(
            &self.run.store,
            &self.room.id,
            Some(self.run.id()),
            &format!("{name} did not reply: {error}"),
        )?;
        failed.push((name.to_owned(), error));
        Ok(())
    }

    /// The number of the next turn in a run that does not count them itself.
    pub(crate) fn next_turn(&self) -> u32 {
        self.turns.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// One member's turn: show them what they have not read, post what they answer.
    /// `None` when the member left the room in the meantime.
    pub(crate) fn turn(
        &self,
        name: &str,
        task: Option<&mut TaskRecord>,
        step: &Step<'_>,
    ) -> Result<Option<MessageRecord>> {
        let store = &self.run.store;
        let members = store.members(&self.room.id, false)?;
        let Some(member) = members.iter().find(|m| m.name == name) else {
            if let Some(task) = task {
                self.run.skip_task(task, "Left the room")?;
            }
            return Ok(None);
        };
        let mut slot = new_slot(
            &store.catalog()?,
            member.kind,
            &member.name,
            member.model.as_deref(),
            &[],
        );
        slot.session.clone_from(&member.session_id);
        slot.has_run = slot.session.is_some();
        preset_grok(&mut slot)?;
        let mut created;
        let task = match task {
            Some(task) => task,
            None => {
                created = new_task(self.run.id(), &step.id, &slot, "");
                &mut created
            }
        };

        // An agent with a session remembers the room up to its last turn. One without
        // is told everything again, its own words included.
        let remembers = member.session_id.is_some();
        let after = if remembers { member.seen_message } else { 0 };
        let backlog = store.last_messages(&self.room.id, after, BACKLOG)?;
        let unseen: Vec<(&str, &str)> = backlog
            .iter()
            .filter(|m| step.horizon.is_none_or(|last| m.id <= last))
            .filter(|m| !(remembers && m.role == MessageRole::Agent && m.author == member.name))
            .map(|m| {
                let author = match m.role {
                    MessageRole::Operator => "operator",
                    MessageRole::Notice => ROOM_AUTHOR,
                    MessageRole::Agent => m.author.as_str(),
                };
                (author, m.text.as_str())
            })
            .collect();
        let others: Vec<&str> = members
            .iter()
            .filter(|m| m.name != name)
            .map(|m| m.name.as_str())
            .collect();
        let role = member.role.as_deref().map(|role| {
            let told = persona(role).map_or("", |known| known.brief);
            (role_title(role), told.to_owned())
        });
        let prompt = frame_room(&RoomTurn {
            name,
            room: &self.room.name,
            topic: &self.room.topic,
            brief: &member.brief,
            dir: &self.room.dir,
            others: &others,
            first: !remembers,
            unseen: &unseen,
            role: role
                .as_ref()
                .map(|(title, told)| (title.as_str(), told.as_str())),
            ask: step.ask,
        });
        let io = TurnIo {
            dir: self.dir.clone(),
            timeout: self.run.timeout(),
            cancel: self.run.cancel.clone(),
            codex_last: None,
        };
        let played = play(
            &self.run,
            task,
            &slot,
            &prompt,
            &io,
            &match step.ask.phase() {
                Some(phase) => json!({
                    "turn": step.number,
                    "room": self.room.name,
                    "phase": phase,
                    "round": step.round,
                }),
                None => json!({"turn": step.number, "room": self.room.name}),
            },
        )?;
        let reply = store.post_message(&NewMessage {
            room_id: &self.room.id,
            run_id: Some(self.run.id()),
            author: name,
            role: MessageRole::Agent,
            kind: Some(member.kind),
            model: played.model_used.as_deref().or(slot.model.as_deref()),
            text: &played.text,
            stats: Some(played.stats.as_str()).filter(|stats| !stats.is_empty()),
            tag: (step.tag)(&played.text),
        })?;
        // A member kept from reading ahead has read up to there, its own reply aside.
        store.set_member_progress(
            &self.room.id,
            name,
            played.session.as_deref().or(member.session_id.as_deref()),
            step.horizon.unwrap_or(reply.id),
        )?;
        Ok(Some(reply))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seated(names: &[&str]) -> Vec<MemberRecord> {
        names
            .iter()
            .enumerate()
            .map(|(seat, name)| {
                member(
                    "room",
                    name,
                    &AgentSpec::of(Kind::Claude).into(),
                    seat as u32,
                )
                .unwrap()
            })
            .collect()
    }

    fn names(members: Vec<&MemberRecord>) -> Vec<&str> {
        members.into_iter().map(|m| m.name.as_str()).collect()
    }

    #[test]
    fn mentions_are_whole_words_after_an_at_sign() {
        assert_eq!(
            mentions("@Codex-2, look at this. cc @claude. mail a@b.c (@a.b) @ @-"),
            ["Codex-2", "claude", "a.b"]
        );
    }

    #[test]
    fn recipients_follow_to_then_mentions_then_seats() {
        let members = seated(&["Claude", "Codex", "Grok"]);
        let to = |list: &[&str]| -> Vec<String> { list.iter().map(|s| (*s).to_owned()).collect() };
        assert_eq!(
            names(recipients(&members, &[], "hello").unwrap()),
            ["Claude", "Codex", "Grok"]
        );
        assert_eq!(
            names(recipients(&members, &[], "@grok then @CLAUDE, not @nobody").unwrap()),
            ["Grok", "Claude"]
        );
        assert_eq!(
            names(recipients(&members, &[], "@codex and @everyone").unwrap()),
            ["Claude", "Codex", "Grok"]
        );
        assert_eq!(
            names(recipients(&members, &to(&["codex", "Codex"]), "@grok is not asked").unwrap()),
            ["Codex"]
        );
        assert_eq!(
            names(recipients(&members, &to(&["all"]), "x").unwrap()).len(),
            3
        );
        assert!(matches!(
            recipients(&members, &to(&["nobody"]), "x"),
            Err(Error::NotFound(_))
        ));
    }
}
