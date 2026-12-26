//! The tools rAInbow offers to MCP clients and to the dashboard: what each is called,
//! what it takes, and which operation it runs.
use rainbow_types::{
    ASK_TIMEOUT_SEC, COUNCIL_MAX_ROUNDS, COUNCIL_PARALLELISM, COUNCIL_ROUNDS, COUNCIL_THRESHOLD,
    Catalog, CouncilMode, DEFAULT_PARALLELISM, DEFAULT_TIMEOUT_SEC, Error, Kind, MAX_PARALLELISM,
    MIN_PARALLELISM, RELAY_AGREE_DEFAULT, RELAY_ROUNDS_MCP, ROOM_MAX_MEMBERS, ROOM_RELAY_ROUNDS,
    Result,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::app::{Call, Caller};
use crate::ops;

/// What a tool does to the world, in the terms MCP clients use to decide what to confirm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Looks, changes nothing.
    Reads,
    /// Changes rAInbow's own records and nothing else.
    Records { repeatable: bool, removes: bool },
    /// Starts agents, which edit files and reach services outside this machine.
    RunsAgents,
    /// Runs installed CLIs to ask them something; they may go online to answer.
    AsksClis,
}

pub struct Tool {
    pub name: String,
    pub title: String,
    pub description: String,
    pub input: Value,
    pub effect: Effect,
}

impl Tool {
    pub fn writes(&self) -> bool {
        self.effect != Effect::Reads
    }

    /// The tool as `tools/list` describes it.
    pub fn definition(&self) -> Value {
        let (read_only, destructive, idempotent, open_world) = match self.effect {
            Effect::Reads => (true, false, true, false),
            Effect::Records {
                repeatable,
                removes,
            } => (false, removes, repeatable, false),
            Effect::RunsAgents => (false, true, false, true),
            Effect::AsksClis => (false, false, true, true),
        };
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": self.input,
            "annotations": {
                "title": self.title,
                "readOnlyHint": read_only,
                "destructiveHint": destructive,
                "idempotentHint": idempotent,
                "openWorldHint": open_world,
            },
        })
    }
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn text(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

fn flag(description: &str) -> Value {
    json!({"type": "boolean", "description": description})
}

fn count(description: &str, default: impl Into<Value>) -> Value {
    json!({"type": "integer", "minimum": 0, "default": default.into(), "description": description})
}

fn cwd() -> Value {
    text(
        "Directory the agents work in. Defaults to the directory rAInbow was started in. \
         The file system root and the home directory are refused.",
    )
}

fn auto() -> Value {
    json!({
        "type": "string",
        "enum": ["safe", "full"],
        "default": "safe",
        "description": "safe: agents may edit files in the directory and ask before anything else. \
                        full: agents run without asking.",
    })
}

fn model() -> Value {
    text(
        "Model, as the CLI names it. Omit to use the default shown in the tool title; \
         \"default\" forces the CLI's own default.",
    )
}

fn agent_spec() -> Value {
    text(
        "[NAME:]KIND[=MODEL] with KIND one of claude, codex, agy, grok, opencode. \
         Examples: \"codex\", \"claude=opus\", \"reviewer:claude=sonnet\".",
    )
}

/// An agent to seat in a room: the short text form, or its parts with a role.
fn seat_spec() -> Value {
    json!({
        "anyOf": [
            agent_spec(),
            object(
                json!({
                    "kind": {"type": "string", "enum": kinds()},
                    "name": text("The member's name in the room. Defaults to its role, else its product name."),
                    "model": model(),
                    "role": role(),
                }),
                &["kind"],
            ),
        ],
    })
}

fn kinds() -> Vec<&'static str> {
    Kind::ALL.iter().map(|kind| kind.as_str()).collect()
}

fn role() -> Value {
    text(
        "The role the member speaks as, for example architect, critic or security_auditor. \
         council_roles lists the built-in ones; any other needs a brief that describes it.",
    )
}

fn threshold() -> Value {
    json!({
        "type": "number",
        "minimum": 0.5,
        "maximum": 1,
        "default": f64::from(COUNCIL_THRESHOLD) / 100.0,
        "description": "The share of the voting members that must approve a proposal.",
    })
}

fn council_parallelism() -> Value {
    json!({
        "type": "integer",
        "minimum": MIN_PARALLELISM,
        "maximum": MAX_PARALLELISM,
        "default": COUNCIL_PARALLELISM,
        "description": "How many members think at once while they cannot see each other.",
    })
}

fn execute() -> Value {
    flag(
        "Have the decision carried out in the working directory by one member and reviewed \
         by another. Without it the council only decides.",
    )
}

fn wait(default: bool) -> Value {
    json!({
        "type": "boolean",
        "default": default,
        "description": "true: return when the work is done. false: return the run_id at once \
                        and follow it with run_status, run_logs or run_wait.",
    })
}

fn run_id() -> Value {
    text("A run ID, or its first four or more characters.")
}

fn room() -> Value {
    text("The room's name or ID.")
}

fn kind() -> Value {
    json!({"type": "string", "enum": Kind::ALL})
}

fn tool(name: &str, title: &str, description: &str, input: Value, effect: Effect) -> Tool {
    Tool {
        name: name.to_owned(),
        title: title.to_owned(),
        description: description.to_owned(),
        input,
        effect,
    }
}

const RECORD: Effect = Effect::Records {
    repeatable: false,
    removes: false,
};
const SET: Effect = Effect::Records {
    repeatable: true,
    removes: false,
};

/// Every tool, in a fixed order. Titles name the model each agent runs by default,
/// which is why the catalog is needed.
pub fn all(catalog: &Catalog) -> Vec<Tool> {
    let mut tools = Vec::new();
    for &kind in Kind::ALL {
        let agent = catalog.default_title(kind);
        tools.push(tool(
            &format!("ask_{kind}"),
            &format!("Ask {agent}"),
            &format!(
                "Ask {agent} one question in a working directory and return its answer. \
                 Set `continue` to go on with the last conversation in that directory."
            ),
            object(
                json!({
                    "prompt": text("What to ask or tell the agent."),
                    "cwd": cwd(),
                    "model": model(),
                    "continue": flag("Continue the latest conversation this CLI had in the directory."),
                    "session": text("Continue this session instead. Only sessions rAInbow started in the directory are accepted."),
                    "auto": auto(),
                    "timeout": count("Seconds before the agent is stopped.", ASK_TIMEOUT_SEC),
                    "pass": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Extra flags for the CLI. Only the documented allowlist is accepted.",
                    },
                    "wait": wait(true),
                }),
                &["prompt"],
            ),
            Effect::RunsAgents,
        ));
    }
    tools.push(tool(
        "rainbow_relay",
        "Relay between agents",
        "Give a goal to two or more agents who take turns on it, each reading the other's last \
         reply, until they sign off or the turn limit is reached. Returns the transcript.",
        object(
            json!({
                "goal": text("What the agents should achieve together."),
                "agents": {
                    "type": "array",
                    "minItems": 2,
                    "items": agent_spec(),
                    "default": ["claude", "codex"],
                    "description": "Who takes part, in speaking order.",
                },
                "models": {
                    "type": "object",
                    "propertyNames": {"enum": Kind::ALL},
                    "additionalProperties": {"type": "string"},
                    "description": "A model per kind, for agents that name none.",
                },
                "pass": {
                    "type": "object",
                    "propertyNames": {"enum": Kind::ALL},
                    "additionalProperties": {"type": "array", "items": {"type": "string"}},
                    "description": "Extra allowlisted flags per kind.",
                },
                "mode": {
                    "type": "string",
                    "enum": ["pair", "force", "review"],
                    "default": "pair",
                    "description": "pair: work on it together. force: argue it out. review: the first builds, the others review.",
                },
                "rounds": count("Turns in total before the relay stops.", RELAY_ROUNDS_MCP),
                "agree": count("Sign-offs in a row that end the relay.", RELAY_AGREE_DEFAULT),
                "cwd": cwd(),
                "auto": auto(),
                "timeout": count("Seconds each turn may take.", DEFAULT_TIMEOUT_SEC),
                "wait": wait(true),
            }),
            &["goal"],
        ),
        Effect::RunsAgents,
    ));

    let team_source = json!({
        "path": text("A team file on this machine."),
        "toml": text("The text of a team file."),
        "cwd": text("Working directory when the team file names none."),
        "parallelism": {
            "type": "integer",
            "minimum": MIN_PARALLELISM,
            "maximum": MAX_PARALLELISM,
            "default": DEFAULT_PARALLELISM,
            "description": "Tasks that run side by side. Overrides the team file.",
        },
    });
    let mut run_source = team_source.clone();
    run_source["wait"] = wait(false);
    let mut team_run = tool(
        "team_run",
        "Run a team file",
        "Run the tasks of a team file: a goal and a graph of tasks, each for one agent, where a \
         task starts once the tasks it depends on have succeeded. Returns the run_id at once \
         unless `wait` is true.",
        object(run_source, &[]),
        Effect::RunsAgents,
    );
    let mut team_check = tool(
        "team_check",
        "Check a team file",
        "Validate a team file and return its plan: the stages, and for each task the agent with \
         its model and whether that CLI is installed. Nothing is run.",
        object(team_source, &[]),
        Effect::Reads,
    );
    for tool in [&mut team_run, &mut team_check] {
        tool.input["oneOf"] = json!([{"required": ["path"]}, {"required": ["toml"]}]);
    }
    tools.push(team_run);
    tools.push(team_check);

    tools.push(tool(
        "run_list",
        "List runs",
        "List runs, newest first: asks, relays, teams, room exchanges and councils.",
        object(
            json!({
                "active": flag("Only runs that are queued or running."),
                "kind": {"type": "string", "enum": ["ask", "relay", "team", "room"]},
                "status": {
                    "type": "string",
                    "enum": ["queued", "running", "succeeded", "failed", "cancelled", "timed_out"],
                },
                "room": text("Only the runs of this room, by name or ID."),
                "limit": {"type": "integer", "minimum": 1, "maximum": 500, "default": 30},
            }),
            &[],
        ),
        Effect::Reads,
    ));
    tools.push(tool(
        "run_status",
        "Show a run",
        "Return a run with its tasks: who ran, with which model, how each ended and what it replied.",
        object(json!({"run_id": run_id()}), &["run_id"]),
        Effect::Reads,
    ));
    tools.push(tool(
        "run_logs",
        "Read a run's events",
        "Return the events of a run in order. Pass the ID of the last event you saw as `after` \
         to read on.",
        object(
            json!({
                "run_id": run_id(),
                "after": count("Only events after this event ID.", 0),
                "limit": {"type": "integer", "minimum": 1, "maximum": 2000, "default": 500},
            }),
            &["run_id"],
        ),
        Effect::Reads,
    ));
    tools.push(tool(
        "run_wait",
        "Wait for a run",
        "Wait until a run ends or the timeout passes, then return it as run_status does. \
         Check `run.status` to see which of the two happened.",
        object(
            json!({
                "run_id": run_id(),
                "timeout": count("Seconds to wait at most.", 300),
            }),
            &["run_id"],
        ),
        Effect::Reads,
    ));
    tools.push(tool(
        "run_cancel",
        "Stop a run",
        "Ask a running run to stop. Its agents are stopped and the run ends as cancelled; \
         replies given so far are kept.",
        object(json!({"run_id": run_id()}), &["run_id"]),
        SET,
    ));

    tools.push(tool(
        "list_ais",
        "List agents",
        "List the five supported CLIs: whether each is installed and which model it runs when \
         a request names none.",
        object(json!({}), &[]),
        Effect::Reads,
    ));
    tools.push(tool(
        "doctor",
        "Check the installation",
        "Report the rAInbow version, the installed CLIs, where the state is kept and which \
         client started this server.",
        object(json!({}), &[]),
        Effect::Reads,
    ));

    tools.push(tool(
        "list_models",
        "List models",
        "List the models known for each CLI and the default chosen for it. The list holds what \
         the CLI reported, what was added by hand and what was used before; any other model \
         name the CLI accepts can still be passed.",
        object(json!({"kind": kind()}), &[]),
        Effect::Reads,
    ));
    tools.push(tool(
        "discover_models",
        "Ask the CLIs for their models",
        "Run each installed CLI's own model listing and remember the result. Claude Code has no \
         such command; its documented aliases are always listed.",
        object(json!({"kind": kind()}), &[]),
        Effect::AsksClis,
    ));
    tools.push(tool(
        "set_default_model",
        "Choose a default model",
        "Choose the model a CLI runs whenever a request names none. Applies to asks, relays, \
         team tasks and room members alike.",
        object(
            json!({
                "kind": kind(),
                "model": {
                    "type": ["string", "null"],
                    "description": "The model, or null or \"default\" to leave the choice to the CLI again.",
                },
            }),
            &["kind"],
        ),
        SET,
    ));
    tools.push(tool(
        "add_model",
        "Add a model to the list",
        "Add a model name to the ones known for a CLI, for a model that discovery does not \
         list. Any name the CLI accepts can be used without adding it; the list only helps \
         choosing.",
        object(
            json!({
                "kind": kind(),
                "model": text("The model name as the CLI takes it."),
                "label": text("A readable name to show instead."),
            }),
            &["kind", "model"],
        ),
        SET,
    ));
    tools.push(tool(
        "remove_model",
        "Remove a model from the list",
        "Remove a model name from the ones known for a CLI. If it was the default, the CLI \
         goes back to its own default.",
        object(
            json!({"kind": kind(), "model": text("The model name to forget.")}),
            &["kind", "model"],
        ),
        Effect::Records {
            repeatable: false,
            removes: true,
        },
    ));

    let modes: Vec<&str> = CouncilMode::ALL.iter().map(|mode| mode.as_str()).collect();
    let council_args = json!({
        "motion": text("What the council is asked to decide. Without it, the goal of the council file."),
        "mode": {
            "type": "string",
            "enum": modes,
            "default": "standard",
            "description": "The line-up when no roles are named: express (3 members, 1 voting round), standard (5, 2), advanced (7, 3), expert (10, 4), grand (14, 5), or adaptive, where the chair picks 2 to 6 roles for the motion.",
        },
        "agents": {
            "type": "array",
            "maxItems": ROOM_MAX_MEMBERS,
            "items": text(
                "KIND[=MODEL] to lend an agent to the line-up, or ROLE:KIND[=MODEL] to seat it in a role, \
                 for example \"chair:claude=opus\", \"critic:grok\". Give every agent a role or none.",
            ),
            "description": "The agents of the council. Without roles they fill the seats of the mode in turn, so one CLI can hold several roles. Empty: every installed CLI.",
        },
        "name": text("A name for the room the council sits in. One is made up without it."),
        "rounds": {
            "type": "integer",
            "minimum": 1,
            "maximum": COUNCIL_MAX_ROUNDS,
            "description": "Voting rounds before the chair decides. Defaults to the mode's.",
        },
        "threshold": threshold(),
        "parallelism": council_parallelism(),
        "execute": execute(),
        "toml": text("A council file as text: schema = 1, goal, mode, agents or [[member]] entries with kind, role, model and brief, [consensus] threshold, rounds, execute."),
        "path": text("Path of a council file, instead of `toml`."),
        "cwd": cwd(),
        "auto": auto(),
        "timeout": count("Seconds each member may take per turn.", DEFAULT_TIMEOUT_SEC),
    });
    let mut run_args = council_args.clone();
    run_args["wait"] = wait(true);
    tools.push(tool(
        "council_run",
        "Call a council",
        "Put a motion to a council of agents that each speak for a role (chair, architect, \
         engineer, critic, security auditor and others). The members first state their \
         positions without reading each other, the chair turns them into a proposal, and the \
         others vote on it. A proposal that does not get the votes is revised and voted on \
         again; when the rounds run out the chair decides. Returns the decision, the votes of \
         each round and who dissented. The council sits in a new room, where it can be given \
         further motions with room_say in council mode.",
        object(run_args, &[]),
        Effect::RunsAgents,
    ));
    tools.push(tool(
        "council_check",
        "Check a council",
        "Work out who would sit on a council, in which role and on which model, and by which \
         rules it would decide, without calling it.",
        object(council_args, &[]),
        Effect::Reads,
    ));
    tools.push(tool(
        "council_roles",
        "List council roles",
        "List the roles a room member can speak as, with what each looks at, and the stock \
         councils made of them.",
        object(json!({}), &[]),
        Effect::Reads,
    ));

    tools.push(tool(
        "room_create",
        "Create a room",
        &format!(
            "Create a room: a standing group of up to {ROOM_MAX_MEMBERS} agents in one working \
             directory who share a transcript. Each member keeps its own model and its own \
             conversation with its CLI between messages."
        ),
        object(
            json!({
                "name": text("A short unique name: letters, digits, dash, underscore, dot."),
                "agents": {
                    "type": "array",
                    "maxItems": ROOM_MAX_MEMBERS,
                    "items": seat_spec(),
                    "description": "The first members, in seat order. More can be invited later.",
                },
                "topic": text("What the room is for. Every member is told when it joins."),
                "cwd": cwd(),
                "auto": auto(),
                "timeout": count("Seconds each member may take per turn.", DEFAULT_TIMEOUT_SEC),
            }),
            &["name"],
        ),
        RECORD,
    ));
    tools.push(tool(
        "room_list",
        "List rooms",
        "List the rooms with their members, each member's model and what it is doing now.",
        object(json!({"all": flag("Include closed rooms.")}), &[]),
        Effect::Reads,
    ));
    tools.push(tool(
        "room_show",
        "Show a room",
        "Return a room with its members and its transcript. Without `after`, the newest messages.",
        object(
            json!({
                "room": room(),
                "after": count("Only messages after this message ID.", 0),
                "limit": {"type": "integer", "minimum": 1, "maximum": 5000, "default": 100},
            }),
            &["room"],
        ),
        Effect::Reads,
    ));
    tools.push(tool(
        "room_say",
        "Say something in a room",
        "Post a message to a room as the operator and let its members answer. Each addressed \
         member replies in seat order and reads what was said before its turn. In relay mode \
         the addressed members go back and forth until they sign off. In council mode the \
         message is a motion: the members state positions, the chair drafts a proposal and \
         the others vote on it, as council_run describes.",
        object(
            json!({
                "room": room(),
                "text": text("The message. @name addresses a member."),
                "to": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Members to address. Empty: those mentioned with @name, else everyone. \"all\" addresses everyone.",
                },
                "mode": {
                    "type": "string",
                    "enum": ["round", "relay", "council"],
                    "default": "round",
                    "description": "round: one reply from each addressed member. relay: they take turns until they sign off. council: they decide the message as a motion, by vote.",
                },
                "rounds": count(
                    &format!(
                        "Relay: turns in total before it stops (default {ROOM_RELAY_ROUNDS}). \
                         Council: voting rounds before the chair decides (default {COUNCIL_ROUNDS}, at most {COUNCIL_MAX_ROUNDS})."
                    ),
                    0,
                ),
                "agree": count("Relay only: sign-offs in a row that end it.", RELAY_AGREE_DEFAULT),
                "threshold": threshold(),
                "parallelism": council_parallelism(),
                "execute": execute(),
                "wait": wait(true),
            }),
            &["room", "text"],
        ),
        Effect::RunsAgents,
    ));
    tools.push(tool(
        "room_invite",
        "Invite an agent to a room",
        "Seat one more agent in a room. On its first turn it reads what was said before it came.",
        object(
            json!({
                "room": room(),
                "agent": agent_spec(),
                "role": role(),
                "brief": text("What this member is here for, for example \"review only, change nothing\"."),
            }),
            &["room", "agent"],
        ),
        RECORD,
    ));
    tools.push(tool(
        "room_dismiss",
        "Dismiss a room member",
        "Take a member's seat away. What it said stays in the transcript.",
        object(
            json!({"room": room(), "member": text("The member's name in the room.")}),
            &["room", "member"],
        ),
        SET,
    ));
    tools.push(tool(
        "room_set_member",
        "Change a room member",
        "Change the model a member runs from its next turn on, its role or its brief.",
        object(
            json!({
                "room": room(),
                "member": text("The member's name in the room."),
                "model": text("A model name, or \"default\" to follow the default for its CLI."),
                "role": text("The role the member speaks as from now on, or \"none\" to take it away. council_roles lists the built-in ones."),
                "brief": text("The member's new brief. Empty removes it."),
            }),
            &["room", "member"],
        ),
        SET,
    ));
    tools.push(tool(
        "room_update",
        "Change a room",
        "Change a room's topic, or close or reopen it. A closed room keeps its transcript and \
         takes no messages.",
        object(
            json!({
                "room": room(),
                "topic": text("The new topic. Empty removes it."),
                "closed": flag("true closes the room, false opens it again."),
            }),
            &["room"],
        ),
        SET,
    ));
    tools.push(tool(
        "room_delete",
        "Delete a room",
        "Delete a room with its members and its transcript. Its runs stay in the run list.",
        object(json!({"room": room()}), &["room"]),
        Effect::Records {
            repeatable: false,
            removes: true,
        },
    ));
    tools
}

fn decode<T: DeserializeOwned>(args: Value) -> Result<T> {
    serde_json::from_value(args).map_err(|e| Error::Usage(format!("Invalid arguments: {e}")))
}

fn encode(value: impl Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(|e| Error::Io(format!("Could not encode the result: {e}")))
}

fn no_arguments(args: &Value) -> Result<()> {
    if args.as_object().is_some_and(|map| map.is_empty()) {
        Ok(())
    } else {
        Err(Error::Usage("This tool takes no arguments".into()))
    }
}

/// Whether `name` is a tool. Lets a front end tell an unknown tool from a failed call.
pub fn exists(name: &str) -> bool {
    all(&Catalog::default())
        .iter()
        .any(|tool| tool.name == name)
}

/// Run a tool for an MCP client or the dashboard.
pub fn call(call: &Call, name: &str, args: Value) -> Result<Value> {
    if let Caller::Web { control: false, .. } = call.caller
        && all(&Catalog::default())
            .iter()
            .any(|tool| tool.name == name && tool.writes())
    {
        return Err(Error::Forbidden(
            "The dashboard is read-only. Start it with `rainbow web --control` to act from the browser."
                .into(),
        ));
    }
    if let Some(kind) = name
        .strip_prefix("ask_")
        .and_then(|kind| Kind::ALL.iter().copied().find(|k| k.as_str() == kind))
    {
        return encode(ops::ask(call, kind, decode(args)?)?);
    }
    match name {
        "rainbow_relay" => encode(ops::relay(call, decode(args)?)?),
        "team_run" => encode(ops::team_run(call, decode(args)?)?),
        "team_check" => encode(ops::team_check(call, decode(args)?)?),
        "run_list" => encode(ops::run_list(call, decode(args)?)?),
        "run_status" => encode(ops::run_status(call, decode(args)?)?),
        "run_logs" => encode(ops::run_logs(call, decode(args)?)?),
        "run_wait" => encode(ops::run_wait(call, decode(args)?)?),
        "run_cancel" => encode(ops::run_cancel(call, decode(args)?)?),
        "list_ais" => no_arguments(&args).and_then(|()| encode(ops::list_ais(call)?)),
        "doctor" => no_arguments(&args).and_then(|()| encode(ops::doctor(call)?)),
        "list_models" => encode(ops::models(call, decode(args)?)?),
        "discover_models" => encode(ops::discover_models(call, decode(args)?)?),
        "set_default_model" => encode(ops::set_default_model(call, decode(args)?)?),
        "add_model" => encode(ops::add_model(call, decode(args)?)?),
        "remove_model" => encode(ops::remove_model(call, decode(args)?)?),
        "council_run" => encode(ops::council_run(call, decode(args)?)?),
        "council_check" => encode(ops::council_check(call, decode(args)?)?),
        "council_roles" => {
            no_arguments(&args)?;
            encode(ops::council_roles())
        }
        "room_create" => encode(ops::room_create(call, decode(args)?)?),
        "room_list" => encode(ops::room_list(call, decode(args)?)?),
        "room_show" => encode(ops::room_show(call, decode(args)?)?),
        "room_say" => encode(ops::room_say(call, decode(args)?)?),
        "room_invite" => encode(ops::room_invite(call, decode(args)?)?),
        "room_dismiss" => encode(ops::room_dismiss(call, decode(args)?)?),
        "room_set_member" => encode(ops::room_set_member(call, decode(args)?)?),
        "room_update" => encode(ops::room_update(call, decode(args)?)?),
        "room_delete" => encode(ops::room_delete(call, decode(args)?)?),
        _ => Err(Error::not_found(format!("Tool {name}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;

    #[test]
    fn every_listed_tool_is_wired_and_described() {
        let app = App::at(std::env::temp_dir().join("rainbow-test-without-state"));
        let tools = all(&Catalog::default());
        let mut names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names.len(), 32);
        for tool in &tools {
            assert!(exists(&tool.name));
            assert!(tool.description.len() > 30 && !tool.title.is_empty());
            assert_eq!(tool.input["type"], "object");
            assert_eq!(tool.input["additionalProperties"], false);
            // A read-only dashboard refuses exactly the tools that are not read-only.
            let viewer = Call::new(
                &app,
                Caller::Web {
                    control: false,
                    allow_full: false,
                },
            );
            let refused = matches!(
                call(&viewer, &tool.name, json!({"no_such_argument": 1})),
                Err(Error::Forbidden(_))
            );
            assert_eq!(refused, tool.writes(), "{}", tool.name);
            // A known tool never answers "no such tool", whatever its arguments.
            let mcp = Call::new(&app, Caller::Mcp);
            let result = call(&mcp, &tool.name, json!({"no_such_argument": 1}));
            assert!(
                matches!(&result, Err(Error::Usage(message)) if !message.is_empty()),
                "{}: {result:?}",
                tool.name
            );
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), tools.len(), "tool names are unique");
        assert!(!exists("ask_gemini") && !exists("ask_"));
    }

    #[test]
    fn titles_name_the_model_each_agent_runs() {
        let tools = all(&Catalog::default());
        assert_eq!(tools[0].title, "Ask Claude (default model)");
        assert_eq!(tools[1].title, "Ask Codex (ChatGPT, default model)");
        assert_eq!(tools[2].title, "Ask Antigravity (Gemini, default model)");
        assert_eq!(tools[4].title, "Ask OpenCode (default model)");
        let definition = tools[0].definition();
        assert_eq!(definition["annotations"]["readOnlyHint"], false);
        assert_eq!(definition["annotations"]["openWorldHint"], true);
        let listing = tools
            .iter()
            .find(|t| t.name == "run_list")
            .unwrap()
            .definition();
        assert_eq!(listing["annotations"]["readOnlyHint"], true);
    }
}
