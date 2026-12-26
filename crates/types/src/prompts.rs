use crate::{AgentSlot, PROMPT_CLAMP, RelayMode, STOP_TOKEN};

fn role_for(mode: RelayMode, index: usize) -> (&'static str, &'static str) {
    match mode {
        RelayMode::Pair => (
            "peer",
            "Build on the previous work. Reject it if it is wrong or untested.",
        ),
        RelayMode::Force => (
            "adversary",
            "Find defects and fix them. Sign off only when the work is correct and tested.",
        ),
        RelayMode::Review if index == 0 => {
            ("builder", "Implement the goal. Address every review point.")
        }
        RelayMode::Review => (
            "reviewer",
            "Run the work. Demand concrete fixes. Do not sign off early.",
        ),
    }
}

/// Cut `text` to at most `max` bytes on a character boundary.
fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…[truncated]", &text[..end])
}

pub fn frame_ask(slot: &AgentSlot, prompt: &str) -> String {
    if slot.has_run {
        prompt.to_owned()
    } else {
        format!(
            "You share this working directory. Read or edit files as needed, then answer directly.\n\n{prompt}"
        )
    }
}

pub struct RelayTurn<'a> {
    pub goal: &'a str,
    /// Names of everyone in the relay, in speaking order.
    pub team: &'a str,
    pub mode: RelayMode,
    /// Position of this agent in the speaking order.
    pub index: usize,
    /// The previous speaker and what they said. `None` on the opening turn.
    pub previous: Option<(&'a str, &'a str)>,
}

pub fn frame_relay(slot: &AgentSlot, turn: &RelayTurn<'_>) -> String {
    let name = &slot.name;
    let previous = turn
        .previous
        .map(|(who, text)| (who, truncate(text, PROMPT_CLAMP)));
    if slot.has_run
        && let Some((who, text)) = &previous
    {
        return format!(
            "Your turn, {name}. Inspect {who}'s files. Advance the goal. Challenge weak work. End with {STOP_TOKEN} only if the goal is met.\n\n{who} said:\n\"\"\"\n{text}\n\"\"\""
        );
    }
    let (role, directive) = role_for(turn.mode, turn.index);
    let mut prompt = format!(
        "You are {name}. Shared working directory. Team order: {}. Role: {role}.\n\nGoal:\n{}\n\nDo one concrete step toward the goal. Inspect files on disk. Reply with: files changed, commands and results, next step, disagreements.\n{directive}\nThe last line may be exactly {STOP_TOKEN} only when the goal is met. Never write that token anywhere else.",
        turn.team, turn.goal
    );
    match &previous {
        None => prompt.push_str("\nStart. Take the first step, then hand off."),
        Some((who, text)) => prompt.push_str(&format!(
            "\nPrevious engineer {who} said:\n\"\"\"\n{text}\n\"\"\""
        )),
    }
    prompt
}

/// Put the replies of the tasks a team task depends on in front of its prompt.
pub fn frame_handoff(prompt: &str, upstream: &[(&str, &str)]) -> String {
    if upstream.is_empty() {
        return prompt.to_owned();
    }
    let share = PROMPT_CLAMP / upstream.len();
    let mut out = String::from("Results of the tasks this one depends on:\n");
    for (task, text) in upstream {
        out.push_str(&format!(
            "\n[{task}]\n\"\"\"\n{}\n\"\"\"\n",
            truncate(text, share)
        ));
    }
    out.push_str("\nYour task:\n");
    out.push_str(prompt);
    out
}

pub struct RoomTurn<'a> {
    pub name: &'a str,
    pub room: &'a str,
    pub topic: &'a str,
    pub brief: &'a str,
    pub dir: &'a str,
    /// The other members of the room.
    pub others: &'a [&'a str],
    /// False once this agent has a session that already holds the introduction.
    pub first: bool,
    /// Messages the agent has not been shown yet, oldest first, as (author, text).
    pub unseen: &'a [(&'a str, &'a str)],
    /// The role the agent speaks as: its title and what it is told. A role the
    /// operator made up has a title only; the brief describes it.
    pub role: Option<(&'a str, &'a str)>,
    pub ask: RoomAsk<'a>,
}

/// What a member is asked to do with its turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomAsk<'a> {
    /// Answer the room.
    Reply,
    /// Take the work further in a back-and-forth that ends when the agents sign off.
    Relay,
    /// Council, the chair of an adaptive one: pick who else sits on it.
    Roster { roles: &'a str, most: usize },
    /// Council: say where you stand, without having read the others.
    Position,
    /// Council, the chair: turn the positions into a proposal.
    Propose,
    /// Council: vote on the proposal.
    Vote,
    /// Council, the chair: rewrite a proposal that did not carry.
    Revise,
    /// Council, the chair: decide after the last round failed.
    Rule { rounds: u32 },
    /// Council: carry out the decision.
    Execute,
    /// Council: check the work against the decision.
    Review,
    /// Council: repair what the review found.
    Fix,
}

impl RoomAsk<'_> {
    /// The step of a council this turn is, as events name it.
    pub fn phase(self) -> Option<&'static str> {
        Some(match self {
            Self::Reply | Self::Relay => return None,
            Self::Roster { .. } => "roster",
            Self::Position => "position",
            Self::Propose | Self::Revise => "proposal",
            Self::Vote => "vote",
            Self::Rule { .. } => "ruling",
            Self::Execute | Self::Fix => "work",
            Self::Review => "review",
        })
    }

    fn closing(self, name: &str) -> String {
        const HANDS_OFF: &str = "Do not change any files in this step.";
        match self {
            Self::Reply => format!("Your turn, {name}."),
            Self::Relay => format!(
                "Your turn, {name}. Take the work one step further and say where you disagree. End with {STOP_TOKEN} alone on the last line only when you consider the matter settled."
            ),
            Self::Roster { roles, most } => format!(
                "You chair a council on the motion above, {name}. Choose who should sit on it: between 2 and {most} of these roles, the ones this motion needs.\n{roles}\nAnswer with the role names only, one per line."
            ),
            Self::Position => format!(
                "The council is asked to decide the motion above. Give your position, {name}: what should be done and why, the main risk you see, and what would change your mind. The other members answer at the same time; you will read them afterwards. {HANDS_OFF}"
            ),
            Self::Propose => format!(
                "You chair this council, {name}. The positions are above. Write one proposal the members can vote on: the decision, the steps to carry it out, and the objections you did not take up, with the reason. {HANDS_OFF}"
            ),
            Self::Vote => format!(
                "Vote on the chair's proposal above, {name}. Give your reasons briefly, the weightiest first, then end with one of these two lines and nothing after it:\nVOTE: APPROVE\nVOTE: REJECT\nApprove what you can stand behind even if you would have done it differently. Reject for a defect you can name, and say what would fix it. {HANDS_OFF}"
            ),
            Self::Revise => format!(
                "The proposal did not get the votes it needs, {name}. The votes are above. Write the revised proposal in full: take up the objections that are right, and say which ones you leave aside and why. {HANDS_OFF}"
            ),
            Self::Rule { rounds } => format!(
                "The council did not reach the votes it needs in {rounds} {}, {name}. As chair you decide now. Write the decision in full, the steps to carry it out, and record who disagrees and on what. {HANDS_OFF}",
                if rounds == 1 { "round" } else { "rounds" }
            ),
            Self::Execute => format!(
                "The council has decided, {name}; the decision is above. Carry it out now in the working directory, then report what you changed and how you checked it."
            ),
            Self::Review => format!(
                "Check the work reported above against the council's decision, {name}. Read the changes and run what can be run. List what is wrong or missing, then end with one of these two lines and nothing after it:\nVERDICT: PASS\nVERDICT: FAIL"
            ),
            Self::Fix => format!(
                "The review did not pass, {name}. Fix what the reviewer listed, then report what you changed and how you checked it."
            ),
        }
    }
}

pub fn frame_room(turn: &RoomTurn<'_>) -> String {
    let name = turn.name;
    let mut prompt = String::new();
    if turn.first {
        let company = match turn.others {
            [] => "the operator".to_owned(),
            others => format!("{} and the operator", others.join(", ")),
        };
        prompt.push_str(&format!(
            "You are {name}, in the room \"{}\" with {company}. Everyone works in the same directory: {}.\n",
            turn.room, turn.dir
        ));
        if !turn.topic.trim().is_empty() {
            prompt.push_str(&format!("Topic of the room: {}\n", turn.topic.trim()));
        }
        match turn.role {
            Some((title, "")) => prompt.push_str(&format!("Your role here: {title}.\n")),
            Some((title, told)) => {
                prompt.push_str(&format!("Your role here: {title}. {told}\n"));
            }
            None => {}
        }
        if !turn.brief.trim().is_empty() {
            prompt.push_str(&format!("Your brief: {}\n", turn.brief.trim()));
        }
        prompt.push_str(
            "Read or edit files as needed. Answer the room in plain text and say what you changed.\n\nThe room so far:\n",
        );
    } else {
        prompt.push_str("Since your last turn in the room:\n");
    }
    // When the backlog is larger than a prompt may be, the newest messages are kept.
    let mut budget = PROMPT_CLAMP;
    let mut kept = Vec::new();
    for (author, text) in turn.unseen.iter().rev() {
        if budget == 0 {
            break;
        }
        let text = truncate(text, budget);
        budget = budget.saturating_sub(text.len());
        kept.push((author, text));
    }
    match turn.unseen.len() - kept.len() {
        0 => {}
        1 => prompt.push_str("\n[1 earlier message left out]\n"),
        n => prompt.push_str(&format!("\n[{n} earlier messages left out]\n")),
    }
    for (author, text) in kept.iter().rev() {
        prompt.push_str(&format!("\n[{author}]\n{text}\n"));
    }
    prompt.push('\n');
    prompt.push_str(&turn.ask.closing(name));
    prompt
}
