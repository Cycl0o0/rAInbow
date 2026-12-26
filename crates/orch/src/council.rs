//! Councils: a room whose members each speak for a role and decide a motion by vote.
//!
//! The members first say where they stand without reading each other. The chair turns
//! the positions into a proposal, the others vote on it, and a proposal that does not
//! carry is revised and voted on again. When the rounds run out the chair decides.
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use rainbow_agents::which;
use rainbow_store::Store;
use rainbow_types::{
    AgentSpec, Auto, CHAIR, COUNCIL_ADAPTIVE_SEATS, COUNCIL_FIX_ROUNDS, COUNCIL_MAX_ROUNDS,
    COUNCIL_PARALLELISM, COUNCIL_THRESHOLD, CancelFlag, Catalog, CouncilFile, CouncilMember,
    CouncilMode, Decided, Error, Kind, MessageRecord, PERSONAS, ROOM_MAX_MEMBERS, Result, RoomAsk,
    SayMode, Tag, approvals_needed, clamp_parallelism, new_id, parse_review, parse_roles,
    parse_vote, persona, role_title, roster_names, threshold_percent, validate_name, validate_role,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::room::{
    CouncilRules, RoomNew, Say, SayIn, SayOut, Seat, Step, notice, room_create, room_invite,
    say_prepare,
};

/// The roles that carry out a decision and the ones that review the work, most
/// suited first.
const EXECUTORS: &[&str] = &["executor", "engineer"];
const REVIEWERS: &[&str] = &[
    "final_reviewer",
    "quality_assurance",
    "critic",
    "security_auditor",
    "devils_advocate",
];
const TOPIC_LENGTH: usize = 120;

pub struct CouncilIn {
    /// The motion. Empty takes the goal of the file.
    pub motion: String,
    pub file: Option<CouncilFile>,
    /// The name of the room the council sits in. One is made up without it.
    pub name: Option<String>,
    pub mode: Option<CouncilMode>,
    /// With roles these agents are the council. Without, they fill the seats of the
    /// mode in turn. Empty means every agent CLI that is installed.
    pub agents: Vec<AgentSpec>,
    pub rounds: Option<u32>,
    /// Approvals a proposal needs, in percent of the voting members.
    pub threshold: Option<u32>,
    pub parallelism: Option<u8>,
    pub execute: Option<bool>,
    pub dir: Option<PathBuf>,
    /// The directory the council works in when neither the caller nor the file names one.
    pub current_dir: PathBuf,
    pub auto: Option<Auto>,
    pub timeout_sec: Option<u64>,
    pub cancel: CancelFlag,
    pub parent_client: Option<Kind>,
}

/// One seat of a council before it is taken.
#[derive(Clone, Debug, Serialize)]
pub struct SeatPlan {
    pub name: String,
    pub role: String,
    pub title: String,
    pub kind: Kind,
    pub model: Option<String>,
    /// The agent as people read it, with the model it will run.
    pub agent: String,
    pub installed: bool,
    pub brief: String,
}

/// A council that is worked out but not yet called.
#[derive(Clone, Debug, Serialize)]
pub struct CouncilPlan {
    pub name: String,
    pub motion: String,
    pub dir: PathBuf,
    pub auto: Auto,
    pub timeout_sec: u64,
    pub mode: Option<CouncilMode>,
    pub rounds: u32,
    pub threshold: u32,
    pub parallelism: u8,
    pub execute: bool,
    /// The chair picks the other members once the council is called.
    pub adaptive: bool,
    pub chair: String,
    pub seats: Vec<SeatPlan>,
    #[serde(skip)]
    providers: Vec<AgentSpec>,
}

/// Work out who sits on a council and by which rules it decides.
pub fn council_plan(catalog: &Catalog, input: &CouncilIn) -> Result<CouncilPlan> {
    let file = input.file.as_ref();
    let motion = match input.motion.trim() {
        "" => file.map_or("", |f| f.goal.trim()),
        motion => motion,
    };
    if motion.is_empty() {
        return Err(Error::MissingGoal);
    }
    let mode = input.mode.or(file.and_then(|f| f.mode));
    let listed: &[CouncilMember] = file.map_or(&[], |f| &f.member);
    let model_of = |spec: &AgentSpec| {
        spec.model
            .clone()
            .or_else(|| file.and_then(|f| f.models.get(&spec.kind).cloned()))
    };

    let mut providers = Vec::new();
    let seats: Vec<Seat> = if !listed.is_empty() {
        if !input.agents.is_empty() {
            return Err(Error::Usage(
                "The council file lists its members; they cannot be replaced from outside".into(),
            ));
        }
        listed
            .iter()
            .map(|member| Seat {
                spec: AgentSpec {
                    name: member.id.clone(),
                    kind: member.kind,
                    model: member.model.clone(),
                    role: Some(member.role.clone()),
                },
                brief: member.brief.clone(),
            })
            .collect()
    } else {
        let mut agents: Vec<AgentSpec> = match (input.agents.as_slice(), file) {
            ([], Some(file)) if !file.agents.is_empty() => file.agents.clone(),
            ([], _) => Kind::ALL
                .iter()
                .filter(|kind| which(**kind).is_some())
                .map(|kind| AgentSpec::of(*kind))
                .collect(),
            (agents, _) => agents.to_vec(),
        };
        if agents.is_empty() {
            return Err(Error::Usage(
                "No agent CLI was found on PATH; name the agents to seat".into(),
            ));
        }
        // In a council, the name in `NAME:KIND` is the role the agent takes.
        for agent in &mut agents {
            if agent.role.is_none()
                && let Some(name) = &agent.name
            {
                agent.role = Some(validate_role(name, false)?);
            }
        }
        let with_role = agents.iter().filter(|agent| agent.role.is_some()).count();
        if with_role == agents.len() {
            if mode == Some(CouncilMode::Adaptive) {
                return Err(Error::Usage(
                    "An adaptive council picks its own members; name agents without roles".into(),
                ));
            }
            agents.into_iter().map(Seat::from).collect()
        } else if with_role > 0 {
            return Err(Error::Usage(
                "Give every agent of the council a role, or none of them".into(),
            ));
        } else {
            let roster = mode.unwrap_or(CouncilMode::Standard).roster();
            let seats = roster
                .iter()
                .zip(agents.iter().cycle())
                .map(|(role, agent)| {
                    Seat::from(AgentSpec {
                        name: None,
                        role: Some((*role).to_owned()),
                        ..agent.clone()
                    })
                })
                .collect();
            providers = agents;
            seats
        }
    };
    let adaptive = mode == Some(CouncilMode::Adaptive);
    if seats.len() < 2 && !adaptive {
        return Err(Error::NeedAgents);
    }
    if seats.len() > ROOM_MAX_MEMBERS {
        return Err(Error::Usage(format!(
            "A council seats at most {ROOM_MAX_MEMBERS} members"
        )));
    }

    let rounds = input
        .rounds
        .or(file.and_then(|f| f.rounds))
        .unwrap_or_else(|| mode.map_or(CouncilMode::Standard.rounds(), CouncilMode::rounds));
    if !(1..=COUNCIL_MAX_ROUNDS).contains(&rounds) {
        return Err(Error::Usage(format!(
            "A council votes for 1 to {COUNCIL_MAX_ROUNDS} rounds"
        )));
    }
    let threshold = input
        .threshold
        .or(file.and_then(|f| f.consensus.threshold.and_then(threshold_percent)))
        .unwrap_or(COUNCIL_THRESHOLD);
    if !(50..=100).contains(&threshold) {
        return Err(Error::Usage(
            "The threshold is a share of the votes between 0.5 and 1".into(),
        ));
    }
    let parallelism = clamp_parallelism(
        input
            .parallelism
            .or(file.and_then(|f| f.parallelism))
            .unwrap_or(COUNCIL_PARALLELISM),
    )?;
    let name = match input.name.clone().or(file.and_then(|f| f.name.clone())) {
        Some(name) => name,
        None => format!("council-{}", &new_id()?[..6]),
    };
    validate_name(&name)?;

    let specs: Vec<AgentSpec> = seats.iter().map(|seat| seat.spec.clone()).collect();
    let names = roster_names(&specs)?;
    let seats: Vec<SeatPlan> = seats
        .into_iter()
        .zip(names)
        .map(|(seat, name)| {
            let role = validate_role(
                seat.spec.role.as_deref().unwrap_or_default(),
                !seat.brief.trim().is_empty(),
            )?;
            let model = model_of(&seat.spec);
            Ok(SeatPlan {
                name,
                title: role_title(&role),
                role,
                kind: seat.spec.kind,
                agent: catalog.title(
                    seat.spec.kind,
                    catalog.choose(seat.spec.kind, model.as_deref()).as_deref(),
                ),
                model,
                installed: which(seat.spec.kind).is_some(),
                brief: seat.brief.trim().to_owned(),
            })
        })
        .collect::<Result<_>>()?;
    let chair = seats
        .iter()
        .find(|seat| seat.role == CHAIR)
        .unwrap_or(&seats[0])
        .name
        .clone();
    for provider in &mut providers {
        provider.model = model_of(provider);
    }
    Ok(CouncilPlan {
        name,
        motion: motion.to_owned(),
        dir: input
            .dir
            .clone()
            .or_else(|| file.and_then(|f| f.dir.as_ref().map(PathBuf::from)))
            .unwrap_or_else(|| input.current_dir.clone()),
        auto: input
            .auto
            .or(file.and_then(|f| f.auto))
            .unwrap_or(Auto::Safe),
        timeout_sec: input
            .timeout_sec
            .or(file.and_then(|f| f.timeout_sec))
            .unwrap_or(0),
        mode,
        rounds,
        threshold,
        parallelism,
        execute: input.execute.unwrap_or(file.is_some_and(|f| f.execute)),
        adaptive,
        chair,
        seats,
        providers,
    })
}

/// A council that is seated in its room, with the motion on the table.
pub struct Council {
    say: Say,
    plan: CouncilPlan,
}

/// Seat a council in a new room and put the motion to it.
pub fn council_prepare(store: &Arc<Store>, input: CouncilIn) -> Result<Council> {
    let plan = council_plan(&store.catalog()?, &input)?;
    let topic: String = plan
        .motion
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(TOPIC_LENGTH)
        .collect();
    let room = room_create(
        store,
        RoomNew {
            name: plan.name.clone(),
            topic,
            dir: plan.dir.clone(),
            auto: plan.auto,
            timeout_sec: plan.timeout_sec,
            members: plan
                .seats
                .iter()
                .map(|seat| Seat {
                    spec: AgentSpec {
                        name: Some(seat.name.clone()),
                        kind: seat.kind,
                        model: seat.model.clone(),
                        role: Some(seat.role.clone()),
                    },
                    brief: seat.brief.clone(),
                })
                .collect(),
        },
    )?;
    let say = say_prepare(
        store,
        SayIn {
            room: room.id.clone(),
            text: plan.motion.clone(),
            to: Vec::new(),
            mode: SayMode::Council,
            rounds: plan.rounds,
            agree: 0,
            council: CouncilRules {
                threshold: plan.threshold,
                parallelism: plan.parallelism,
                execute: plan.execute,
                convene: if plan.adaptive {
                    plan.providers.clone()
                } else {
                    Vec::new()
                },
            },
            cancel: input.cancel,
            parent_client: input.parent_client,
        },
    );
    match say {
        Ok(say) => Ok(Council { say, plan }),
        Err(error) => {
            // A council that cannot sit leaves no empty room behind.
            store.delete_room(&room.id)?;
            Err(error)
        }
    }
}

impl Council {
    pub fn id(&self) -> &str {
        self.say.id()
    }

    pub fn plan(&self) -> &CouncilPlan {
        &self.plan
    }

    pub fn execute(self) -> Result<SayOut> {
        self.say.execute()
    }
}

/// Call a council and wait for its decision.
pub fn council(store: &Arc<Store>, input: CouncilIn) -> Result<SayOut> {
    council_prepare(store, input)?.execute()
}

/// The votes of one round.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub round: u32,
    /// The message that was voted on.
    pub proposal: i64,
    pub approve: Vec<String>,
    pub reject: Vec<String>,
    /// Voting members who cast no vote: no reply, or a reply without one.
    pub abstain: Vec<String>,
    /// Approvals the proposal needed.
    pub needed: usize,
    pub carried: bool,
}

/// What became of a decision that was to be carried out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    pub executor: String,
    pub reviewer: String,
    /// How often the work was handed in.
    pub attempts: u32,
    /// What the last review said. `None` when the work was never reviewed.
    pub passed: Option<bool>,
}

/// How a council decided its motion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CouncilOut {
    pub chair: String,
    pub rounds: Vec<Tally>,
    pub outcome: Decided,
    /// The message that holds the decision: the proposal that carried, or the ruling.
    pub decision: i64,
    /// Who voted against in the last round.
    pub dissent: Vec<String>,
    pub work: Option<Work>,
}

/// Run `work` on every item, at most `width` at a time, and return the results in order.
fn fan_out<I: Sync, T: Send>(items: &[I], width: usize, work: impl Fn(&I) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<T>>> = Mutex::new(items.iter().map(|_| None).collect());
    thread::scope(|scope| {
        for _ in 0..width.min(items.len()) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else { break };
                    let value = work(item);
                    results.lock().unwrap_or_else(PoisonError::into_inner)[index] = Some(value);
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .into_iter()
        .map(|result| result.expect("every item was worked on"))
        .collect()
}

fn vote_tag(text: &str) -> Option<Tag> {
    Some(match parse_vote(text) {
        Some(true) => Tag::Approve,
        Some(false) => Tag::Reject,
        None => Tag::Abstain,
    })
}

fn review_tag(text: &str) -> Option<Tag> {
    Some(match parse_review(text) {
        Some(true) => Tag::Pass,
        Some(false) | None => Tag::Fail,
    })
}

impl Say {
    fn council_step<'a>(&self, id: String, round: u32, ask: RoomAsk<'a>, tag: Tag) -> Step<'a> {
        let file: fn(&str) -> Option<Tag> = match tag {
            Tag::Roster => |_| Some(Tag::Roster),
            Tag::Position => |_| Some(Tag::Position),
            Tag::Proposal => |_| Some(Tag::Proposal),
            Tag::Ruling => |_| Some(Tag::Ruling),
            Tag::Work => |_| Some(Tag::Work),
            Tag::Pass | Tag::Fail => review_tag,
            Tag::Approve | Tag::Reject | Tag::Abstain => vote_tag,
        };
        Step {
            id,
            number: self.next_turn(),
            round,
            ask,
            horizon: None,
            tag: file,
        }
    }

    /// A turn of the chair. Without the chair the council cannot go on.
    fn chair_turn(&self, chair: &str, step: Step<'_>) -> Result<MessageRecord> {
        self.turn(chair, None, &step)?.ok_or_else(|| {
            Error::Usage(format!("{chair} left the room while chairing the council"))
        })
    }

    /// The same step for several members at once, none of them reading past `horizon`.
    /// Returns who answered what. Who failed is noted and sits the rest out.
    fn together(
        &self,
        names: &[String],
        horizon: i64,
        failed: &mut Vec<(String, Error)>,
        step: impl Fn(&str) -> Step<'static> + Sync,
    ) -> Result<Vec<(String, MessageRecord)>> {
        let results = fan_out(names, usize::from(self.rules.parallelism), |name| {
            if self.run.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let mut step = step(name);
            step.horizon = Some(horizon);
            self.turn(name, None, &step)
        });
        let mut replies = Vec::new();
        for (name, result) in names.iter().zip(results) {
            match result {
                Ok(Some(reply)) => replies.push((name.clone(), reply)),
                Ok(None) => {}
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => self.missed(name, error, failed)?,
            }
        }
        Ok(replies)
    }

    fn say(&self, text: &str) -> Result<()> {
        notice(&self.run.store, &self.room.id, Some(self.run.id()), text)
    }

    /// The chair of an adaptive council picks the roles; each is seated on the next
    /// of the agents the council was given.
    fn convene(&self, chair: &str, out: &mut SayOut) -> Result<Vec<String>> {
        let roles = PERSONAS
            .iter()
            .filter(|role| role.id != CHAIR)
            .map(|role| format!("{}: {}", role.id, role.focus))
            .collect::<Vec<_>>()
            .join("\n");
        let ask = RoomAsk::Roster {
            roles: &roles,
            most: COUNCIL_ADAPTIVE_SEATS,
        };
        let reply = self.chair_turn(
            chair,
            self.council_step("roster".into(), 0, ask, Tag::Roster),
        )?;
        let mut picked = parse_roles(&reply.text, COUNCIL_ADAPTIVE_SEATS);
        out.replies.push(reply);
        if picked.len() < 2 {
            self.say("The chair named fewer than two roles, so the standard council is seated.")?;
            picked = CouncilMode::Standard
                .roster()
                .iter()
                .filter(|role| **role != CHAIR)
                .filter_map(|role| persona(role))
                .collect();
        }
        // The chair sits on the first agent, so the others start with the second.
        let agents = self.rules.convene.iter().cycle().skip(1);
        picked
            .into_iter()
            .zip(agents)
            .map(|(role, agent)| {
                let seat = Seat::from(AgentSpec {
                    name: None,
                    role: Some(role.id.to_owned()),
                    ..agent.clone()
                });
                Ok(room_invite(&self.run.store, &self.room, &seat)?.name)
            })
            .collect()
    }

    /// The member best suited to a job by its role, among `names` in their order.
    fn suited(
        &self,
        names: &[String],
        roles: &[&str],
        except: Option<&str>,
    ) -> Result<Option<String>> {
        let members = self.run.store.members(&self.room.id, false)?;
        let holder = |role: &&str| {
            names.iter().find(|name| {
                Some(name.as_str()) != except
                    && members
                        .iter()
                        .any(|m| m.name == **name && m.role.as_deref() == Some(*role))
            })
        };
        Ok(roles.iter().find_map(holder).cloned())
    }

    /// Have the decision carried out by one member and checked by another, and the
    /// work sent back while the review fails.
    fn carry_out(
        &self,
        chair: &str,
        voters: &[String],
        out: &mut SayOut,
        failed: &mut Vec<(String, Error)>,
    ) -> Result<Work> {
        let executor = match self.suited(voters, EXECUTORS, None)? {
            Some(name) => name,
            None => voters
                .first()
                .map_or_else(|| chair.to_owned(), Clone::clone),
        };
        let reviewer = match self.suited(voters, REVIEWERS, Some(&executor))? {
            Some(name) => name,
            None if executor != chair => chair.to_owned(),
            None => voters
                .iter()
                .find(|name| **name != executor)
                .cloned()
                .unwrap_or_else(|| chair.to_owned()),
        };
        self.say(&format!(
            "{executor} carries out the decision and {reviewer} reviews the work."
        ))?;
        let mut work = Work {
            executor,
            reviewer,
            attempts: 0,
            passed: None,
        };
        for attempt in 1..=1 + COUNCIL_FIX_ROUNDS {
            let ask = match attempt {
                1 => RoomAsk::Execute,
                _ => RoomAsk::Fix,
            };
            let step = self.council_step(format!("work-{attempt}"), 0, ask, Tag::Work);
            match self.turn(&work.executor, None, &step) {
                Ok(Some(reply)) => out.replies.push(reply),
                Ok(None) => break,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    self.missed(&work.executor, error, failed)?;
                    break;
                }
            }
            work.attempts = attempt;
            let step =
                self.council_step(format!("review-{attempt}"), 0, RoomAsk::Review, Tag::Pass);
            match self.turn(&work.reviewer, None, &step) {
                Ok(Some(reply)) => {
                    work.passed = Some(reply.tag == Some(Tag::Pass));
                    out.replies.push(reply);
                }
                Ok(None) => break,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    work.passed = None;
                    self.missed(&work.reviewer, error, failed)?;
                    break;
                }
            }
            if work.passed == Some(true) {
                break;
            }
        }
        self.say(&match (work.passed, work.attempts) {
            (Some(true), _) => "The review passed.".to_owned(),
            (Some(false), 1) => "The review did not pass.".to_owned(),
            (Some(false), attempts) => {
                format!("The review did not pass after {attempts} attempts.")
            }
            (None, _) => "The work was not reviewed.".to_owned(),
        })?;
        Ok(work)
    }

    /// Put the motion that opened this run to the council.
    pub(crate) fn council(
        &mut self,
        out: &mut SayOut,
        failed: &mut Vec<(String, Error)>,
    ) -> Result<()> {
        let chair = self.speakers[0].clone();
        let mut voters: Vec<String> = self.speakers[1..].to_vec();
        if !self.rules.convene.is_empty() {
            voters = self.convene(&chair, out)?;
            self.speakers.truncate(1);
            self.speakers.extend(voters.iter().cloned());
        }

        let positions = self.together(&voters, self.opening, failed, |name| {
            self.council_step(
                format!("position-{name}"),
                0,
                RoomAsk::Position,
                Tag::Position,
            )
        })?;
        // Who failed once sits the rest out, and counts as not approving.
        let mut active: Vec<String> = positions.iter().map(|(name, _)| name.clone()).collect();
        out.replies
            .extend(positions.into_iter().map(|(_, reply)| reply));
        if active.is_empty() {
            return Err(match failed.first() {
                Some((_, error)) => error.clone(),
                None => Error::Usage("Every member left the room".into()),
            });
        }

        let rounds = self.run.record.rounds;
        let needed = approvals_needed(self.rules.threshold, voters.len());
        let mut tallies: Vec<Tally> = Vec::new();
        let mut decision = None;
        for round in 1..=rounds {
            if self.run.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let ask = match round {
                1 => RoomAsk::Propose,
                _ => RoomAsk::Revise,
            };
            let step = self.council_step(format!("proposal-{round}"), round, ask, Tag::Proposal);
            let proposal = self.chair_turn(&chair, step)?;
            let votes = self.together(&active, proposal.id, failed, |name| {
                self.council_step(
                    format!("vote-{round}-{name}"),
                    round,
                    RoomAsk::Vote,
                    Tag::Approve,
                )
            })?;
            active = votes.iter().map(|(name, _)| name.clone()).collect();
            let cast = |tag: Tag| -> Vec<String> {
                votes
                    .iter()
                    .filter(|(_, reply)| reply.tag == Some(tag))
                    .map(|(name, _)| name.clone())
                    .collect()
            };
            let (approve, reject) = (cast(Tag::Approve), cast(Tag::Reject));
            let tally = Tally {
                round,
                proposal: proposal.id,
                abstain: voters
                    .iter()
                    .filter(|name| !approve.contains(name) && !reject.contains(name))
                    .cloned()
                    .collect(),
                carried: approve.len() >= needed,
                needed,
                approve,
                reject,
            };
            out.replies.push(proposal);
            out.replies
                .extend(votes.into_iter().map(|(_, reply)| reply));
            self.run.event(None, "tally", json!(tally))?;
            let count = format!(
                "Round {round}: {} of {} approve",
                tally.approve.len(),
                voters.len()
            );
            self.say(&if tally.carried {
                format!("{count}. The proposal carries.")
            } else if round < rounds && !active.is_empty() {
                format!("{count}, {needed} needed. The chair revises the proposal.")
            } else {
                format!("{count}, {needed} needed. The chair decides.")
            })?;
            let carried = tally.carried;
            if carried {
                decision = Some(tally.proposal);
            }
            tallies.push(tally);
            if carried || active.is_empty() {
                break;
            }
        }
        let (outcome, decision) = match decision {
            Some(proposal) => (Decided::Carried, proposal),
            None => {
                let ask = RoomAsk::Rule {
                    rounds: tallies.len() as u32,
                };
                let ruling = self.chair_turn(
                    &chair,
                    self.council_step("ruling".into(), 0, ask, Tag::Ruling),
                )?;
                let id = ruling.id;
                out.replies.push(ruling);
                (Decided::Ruled, id)
            }
        };
        let mut council = CouncilOut {
            chair: chair.clone(),
            dissent: tallies
                .last()
                .map_or_else(Vec::new, |last| last.reject.clone()),
            rounds: tallies,
            outcome,
            decision,
            work: None,
        };
        self.run.event(
            None,
            "decision",
            json!({"outcome": outcome, "decision": decision, "dissent": council.dissent}),
        )?;
        if self.rules.execute {
            council.work = Some(self.carry_out(&chair, &active, out, failed)?);
        }
        out.council = Some(council);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fan_out_keeps_order_and_respects_the_width() {
        let running = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);
        let items: Vec<u32> = (0..9).collect();
        let doubled = fan_out(&items, 3, |n| {
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            thread::sleep(std::time::Duration::from_millis(5));
            running.fetch_sub(1, Ordering::SeqCst);
            n * 2
        });
        assert_eq!(doubled, (0..9).map(|n| n * 2).collect::<Vec<_>>());
        assert!((2..=3).contains(&most.load(Ordering::SeqCst)));
        assert!(fan_out(&[] as &[u32], 3, |n| *n).is_empty());
    }
}
