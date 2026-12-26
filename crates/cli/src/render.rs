//! What the commands print for a person.
use rainbow_orch::{CouncilPlan, TeamPlan};
use rainbow_types::{Argv, MessageRole, RunStatus, TaskStatus, role_title};

use crate::ops::{DiscoverView, DoctorView, RolesView};
use crate::text::{Paint, age, between, clean, clip, span, table};
use crate::views::{
    AgentView, KindModels, MemberState, MemberView, MessageView, RoomDetail, RoomView, RunSummary,
    RunView, outcome, speaker,
};

const DASH: &str = "-";

fn or_dash(text: Option<&str>) -> String {
    text.filter(|t| !t.is_empty())
        .map_or_else(|| DASH.to_owned(), clean)
}

fn lines(parts: impl IntoIterator<Item = String>) -> String {
    parts.into_iter().collect::<Vec<_>>().join("\n")
}

pub fn agents(paint: Paint, agents: &[AgentView]) -> String {
    let rows: Vec<Vec<String>> = agents
        .iter()
        .map(|agent| {
            vec![
                agent.kind.to_string(),
                clean(&agent.agent),
                match &agent.path {
                    Some(path) => clean(path),
                    None => paint.status("not installed"),
                },
            ]
        })
        .collect();
    table(paint, &["KIND", "RUNS", "PATH"], &rows)
}

pub fn doctor(paint: Paint, report: &DoctorView) -> String {
    let state = if report.state_exists {
        format!("{} (schema {})", report.state_dir, report.schema)
    } else {
        format!("{} (not created yet)", report.state_dir)
    };
    let client = match &report.open_client {
        Some(client) => format!("{} (process {})", client.label, client.pid),
        None => "none".to_owned(),
    };
    lines([
        format!("{} {}", report.name, report.version),
        String::new(),
        agents(paint, &report.ais),
        String::new(),
        format!("State        {}", clean(&state)),
        format!("Started by   {client}"),
        format!("MCP          {}", report.mcp_protocols.join(", ")),
    ])
}

pub fn argv(argv: &Argv) -> String {
    let quote = |word: &String| {
        let plain = !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_=./:,@+".contains(c));
        if plain {
            word.clone()
        } else {
            format!("'{}'", clean(word).replace('\'', "'\\''"))
        }
    };
    std::iter::once(&argv.bin)
        .chain(&argv.args)
        .map(quote)
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn plan(paint: Paint, plan: &TeamPlan) -> String {
    let mut rows = Vec::new();
    for (stage, tasks) in plan.stages.iter().enumerate() {
        for task in tasks {
            let mut agent = clean(&task.agent);
            if !task.installed {
                agent = format!("{agent}  {}", paint.status("not installed"));
            }
            rows.push(vec![
                (stage + 1).to_string(),
                clean(&task.id),
                agent,
                or_dash(Some(&task.depends.join(", "))),
                span(task.timeout_sec as i64),
                if task.worktree { "own worktree" } else { "" }.to_owned(),
            ]);
        }
    }
    lines([
        clean(&plan.goal),
        paint.dim(&format!(
            "{} mode, {} at a time{}",
            plan.auto,
            plan.parallelism,
            if plan.handoff {
                ", results handed on"
            } else {
                ""
            }
        )),
        String::new(),
        table(
            paint,
            &["STAGE", "TASK", "AGENT", "AFTER", "TIMEOUT", ""],
            &rows,
        ),
    ])
}

fn duration(start: Option<&str>, end: Option<&str>) -> String {
    start
        .and_then(|start| between(start, end))
        .map_or_else(|| DASH.to_owned(), span)
}

fn run_line(paint: Paint, run: &RunSummary) -> Vec<String> {
    let record = &run.record;
    let ended = record.finished_at.as_deref();
    vec![
        record.id.chars().take(8).collect(),
        record.kind.to_string(),
        paint.status(outcome(record.status)),
        if run.progress.total == 0 {
            DASH.to_owned()
        } else {
            format!("{}/{}", run.progress.succeeded, run.progress.total)
        },
        if record.status.is_active() || ended.is_some() {
            duration(Some(&record.created_at), ended)
        } else {
            DASH.to_owned()
        },
        age(&record.created_at),
        match &run.room {
            Some(room) => format!("[{}] {}", clean(room), clip(&record.goal, 44)),
            None => clip(&record.goal, 52),
        },
    ]
}

pub fn runs(paint: Paint, runs: &[RunSummary]) -> String {
    if runs.is_empty() {
        return "No runs.".to_owned();
    }
    let rows: Vec<Vec<String>> = runs.iter().map(|run| run_line(paint, run)).collect();
    table(
        paint,
        &["RUN", "KIND", "STATUS", "DONE", "TOOK", "STARTED", "GOAL"],
        &rows,
    )
}

pub fn run(paint: Paint, view: &RunView) -> String {
    let record = &view.run.record;
    let mut head = vec![
        format!(
            "{} {}  {}",
            record.kind,
            paint.bold(&record.id),
            paint.status(outcome(record.status))
        ),
        clip(&record.goal, 200),
        paint.dim(&lines_inline(&[
            Some(clean(&record.dir)),
            Some(format!("{} mode", record.auto)),
            view.run
                .room
                .as_ref()
                .map(|room| format!("room {}", clean(room))),
            Some(format!("started {}", age(&record.created_at))),
            Some(format!(
                "took {}",
                duration(Some(&record.created_at), record.finished_at.as_deref())
            )),
        ])),
    ];
    if let Some(error) = &record.error
        && record.status != RunStatus::Succeeded
    {
        head.push(paint.bad(&clip(error, 300)));
    }
    if view.tasks.is_empty() {
        return lines(head);
    }
    let rows: Vec<Vec<String>> = view
        .tasks
        .iter()
        .map(|task| {
            let record = &task.record;
            let status = record.status.as_str().replace('_', " ");
            let note = match (&record.error, record.status) {
                (Some(error), TaskStatus::Succeeded) => clip(error, 60),
                (Some(error), _) => clip(error, 60),
                (None, _) => or_dash(record.stats.as_deref()),
            };
            vec![
                clean(&record.id),
                speaker(&record.name, record.kind, &clean(&task.agent)),
                paint.status(&status),
                duration(record.started_at.as_deref(), record.finished_at.as_deref()),
                note,
            ]
        })
        .collect();
    head.push(String::new());
    head.push(table(
        paint,
        &["TASK", "AGENT", "STATUS", "TOOK", "NOTE"],
        &rows,
    ));
    lines(head)
}

fn lines_inline(parts: &[Option<String>]) -> String {
    parts
        .iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" · ")
}

fn member_state(paint: Paint, member: &MemberView) -> String {
    if !member.installed {
        return paint.status("not installed");
    }
    match member.state {
        MemberState::Idle => DASH.to_owned(),
        MemberState::Queued => "queued".to_owned(),
        MemberState::Working => paint.status("working"),
        MemberState::Replied => paint.status("replied"),
        MemberState::Failed => paint.status("failed"),
    }
}

pub fn room(paint: Paint, room: &RoomView) -> String {
    let record = &room.record;
    let mut head = vec![
        format!(
            "{}{}",
            paint.bold(&clean(&record.name)),
            if record.closed_at.is_some() {
                "  closed"
            } else {
                ""
            }
        ),
        paint.dim(&lines_inline(&[
            Some(clean(&record.dir)),
            Some(format!("{} mode", record.auto)),
            Some(match room.messages {
                1 => "1 message".to_owned(),
                n => format!("{n} messages"),
            }),
            room.active_run
                .as_ref()
                .map(|run| format!("working, run {}", &run[..run.len().min(8)])),
        ])),
    ];
    if !record.topic.is_empty() {
        head.push(clean(&record.topic));
    }
    if let Some(council) = &room.council
        && let Some(tally) = council.tallies.last()
    {
        let voters = tally.approve.len() + tally.reject.len() + tally.abstain.len();
        head.push(paint.dim(&format!(
            "Last council: round {}, {} of {voters} approve{}",
            tally.round,
            tally.approve.len(),
            match council.outcome {
                Some(decided) => format!(", {decided}"),
                None => String::new(),
            }
        )));
    }
    if room.members.is_empty() {
        head.push("Nobody is seated. Invite an agent with: rainbow room invite".to_owned());
        return lines(head);
    }
    let rows: Vec<Vec<String>> = room
        .members
        .iter()
        .map(|member| {
            vec![
                (member.seat + 1).to_string(),
                clean(&member.name),
                or_dash(member.role_title.as_deref()),
                clean(&member.agent),
                member_state(paint, member),
                match &member.error {
                    Some(error) => clip(error, 50),
                    None => clip(&member.brief, 50),
                },
            ]
        })
        .collect();
    head.push(String::new());
    head.push(table(
        paint,
        &["SEAT", "NAME", "ROLE", "AGENT", "NOW", "BRIEF"],
        &rows,
    ));
    lines(head)
}

pub fn rooms(paint: Paint, rooms: &[RoomView]) -> String {
    if rooms.is_empty() {
        return "No rooms. Create one with: rainbow room create NAME AGENT...".to_owned();
    }
    let rows: Vec<Vec<String>> = rooms
        .iter()
        .map(|room| {
            let record = &room.record;
            vec![
                clean(&record.name),
                room.members.len().to_string(),
                room.messages.to_string(),
                if record.closed_at.is_some() {
                    "closed".to_owned()
                } else if room.active_run.is_some() {
                    paint.status("working")
                } else {
                    "open".to_owned()
                },
                age(&record.updated_at),
                clip(&record.topic, 48),
            ]
        })
        .collect();
    table(
        paint,
        &["ROOM", "SEATS", "MESSAGES", "STATE", "ACTIVE", "TOPIC"],
        &rows,
    )
}

/// What a council message is, next to its author.
fn tag_word(message: &MessageView) -> Option<&'static str> {
    use rainbow_types::Tag;
    Some(match message.record.tag? {
        Tag::Roster => "seats the council",
        Tag::Position => "position",
        Tag::Proposal => "proposal",
        Tag::Approve => "votes to approve",
        Tag::Reject => "votes to reject",
        Tag::Abstain => "casts no vote",
        Tag::Ruling => "ruling",
        Tag::Work => "work",
        Tag::Pass => "review: pass",
        Tag::Fail => "review: fail",
    })
}

fn message(paint: Paint, message: &MessageView) -> String {
    let record = &message.record;
    let time = record.ts.get(..16).unwrap_or(&record.ts).replace('T', " ");
    match record.role {
        MessageRole::Notice => paint.dim(&format!("{time}  {}", clean(&record.text))),
        MessageRole::Operator | MessageRole::Agent => {
            let who = match (&message.agent, record.kind) {
                (Some(agent), Some(kind)) => speaker(&record.author, kind, &clean(agent)),
                _ => clean(&record.author),
            };
            let meta = lines_inline(&[
                Some(time),
                tag_word(message).map(str::to_owned),
                record.stats.as_deref().map(clean),
            ]);
            format!(
                "{}  {}\n{}",
                paint.bold(&who),
                paint.dim(&meta),
                clean(record.text.trim_end())
            )
        }
    }
}

pub fn room_detail(paint: Paint, detail: &RoomDetail) -> String {
    let mut parts = vec![room(paint, &detail.room), String::new()];
    if detail.earlier {
        parts.push(paint.dim("Earlier messages are not shown; ask for more with --last N."));
        parts.push(String::new());
    }
    if detail.messages.is_empty() {
        parts.push("Nothing has been said yet.".to_owned());
    }
    parts.push(
        detail
            .messages
            .iter()
            .map(|m| message(paint, m))
            .collect::<Vec<_>>()
            .join("\n\n"),
    );
    lines(parts)
}

/// A room's transcript as a Markdown document.
pub fn room_markdown(room: &RoomView, messages: &[MessageView]) -> String {
    let record = &room.record;
    let mut text = format!("# {}\n\n", clean(&record.name));
    if !record.topic.is_empty() {
        text.push_str(&format!("{}\n\n", clean(&record.topic)));
    }
    text.push_str(&format!("Directory: `{}`\n\n", clean(&record.dir)));
    for member in &room.members {
        text.push_str(&format!("- {}", clean(&member.name)));
        if let Some(role) = &member.role_title {
            text.push_str(&format!(", {}", clean(role)));
        }
        text.push_str(&format!(": {}\n", clean(&member.agent)));
    }
    for message in messages {
        let record = &message.record;
        let time = record.ts.get(..16).unwrap_or(&record.ts).replace('T', " ");
        match record.role {
            MessageRole::Notice => {
                text.push_str(&format!("\n_{time}: {}_\n", clean(&record.text)));
            }
            MessageRole::Operator | MessageRole::Agent => {
                let who = match &message.agent {
                    Some(agent) => format!("{} ({})", clean(&record.author), clean(agent)),
                    None => clean(&record.author),
                };
                let what = tag_word(message).map_or_else(String::new, |word| format!(", {word}"));
                text.push_str(&format!(
                    "\n## {who}{what}\n\n{time}\n\n{}\n",
                    clean(record.text.trim_end())
                ));
            }
        }
    }
    text
}

pub fn models(paint: Paint, kinds: &[KindModels]) -> String {
    let blocks = kinds.iter().map(|kind| {
        let mut head = format!("{}  {}", paint.bold(kind.label), clean(&kind.agent));
        if !kind.installed {
            head.push_str(&format!("  {}", paint.status("not installed")));
        }
        let rows: Vec<Vec<String>> = kind
            .models
            .iter()
            .map(|model| {
                vec![
                    if model.is_default { "*" } else { "" }.to_owned(),
                    clean(&model.model),
                    clean(&model.title),
                    model.source.to_owned(),
                    model
                        .used_at
                        .as_deref()
                        .map_or_else(|| DASH.to_owned(), age),
                ]
            })
            .collect();
        if rows.is_empty() {
            let hint = if kind.can_discover {
                "No models known yet. Ask the CLI with: rainbow models discover"
            } else {
                "No models known yet. Add one with: rainbow models add"
            };
            format!("{head}\n{}", paint.dim(hint))
        } else {
            format!(
                "{head}\n{}",
                table(
                    paint,
                    &["", "MODEL", "SHOWN AS", "SOURCE", "LAST USED"],
                    &rows
                )
            )
        }
    });
    let mut text = blocks.collect::<Vec<_>>().join("\n\n");
    text.push_str(&format!(
        "\n\n{}",
        paint.dim("* runs when a request names no model. Change it with: rainbow models default KIND MODEL")
    ));
    text
}

pub fn discovery(paint: Paint, found: &DiscoverView) -> String {
    let rows: Vec<Vec<String>> = found
        .asked
        .iter()
        .map(|asked| {
            vec![
                asked.label.to_owned(),
                match asked.found {
                    Some(1) => "1 model".to_owned(),
                    Some(count) => format!("{count} models"),
                    None => DASH.to_owned(),
                },
                or_dash(asked.note.as_deref()),
            ]
        })
        .collect();
    table(paint, &["CLI", "LISTED", "NOTE"], &rows)
}

pub fn roles(paint: Paint, view: &RolesView) -> String {
    let rows: Vec<Vec<String>> = view
        .roles
        .iter()
        .map(|role| {
            vec![
                role.id.to_owned(),
                role.title.to_owned(),
                role.division.to_string(),
                role.focus.to_owned(),
            ]
        })
        .collect();
    let line_ups: Vec<Vec<String>> = view
        .modes
        .iter()
        .map(|mode| {
            vec![
                mode.mode.to_string(),
                match mode.roles.len() {
                    1 => "chair + 2 to 6".to_owned(),
                    seats => seats.to_string(),
                },
                mode.rounds.to_string(),
                match mode.roles {
                    [_] => "the chair picks the roles the motion needs".to_owned(),
                    roles => roles.join(", "),
                },
            ]
        })
        .collect();
    lines([
        table(paint, &["ROLE", "TITLE", "DIVISION", "LOOKS AT"], &rows),
        String::new(),
        table(paint, &["MODE", "SEATS", "ROUNDS", "ROLES"], &line_ups),
        String::new(),
        paint.dim(&format!(
            "A proposal carries with {:.0}% of the voting members. The chair drafts it and does not vote.",
            view.threshold * 100.0
        )),
    ])
}

pub fn council_plan(paint: Paint, plan: &CouncilPlan) -> String {
    let rows: Vec<Vec<String>> = plan
        .seats
        .iter()
        .enumerate()
        .map(|(seat, member)| {
            let mut agent = clean(&member.agent);
            if !member.installed {
                agent = format!("{agent}  {}", paint.status("not installed"));
            }
            vec![
                (seat + 1).to_string(),
                clean(&member.name),
                clean(&role_title(&member.role)),
                agent,
                clip(&member.brief, 50),
            ]
        })
        .collect();
    let mut parts = vec![
        clip(&plan.motion, 200),
        paint.dim(&lines_inline(&[
            Some(format!("room {}", clean(&plan.name))),
            Some(plan.dir.display().to_string()),
            Some(format!("{} mode", plan.auto)),
            Some(match plan.rounds {
                1 => "1 voting round".to_owned(),
                n => format!("{n} voting rounds"),
            }),
            Some(format!("{}% to carry", plan.threshold)),
            Some(format!("{} at a time", plan.parallelism)),
            plan.execute
                .then(|| "decision carried out and reviewed".to_owned()),
        ])),
        String::new(),
        table(paint, &["SEAT", "NAME", "ROLE", "AGENT", "BRIEF"], &rows),
    ];
    if plan.adaptive {
        parts.push(String::new());
        parts.push(
            paint.dim(
                "The chair picks 2 to 6 more roles for the motion when the council is called.",
            ),
        );
    }
    lines(parts)
}
