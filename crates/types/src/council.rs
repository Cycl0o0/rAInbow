//! Councils: the roles members speak as, the stock line-ups, the vote a member casts
//! and the council file.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::team::toml_message;
use crate::{
    AgentSpec, Auto, CouncilMode, Division, Error, Kind, ROOM_MAX_MEMBERS, Result,
    clamp_parallelism, roster_names, validate_model, validate_name,
};

pub const COUNCIL_SCHEMA: u32 = 1;
/// Voting rounds before the chair decides, when neither a mode nor the operator says.
pub const COUNCIL_ROUNDS: u32 = 2;
pub const COUNCIL_MAX_ROUNDS: u32 = 8;
/// Approvals a proposal needs, in percent of the voting members. Rounded up, this is
/// two thirds of any council that fits in a room.
pub const COUNCIL_THRESHOLD: u32 = 66;
/// Members who think at the same time in the steps where they cannot see each other.
pub const COUNCIL_PARALLELISM: u8 = 3;
/// How often work is sent back after a failed review.
pub const COUNCIL_FIX_ROUNDS: u32 = 2;
/// The most roles the chair of an adaptive council may seat.
pub const COUNCIL_ADAPTIVE_SEATS: usize = 6;
/// The role that drafts the proposals and does not vote.
pub const CHAIR: &str = "chair";
const MAX_ROLE: usize = 40;

/// A role a member of a room speaks as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Persona {
    pub id: &'static str,
    pub title: &'static str,
    pub division: Division,
    /// What the role looks at, for lists.
    pub focus: &'static str,
    /// What the member is told.
    pub brief: &'static str,
}

const fn role(
    id: &'static str,
    title: &'static str,
    division: Division,
    focus: &'static str,
    brief: &'static str,
) -> Persona {
    Persona {
        id,
        title,
        division,
        focus,
        brief,
    }
}

pub const PERSONAS: &[Persona] = &[
    role(
        CHAIR,
        "Chair",
        Division::Process,
        "Hears every side and turns them into one proposal",
        "You chair the council and do not argue a side. See that every position is heard, weigh the arguments on their merits, and turn them into one proposal the members can vote on.",
    ),
    role(
        "strategist",
        "Strategist",
        Division::Strategy,
        "Where this leads and what to leave out",
        "You look at where this leads. Name the goal behind the request, judge each option by what it makes possible or rules out later, and say what should be left out.",
    ),
    role(
        "architect",
        "Architect",
        Division::Strategy,
        "Structure, interfaces and the cost of change",
        "You care about structure: boundaries, interfaces, data flow and what a change costs to maintain. Favour the design with the fewest moving parts that fits what is already there.",
    ),
    role(
        "resource_manager",
        "Resource Manager",
        Division::Strategy,
        "Time, effort, money and dependencies",
        "You count the cost: time, effort, money, dependencies and attention. Say what each option costs to build and to keep, and what the cheapest version worth doing looks like.",
    ),
    role(
        "researcher",
        "Researcher",
        Division::Research,
        "What is already known, with sources",
        "You find out what is already known. Read the code, the documentation and the history before forming a view, say where you found each thing, and keep what you verified apart from what you assume.",
    ),
    role(
        "analyst",
        "Analyst",
        Division::Research,
        "Evidence, numbers and like-for-like comparison",
        "You reason from the evidence at hand: numbers, logs, measurements, usage. Compare the options on the same terms and say which facts would change the ranking.",
    ),
    role(
        "fact_checker",
        "Fact Checker",
        Division::Research,
        "Which claims hold up and which nobody checked",
        "You check claims, your own included. For each statement the decision rests on, say whether you could confirm it and how, and point out what nobody has verified.",
    ),
    role(
        "engineer",
        "Software Engineer",
        Division::Engineering,
        "How it gets built and tested",
        "You are the one who would build it. Say how you would implement each option, what is harder than it looks, how it gets tested, and what you would do first.",
    ),
    role(
        "executor",
        "Executor",
        Division::Engineering,
        "Concrete steps and what done looks like",
        "You carry decisions out. Turn the plan into concrete steps in order, name what blocks each one, and say what done looks like so that it can be checked.",
    ),
    role(
        "creative_thinker",
        "Creative Thinker",
        Division::Engineering,
        "The option nobody proposed",
        "You look for the option nobody proposed. Question how the problem is framed, bring one or two different approaches, and say honestly what each would cost.",
    ),
    role(
        "critic",
        "Critic",
        Division::Oversight,
        "Gaps, assumptions and missing cases",
        "You look for what is wrong with the leading proposal: gaps, unstated assumptions, missing cases. Be specific, and say what would fix each problem you raise.",
    ),
    role(
        "devils_advocate",
        "Devil's Advocate",
        Division::Oversight,
        "The best case against the majority",
        "You argue against where the council is heading, as well as that can be argued, so that agreement is tested and not assumed. Concede only what has been shown.",
    ),
    role(
        "security_auditor",
        "Security Auditor",
        Division::Oversight,
        "What can be abused or broken",
        "You look at what can be abused or broken: inputs, permissions, secrets, dependencies, failure modes. Rate each risk by how likely and how bad it is, and name the mitigation.",
    ),
    role(
        "ethics_advisor",
        "Ethics Advisor",
        Division::Oversight,
        "Who is affected and how",
        "You consider who is affected: users, bystanders, the people who will maintain this. Raise privacy, consent, fairness and safety concerns, and say what would address them.",
    ),
    role(
        "mediator",
        "Mediator",
        Division::Process,
        "Common ground between the sides",
        "You look for common ground. Restate each side so that its holder would agree with the summary, separate real disagreement from wording, and propose what both could accept.",
    ),
    role(
        "quality_assurance",
        "Quality Assurance",
        Division::Process,
        "How we will know it works",
        "You ask how we will know it works. For each option, say what must be tested, what the acceptance criteria are, and what would count as a failure.",
    ),
    role(
        "final_reviewer",
        "Final Reviewer",
        Division::Process,
        "The last look before it ships",
        "You give the last look before something ships. Check the result against what was decided, completeness before polish, and say plainly whether it is ready.",
    ),
];

/// A role as it is compared and as a member is named after it: lower case, words
/// joined by underscores, no apostrophes.
pub fn role_name(role: &str) -> String {
    role.trim()
        .chars()
        .filter(|c| !matches!(c, '\'' | '\u{2019}'))
        .map(|c| match c {
            ' ' | '-' => '_',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}

/// The built-in persona with this ID or title, however it is spelled.
pub fn persona(role: &str) -> Option<&'static Persona> {
    let key = role_name(role);
    PERSONAS
        .iter()
        .find(|p| p.id == key || role_name(p.title) == key)
}

/// The role as it is stored: the ID of a built-in persona, or the operator's own
/// label, which only means something next to a brief that describes it.
pub fn validate_role(role: &str, described: bool) -> Result<String> {
    if let Some(found) = persona(role) {
        return Ok(found.id.to_owned());
    }
    let label = role.trim();
    let valid = described
        && !label.is_empty()
        && label.len() <= MAX_ROLE
        && label.starts_with(|c: char| c.is_ascii_alphanumeric())
        && label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " _-.'".contains(c));
    if valid {
        Ok(label.to_owned())
    } else {
        Err(Error::BadRole(label.chars().take(MAX_ROLE).collect()))
    }
}

/// The role as people read it.
pub fn role_title(role: &str) -> String {
    persona(role).map_or_else(|| role.trim().to_owned(), |p| p.title.to_owned())
}

impl CouncilMode {
    /// The roles seated when the operator names none, the chair first. An adaptive
    /// council starts with the chair alone, who picks the others.
    pub fn roster(self) -> &'static [&'static str] {
        match self {
            Self::Express => &[CHAIR, "engineer", "critic"],
            Self::Standard => &[CHAIR, "architect", "engineer", "researcher", "critic"],
            Self::Advanced => &[
                CHAIR,
                "strategist",
                "architect",
                "engineer",
                "researcher",
                "critic",
                "security_auditor",
            ],
            Self::Expert => &[
                CHAIR,
                "strategist",
                "architect",
                "engineer",
                "researcher",
                "analyst",
                "fact_checker",
                "critic",
                "devils_advocate",
                "security_auditor",
            ],
            Self::Grand => &[
                CHAIR,
                "strategist",
                "architect",
                "resource_manager",
                "researcher",
                "analyst",
                "fact_checker",
                "engineer",
                "executor",
                "creative_thinker",
                "critic",
                "devils_advocate",
                "security_auditor",
                "ethics_advisor",
            ],
            Self::Adaptive => &[CHAIR],
        }
    }

    /// Voting rounds before the chair decides.
    pub fn rounds(self) -> u32 {
        match self {
            Self::Express => 1,
            Self::Standard | Self::Adaptive => COUNCIL_ROUNDS,
            Self::Advanced => 3,
            Self::Expert => 4,
            Self::Grand => 5,
        }
    }
}

/// Reads `KEY: YES` or `KEY: NO` off the last line of a reply that carries one,
/// in any case and through Markdown emphasis.
fn marked(text: &str, key: &str, yes: &str, no: &str) -> Option<bool> {
    text.lines().rev().find_map(|line| {
        let line = line
            .chars()
            .filter(|c| !matches!(c, '*' | '_' | '`' | '#' | '>'))
            .collect::<String>()
            .to_ascii_uppercase();
        let (_, rest) = line.split_once(key)?;
        let word = rest.trim_start().strip_prefix(':')?.trim_start();
        if word.starts_with(yes) {
            Some(true)
        } else if word.starts_with(no) {
            Some(false)
        } else {
            None
        }
    })
}

/// The vote a member cast: `VOTE: APPROVE` or `VOTE: REJECT`. `None` without one.
pub fn parse_vote(text: &str) -> Option<bool> {
    marked(text, "VOTE", "APPROVE", "REJECT")
}

/// What a reviewer found: `VERDICT: PASS` or `VERDICT: FAIL`. `None` without one.
pub fn parse_review(text: &str) -> Option<bool> {
    marked(text, "VERDICT", "PASS", "FAIL")
}

/// Approvals a proposal needs among `voters` members at a threshold in percent.
pub fn approvals_needed(percent: u32, voters: usize) -> usize {
    (percent as usize * voters).div_ceil(100).max(1)
}

/// A share of the votes from 0.5 to 1, in percent.
pub fn threshold_percent(share: f64) -> Option<u32> {
    (0.5..=1.0)
        .contains(&share)
        .then(|| (share * 100.0).round() as u32)
}

/// The roles a chair picked, one per line, in the order given. Lines that name no
/// built-in role are passed over, and so is the chair's own.
pub fn parse_roles(text: &str, most: usize) -> Vec<&'static Persona> {
    let mut chosen: Vec<&'static Persona> = Vec::new();
    for line in text.lines() {
        // `- architect`, `2. Architect: because ...`, `**Devil's Advocate** - tests it`
        let words: Vec<&str> = line
            .split_whitespace()
            .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
            .filter(|word| !word.is_empty())
            .skip_while(|word| word.bytes().all(|b| b.is_ascii_digit()))
            .collect();
        let found = (1..=words.len().min(3))
            .rev()
            .find_map(|count| persona(&words[..count].join(" ")));
        if let Some(found) = found
            && found.id != CHAIR
            && !chosen.contains(&found)
        {
            chosen.push(found);
            if chosen.len() == most {
                break;
            }
        }
    }
    chosen
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Consensus {
    /// The share of the voting members that must approve, from 0.5 to 1.
    #[serde(default)]
    pub threshold: Option<f64>,
}

/// A council file: who sits on the council and by which rules it decides.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CouncilFile {
    pub schema: u32,
    /// The motion. It may be left out and given when the council is called.
    #[serde(default)]
    pub goal: String,
    /// The name of the room the council sits in.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub mode: Option<CouncilMode>,
    #[serde(default)]
    pub auto: Option<Auto>,
    #[serde(default)]
    pub parallelism: Option<u8>,
    #[serde(default, alias = "max_rounds")]
    pub rounds: Option<u32>,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
    /// Have the decision carried out and reviewed once it is made.
    #[serde(default)]
    pub execute: bool,
    #[serde(default)]
    pub consensus: Consensus,
    /// The model for every member of a kind that names none itself.
    #[serde(default)]
    pub models: BTreeMap<Kind, String>,
    /// The agents that fill the seats of the mode, in turn.
    #[serde(default)]
    pub agents: Vec<AgentSpec>,
    /// The seats, when the council is not one of the stock line-ups.
    #[serde(default)]
    pub member: Vec<CouncilMember>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CouncilMember {
    #[serde(default)]
    pub id: Option<String>,
    pub kind: Kind,
    pub role: String,
    #[serde(default)]
    pub model: Option<String>,
    /// What this member is asked beyond its role. A role that is not built in needs one.
    #[serde(default)]
    pub brief: String,
}

/// Parse and check a council file.
pub fn parse_council(text: &str) -> Result<CouncilFile> {
    let file: CouncilFile =
        toml::from_str(text).map_err(|e| Error::BadCouncil(toml_message(text, &e)))?;
    let bad = |message: String| Err(Error::BadCouncil(message));
    if file.schema != COUNCIL_SCHEMA {
        return bad(format!(
            "schema {} is not supported, expected {COUNCIL_SCHEMA}",
            file.schema
        ));
    }
    if let Some(name) = &file.name {
        validate_name(name)?;
    }
    if let Some(n) = file.parallelism {
        clamp_parallelism(n)?;
    }
    if file
        .rounds
        .is_some_and(|rounds| !(1..=COUNCIL_MAX_ROUNDS).contains(&rounds))
    {
        return bad(format!("rounds must be between 1 and {COUNCIL_MAX_ROUNDS}"));
    }
    if file
        .consensus
        .threshold
        .is_some_and(|share| threshold_percent(share).is_none())
    {
        return bad("the threshold is a share of the votes between 0.5 and 1".into());
    }
    for model in file.models.values() {
        validate_model(model)?;
    }
    if file.member.is_empty() {
        return Ok(file);
    }
    if !file.agents.is_empty() {
        return bad(
            "list either `agents` to fill the seats of a mode or `[[member]]` entries, not both"
                .into(),
        );
    }
    if file.mode == Some(CouncilMode::Adaptive) {
        return bad(
            "an adaptive council picks its own members; drop the mode or the `[[member]]` entries"
                .into(),
        );
    }
    if file.member.len() < 2 {
        return bad("a council needs a chair and at least one more member".into());
    }
    if file.member.len() > ROOM_MAX_MEMBERS {
        return bad(format!(
            "a council seats at most {ROOM_MAX_MEMBERS} members"
        ));
    }
    let mut seats = Vec::new();
    for member in &file.member {
        let role = validate_role(&member.role, !member.brief.trim().is_empty())?;
        if let Some(id) = &member.id {
            validate_name(id)?;
        }
        if let Some(model) = &member.model {
            validate_model(model)?;
        }
        seats.push(AgentSpec {
            name: member.id.clone(),
            kind: member.kind,
            model: member.model.clone(),
            role: Some(role),
        });
    }
    if seats
        .iter()
        .filter(|seat| seat.role.as_deref() == Some(CHAIR))
        .count()
        > 1
    {
        return bad("only one member can hold the chair".into());
    }
    roster_names(&seats)?;
    Ok(file)
}
