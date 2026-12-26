//! The `rainbow` binary from the outside: terminal commands, the MCP server and the
//! dashboard, against stand-ins for the five CLIs.
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const SCRIPTED: &str = include_str!("../../orch/tests/scripted-agent.sh");
const KINDS: [&str; 5] = ["claude", "codex", "agy", "grok", "opencode"];
const PATIENCE: Duration = Duration::from_secs(20);

struct Fixture(PathBuf);

impl Fixture {
    /// A machine of its own: an empty PATH, HOME and state directory, and a project.
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "rainbow-frontend-{}",
            rainbow_types::new_id().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        for dir in ["bin", "home", "project", "fake"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        Self(root)
    }

    /// The same with the given CLIs installed.
    fn with(kinds: &[&str]) -> Self {
        let fixture = Self::new();
        for kind in kinds {
            let path = fixture.0.join("bin").join(kind);
            fs::write(&path, SCRIPTED).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fixture
    }

    fn project(&self) -> PathBuf {
        self.0.join("project")
    }

    fn state(&self) -> PathBuf {
        self.0.join("state/rainbow")
    }

    fn fake(&self, name: &str) -> PathBuf {
        self.0.join("fake").join(name)
    }

    fn mark(&self, name: &str, text: &str) {
        fs::write(self.fake(name), text).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rainbow"));
        command
            .current_dir(self.project())
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.0.join("bin").display()),
            )
            .env("HOME", self.0.join("home"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("RAINBOW_FAKE_ROOT", self.0.join("fake"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    /// Run with `--json` and return the data of a command that succeeds.
    fn ok(&self, args: &[&str]) -> Value {
        let out = self.command().arg("--json").args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["ok"], true, "{args:?}");
        value["data"].clone()
    }

    /// Run with `--json` and return the exit code and the error of a command that fails.
    fn fails(&self, args: &[&str]) -> (i32, Value) {
        let out = self.command().arg("--json").args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?} succeeded: {out:?}");
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["ok"], false, "{args:?}");
        (out.status.code().unwrap(), value["error"].clone())
    }

    /// The model the nth run of a CLI was started with, and what it was asked.
    fn asked(&self, kind: &str, nth: u32) -> (String, String) {
        let model = fs::read_to_string(self.fake(&format!("model-{kind}-{nth}"))).unwrap();
        let prompt = fs::read_to_string(self.fake(&format!("prompt-{kind}-{nth}"))).unwrap();
        (model.trim().to_owned(), prompt)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Read until `done` holds for what was read, and say what was last read when it never does.
fn wait_for<T: std::fmt::Debug>(
    what: &str,
    mut read: impl FnMut() -> T,
    done: impl Fn(&T) -> bool,
) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let seen = read();
        if done(&seen) {
            return seen;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; last saw {seen:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_until(what: &str, ready: impl FnMut() -> bool) {
    wait_for(what, ready, |ready| *ready);
}

fn exit_of(mut child: Child) -> i32 {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code().unwrap_or(-1);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("the process did not exit");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn signal(child: &Child, name: &str) {
    let sent = Command::new("kill")
        .arg(format!("-{name}"))
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert!(sent.success());
}

#[test]
fn looking_around_works_before_anything_is_stored() {
    let fixture = Fixture::new();
    let version = fixture.run(&["--version"]);
    assert_eq!(
        (text(&version).as_str(), version.stderr.len()),
        ("rAInbow 0.3.0\n", 0)
    );
    assert_eq!(
        fixture.ok(&["version"]),
        json!({"name": "rAInbow", "version": "0.3.0"})
    );
    let help = text(&fixture.run(&["--help"]));
    for word in [
        "rainbow ask",
        "rainbow relay",
        "rainbow team run",
        "rainbow room create",
        "rainbow council run",
        "rainbow models",
        "rainbow run list",
        "rainbow web",
    ] {
        assert!(help.contains(word), "{word} is missing from the help");
    }
    assert_eq!(text(&fixture.run(&[])), help);

    assert_eq!(
        fixture.ok(&["print-mcp"])["mcpServers"]["rainbow"],
        json!({"command": "rainbow", "args": ["mcp"]})
    );
    let setups = text(&fixture.run(&["print-mcp", "--client", "all"]));
    for command in [
        "claude mcp add rainbow -- rainbow mcp",
        "codex mcp add rainbow -- rainbow mcp",
        "agy mcp add rainbow -- rainbow mcp",
        "grok mcp add rainbow -- rainbow mcp",
        "opencode mcp add rainbow -- rainbow mcp",
    ] {
        assert!(
            setups.contains(command),
            "{command} is missing from:\n{setups}"
        );
    }
    assert_eq!(
        fixture.ok(&["print-mcp", "--client", "codex"])[0]["kind"],
        "codex"
    );

    let doctor = fixture.ok(&["doctor"]);
    assert_eq!(doctor["state_exists"], false);
    assert_eq!(doctor["mcp_protocols"][0], "2026-07-28");
    assert_eq!(doctor["mcp_protocols"].as_array().unwrap().len(), 5);
    let agents = fixture.ok(&["list-ais"]);
    assert_eq!(agents.as_array().unwrap().len(), 5);
    assert!(
        agents
            .as_array()
            .unwrap()
            .iter()
            .all(|agent| agent["on_path"] == false)
    );
    assert_eq!(agents[1]["agent"], "Codex (ChatGPT, default model)");
    assert_eq!(agents[2]["agent"], "Antigravity (Gemini, default model)");

    assert_eq!(fixture.ok(&["run", "list"]), json!([]));
    assert_eq!(fixture.ok(&["room", "list"]), json!([]));
    assert_eq!(
        fixture.ok(&["models", "claude"])[0]["models"][0]["model"],
        "opus"
    );
    let roles = fixture.ok(&["council", "roles"]);
    assert_eq!(roles["roles"].as_array().unwrap().len(), 17);
    assert_eq!(
        roles["modes"][1],
        json!({"mode": "standard", "roles": ["chair", "architect", "engineer", "researcher", "critic"], "rounds": 2})
    );
    let plan = fixture.ok(&[
        "council",
        "check",
        "--mode",
        "express",
        "--agents",
        "claude,codex",
        "Adopt it?",
    ]);
    assert_eq!(plan["seats"].as_array().unwrap().len(), 3);
    assert_eq!(
        (
            &plan["seats"][0]["role"],
            &plan["seats"][1]["kind"],
            &plan["seats"][2]["kind"]
        ),
        (&json!("chair"), &json!("codex"), &json!("claude"))
    );
    assert_eq!(plan["seats"][0]["installed"], false);

    for (args, code) in [
        (&["nonsense"][..], "usage"),
        (&["ask", "gemini", "hi"], "unknown_kind"),
        (&["ask", "claude"], "missing_prompt"),
        (&["room", "say", "nowhere", "hi"], "not_found"),
        (&["run", "status", "nothing"], "not_found"),
        (&["models", "default", "claude", "bad model"], "bad_model"),
        (&["council", "run", "--mode", "huge", "x"], "usage"),
        (
            &["room", "invite", "r", "claude", "--role", "no such role!"],
            "not_found",
        ),
    ] {
        let (exit, error) = fixture.fails(args);
        assert_eq!(error["code"], code, "{args:?}");
        assert_eq!(
            exit,
            if matches!(code, "not_found") { 1 } else { 2 },
            "{args:?}"
        );
    }
    // Nothing above stored anything, and an agent that is not installed is not a reason to.
    assert_eq!(
        fixture.fails(&["ask", "claude", "hi"]).1["code"],
        "agent_missing"
    );
    assert_eq!(
        fixture.fails(&["council", "run", "Adopt it?"]).1["code"],
        "usage"
    );
    assert!(
        !fixture.state().exists(),
        "looking around created the state directory"
    );
}

#[test]
fn asking_and_relaying_pick_the_model_per_agent() {
    let fixture = Fixture::with(&KINDS);
    let first = fixture.ok(&["ask", "claude", "What is here?"]);
    assert_eq!(
        (&first["text"], &first["agent"]),
        (&json!("claude reply 1"), &json!("Claude (Opus 5.5)"))
    );
    let (model, prompt) = fixture.asked("claude", 1);
    assert!(
        model.is_empty() && prompt.ends_with("\n\nWhat is here?"),
        "{model:?} {prompt:?}"
    );
    // What the CLI said it ran is how it is named from then on.
    assert_eq!(fixture.ok(&["list-ais"])[0]["agent"], "Claude (Opus 5.5)");

    let chosen = fixture.ok(&["ask", "claude", "--model", "sonnet", "And now?"]);
    assert_eq!(chosen["model"], "sonnet");
    assert_eq!(fixture.asked("claude", 2).0, "sonnet");

    // A default applies to every request that names no model, until it is taken back.
    let set = fixture.ok(&["models", "default", "codex", "gpt-6.2-sol"]);
    assert_eq!(set["agent"], "Codex (ChatGPT, GPT-6.2 Sol)");
    fixture.ok(&["ask", "codex", "hi"]);
    assert_eq!(fixture.asked("codex", 1).0, "gpt-6.2-sol");
    fixture.ok(&["ask", "codex", "--model", "default", "hi"]);
    assert_eq!(fixture.asked("codex", 2).0, "");
    fixture.ok(&["models", "default", "codex", "default"]);
    fixture.ok(&["ask", "codex", "hi"]);
    assert_eq!(fixture.asked("codex", 3).0, "");
    fixture.ok(&[
        "models",
        "add",
        "codex",
        "o9-preview",
        "--label",
        "O9 Preview",
    ]);
    let listed = fixture.ok(&["models", "codex"]);
    let names: Vec<&str> = listed[0]["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["model"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"o9-preview") && names.contains(&"gpt-6.2-sol"),
        "{names:?}"
    );
    fixture.ok(&["models", "remove", "codex", "o9-preview"]);
    assert_eq!(
        fixture
            .fails(&["models", "remove", "codex", "o9-preview"])
            .1["code"],
        "not_found"
    );

    // In a relay each agent can run a model of its own.
    let relay = fixture.ok(&[
        "relay",
        "--agents",
        "claude=haiku,reviewer:codex=gpt-6.2-sol",
        "--rounds",
        "2",
        "--",
        "Tidy --json handling",
    ]);
    assert_eq!(
        (
            &relay["turns_run"],
            &relay["converged"],
            &relay["limit_hit"]
        ),
        (&json!(2), &json!(false), &json!(true))
    );
    assert_eq!(relay["turns"][1]["agent"], "reviewer");
    assert_eq!(fixture.asked("claude", 3).0, "haiku");
    let (model, prompt) = fixture.asked("codex", 4);
    assert_eq!(model, "gpt-6.2-sol");
    assert!(prompt.contains("Tidy --json handling"));
    let dry = fixture.ok(&[
        "relay",
        "--agents",
        "agy=gemini-4-pro,grok",
        "--dry-run",
        "goal",
    ]);
    assert_eq!(dry["bin"], "agy");
    let argv = dry["args"].as_array().unwrap();
    assert!(
        argv.windows(2)
            .any(|pair| pair[0] == "--model" && pair[1] == "gemini-4-pro"),
        "{argv:?}"
    );

    // What a person sees: who answered with which model, then the answer.
    let shown = fixture.run(&[
        "ask",
        "opencode",
        "--model",
        "anthropic/claude-opus-5-5",
        "hi",
    ]);
    assert_eq!(text(&shown), "opencode reply 1\n");
    assert!(
        String::from_utf8_lossy(&shown.stderr).contains("OpenCode (anthropic/claude-opus-5-5)")
    );

    fixture.mark("fail-grok", "");
    let (exit, error) = fixture.fails(&["ask", "grok", "hi"]);
    assert_eq!((exit, error["code"].as_str()), (1, Some("agent_failed")));
    assert_eq!(
        fixture.fails(&["ask", "claude", "--dir", "/", "hi"]).1["code"],
        "risky_dir"
    );
    let home = fixture.0.join("home");
    assert_eq!(
        fixture
            .fails(&["ask", "claude", "--dir", home.to_str().unwrap(), "hi"])
            .1["code"],
        "risky_dir"
    );
}

#[test]
fn a_room_keeps_its_members_and_one_transcript() {
    let fixture = Fixture::with(&KINDS);
    let room = fixture.ok(&[
        "room",
        "create",
        "design",
        "claude=opus",
        "reviewer:codex",
        "--topic",
        "The cache layer",
    ]);
    assert_eq!(room["members"][0]["agent"], "Claude (Opus)");
    assert_eq!(
        (&room["members"][1]["name"], &room["topic"]),
        (&json!("reviewer"), &json!("The cache layer"))
    );
    assert_eq!(
        fixture.fails(&["room", "create", "design", "claude"]).1["code"],
        "exists"
    );

    let said = fixture.ok(&["room", "say", "design", "What do we cache?"]);
    assert_eq!(said["replies"].as_array().unwrap().len(), 2);
    assert_eq!(fixture.asked("claude", 1).0, "opus");
    let (_, prompt) = fixture.asked("codex", 1);
    assert!(
        prompt.contains("The cache layer")
            && prompt.contains("What do we cache?")
            && prompt.contains("claude reply 1")
    );

    let invited = fixture.ok(&[
        "room",
        "invite",
        "design",
        "grok",
        "--role",
        "critic",
        "--brief",
        "Find what breaks",
    ]);
    assert_eq!(
        (
            &invited["members"][2]["name"],
            &invited["members"][2]["role_title"]
        ),
        (&json!("critic"), &json!("Critic"))
    );
    fixture.ok(&["room", "model", "design", "reviewer", "gpt-6.2-sol"]);
    fixture.ok(&["room", "role", "design", "reviewer", "fact_checker"]);
    fixture.ok(&["room", "brief", "design", "Claude", "Keep", "it", "small"]);
    let only = fixture.ok(&[
        "room",
        "say",
        "design",
        "--to",
        "reviewer,critic",
        "Objections?",
    ]);
    let authors: Vec<&str> = only["replies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["author"].as_str().unwrap())
        .collect();
    assert_eq!(authors, ["reviewer", "critic"]);
    assert_eq!(fixture.asked("codex", 2).0, "gpt-6.2-sol");
    assert!(fixture.asked("codex", 2).1.contains("Fact Checker"));
    assert!(fixture.asked("grok", 1).1.contains("Find what breaks"));

    let relayed = fixture.ok(&[
        "room",
        "say",
        "design",
        "--relay",
        "--rounds",
        "3",
        "Settle it",
    ]);
    assert_eq!(
        (
            &relayed["mode"],
            relayed["replies"].as_array().unwrap().len()
        ),
        (&json!("relay"), 3)
    );
    let shown = fixture.ok(&["room", "show", "design", "--last", "3"]);
    assert_eq!(
        (
            shown["messages"].as_array().unwrap().len(),
            &shown["earlier"]
        ),
        (3, &json!(true))
    );
    let page = text(&fixture.run(&["room", "show", "design"]));
    assert!(
        page.contains("reviewer · Codex (ChatGPT, GPT-6.2 Sol)") && page.contains("Fact Checker"),
        "{page}"
    );
    let markdown = text(&fixture.run(&["room", "export", "design"]));
    assert!(
        markdown.starts_with("# design\n") && markdown.contains("- critic, Critic: Grok"),
        "{markdown}"
    );

    fixture.ok(&["room", "dismiss", "design", "critic"]);
    fixture.ok(&["room", "topic", "design", "Something", "else"]);
    fixture.ok(&["room", "close", "design"]);
    assert_eq!(
        fixture.fails(&["room", "say", "design", "hello"]).1["code"],
        "room_closed"
    );
    assert_eq!(fixture.ok(&["room", "list"]), json!([]));
    let all = fixture.ok(&["room", "list", "--all"]);
    assert_eq!(
        (
            &all[0]["topic"],
            all[0]["members"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["left_at"].is_null())
                .count()
        ),
        (&json!("Something else"), 2)
    );
    fixture.ok(&["room", "reopen", "design"]);
    let runs = fixture.ok(&["run", "list", "--room", "design"]);
    assert_eq!(runs.as_array().unwrap().len(), 3);
    assert_eq!(
        fixture.ok(&["room", "delete", "design"]),
        json!({"room": "design", "deleted": true})
    );
    assert_eq!(
        fixture.fails(&["room", "show", "design"]).1["code"],
        "not_found"
    );
    // The runs of a deleted room stay on record.
    assert_eq!(
        fixture
            .ok(&["run", "list", "--kind", "room"])
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn a_council_states_positions_votes_and_decides() {
    let fixture = Fixture::with(&KINDS);
    fixture.mark("reject-grok", "1");
    let held = fixture.ok(&[
        "council",
        "run",
        "--mode",
        "express",
        "--agents",
        "claude,codex,grok",
        "--threshold",
        "1",
        "--rounds",
        "3",
        "--name",
        "cache",
        "Adopt a write-through cache",
    ]);
    let council = &held["council"];
    assert_eq!(
        (
            &council["chair"],
            &council["outcome"],
            council["rounds"].as_array().unwrap().len()
        ),
        (&json!("chair"), &json!("carried"), 2)
    );
    assert_eq!(
        council["rounds"][0],
        json!({"round": 1, "proposal": council["rounds"][0]["proposal"], "approve": ["engineer"], "reject": ["critic"], "abstain": [], "needed": 2, "carried": false})
    );
    assert_eq!(held["decision"]["tag"], "proposal");
    assert_eq!(held["room"], "cache");

    // The positions are given blind: nobody reads another member's before the proposal.
    let (_, position) = fixture.asked("grok", 1);
    assert!(
        position.contains("Critic")
            && position.contains("Adopt a write-through cache")
            && !position.contains("codex reply"),
        "{position}"
    );
    let (_, proposal) = fixture.asked("claude", 1);
    assert!(proposal.contains("codex reply 1") && proposal.contains("grok reply 1"));

    let room = fixture.ok(&["room", "show", "cache"]);
    let tags: Vec<&str> = room["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["tag"].as_str())
        .collect();
    // The votes of a round are cast side by side and land in either order.
    let mut first_vote = [tags[3], tags[4]];
    first_vote.sort_unstable();
    assert_eq!(
        (&tags[..3], first_vote, &tags[5..]),
        (
            &["position", "position", "proposal"][..],
            ["approve", "reject"],
            &["proposal", "approve", "approve"][..]
        )
    );
    assert_eq!(
        (
            &room["room"]["council"]["outcome"],
            &room["room"]["council"]["threshold"]
        ),
        (&json!("carried"), &json!(100))
    );
    let run = fixture.ok(&["run", "list", "--kind", "council"]);
    assert_eq!(
        (
            &run[0]["status"],
            &run[0]["room"],
            &run[0]["progress"]["total"]
        ),
        (&json!("succeeded"), &json!("cache"), &json!(8))
    );

    // A second motion in the same room; nobody approves, so the chair rules, and the work is reviewed.
    fixture.mark("reject-grok", "9");
    fixture.mark("reject-codex", "9");
    let ruled = fixture.ok(&[
        "room",
        "say",
        "cache",
        "--council",
        "--rounds",
        "1",
        "--execute",
        "Add metrics first",
    ]);
    assert_eq!(
        (
            &ruled["council"]["outcome"],
            &ruled["council"]["work"]["passed"]
        ),
        (&json!("ruled"), &json!(true))
    );
    assert_eq!(ruled["council"]["dissent"], json!(["engineer", "critic"]));
    assert_eq!(
        (
            &ruled["council"]["work"]["executor"],
            &ruled["council"]["work"]["reviewer"]
        ),
        (&json!("engineer"), &json!("critic"))
    );

    // Work that does not pass review fails the run, and the command says so by its exit code.
    fixture.mark("failreview-grok", "9");
    let failed = fixture
        .command()
        .args([
            "--json",
            "room",
            "say",
            "cache",
            "--council",
            "--execute",
            "Ship it",
        ])
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1));
    let failed: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(
        failed["data"]["council"]["work"],
        json!({"executor": "engineer", "reviewer": "critic", "attempts": 3, "passed": false})
    );

    // The same from a file: members with roles, models and briefs of their own.
    let file = fixture.project().join("council.toml");
    fs::write(
        &file,
        "schema = 1\ngoal = \"Pick a queue\"\nname = \"queue\"\nrounds = 1\n[consensus]\nthreshold = 0.5\n\
         [[member]]\nkind = \"agy\"\nrole = \"chair\"\n\
         [[member]]\nkind = \"opencode\"\nrole = \"analyst\"\nmodel = \"anthropic/claude-opus-5-5\"\n\
         [[member]]\nid = \"skeptic\"\nkind = \"claude\"\nrole = \"devils_advocate\"\nbrief = \"Argue for doing nothing\"\n",
    )
    .unwrap();
    let plan = fixture.ok(&["council", "check", "--file", "council.toml"]);
    assert_eq!(
        (
            &plan["threshold"],
            &plan["seats"][1]["agent"],
            &plan["seats"][2]["name"]
        ),
        (
            &json!(50),
            &json!("OpenCode (anthropic/claude-opus-5-5)"),
            &json!("skeptic")
        )
    );
    let filed = fixture.ok(&["council", "run", "--file", "council.toml"]);
    assert_eq!(
        (
            &filed["room"],
            &filed["council"]["chair"],
            &filed["council"]["outcome"]
        ),
        (&json!("queue"), &json!("chair"), &json!("carried"))
    );
    let written = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        written.replace("rounds = 1", "rounds = 1\ncheckpointing = true"),
    )
    .unwrap();
    let (exit, error) = fixture.fails(&["council", "check", "--file", "council.toml"]);
    assert_eq!((exit, error["code"].as_str()), (1, Some("bad_council")));
    assert!(
        error["message"].as_str().unwrap().contains("checkpointing"),
        "{error}"
    );

    let seen = text(&fixture.run(&["council", "check", "--mode", "grand", "Anything"]));
    assert!(
        seen.contains("Devil's Advocate") && seen.contains("5 voting rounds"),
        "{seen}"
    );
}

#[test]
fn runs_are_listed_followed_and_stopped() {
    let fixture = Fixture::with(&["claude", "codex"]);
    let team = fixture.project().join("team.toml");
    fs::write(
        &team,
        "schema = 1\ngoal = \"Ship\"\nhandoff = true\n[models]\ncodex = \"gpt-6.2-sol\"\n\
         [[task]]\nid = \"plan\"\nkind = \"claude\"\nprompt = \"Plan it\"\n\
         [[task]]\nid = \"build\"\nkind = \"codex\"\ndepends = [\"plan\"]\nprompt = \"Build it\"\n",
    )
    .unwrap();
    let plan = fixture.ok(&["team", "check", "team.toml"]);
    assert_eq!(
        plan["stages"][1][0]["agent"],
        "Codex (ChatGPT, GPT-6.2 Sol)"
    );
    let done = fixture.ok(&["team", "run", "team.toml"]);
    let run_id = done["run"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        (&done["run"]["status"], &done["tasks"][1]["model"]),
        (&json!("succeeded"), &json!("gpt-6.2-sol"))
    );
    // A dependent task is handed what the one before it returned.
    assert!(fixture.asked("codex", 1).1.contains("claude reply 1"));

    let short = &run_id[..8];
    assert_eq!(
        fixture.ok(&["run", "status", short])["run"]["id"],
        run_id.as_str()
    );
    let events = fixture.ok(&["run", "logs", short]);
    let kinds: Vec<&str> = events
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.iter().filter(|k| **k == "reply").count(), 2);
    assert_eq!(kinds.last(), Some(&"done"));
    assert_eq!(
        (&events[2]["kind"], &events[2]["payload"]["agent"]),
        (&json!("task_start"), &json!("plan"))
    );
    let log = text(&fixture.run(&["run", "logs", short]));
    assert!(
        log.contains("claude reply 1") && log.contains("Run succeeded"),
        "{log}"
    );
    assert_eq!(
        fixture.ok(&["run", "wait", short])["run"]["status"],
        "succeeded"
    );
    assert_eq!(fixture.ok(&["run", "cancel", short])["status"], "succeeded");
    assert_eq!(fixture.ok(&["run", "list", "--active"]), json!([]));
    assert_eq!(
        fixture
            .ok(&["run", "list", "--status", "succeeded", "--kind", "team"])
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // A run in another process is stopped by its ID, and reports that it was.
    fixture.mark("slow-claude", "");
    let asking = fixture
        .command()
        .args(["--json", "ask", "claude", "Take your time"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the agent to start", || {
        fixture.fake("started-claude").exists()
    });
    let active = fixture.ok(&["run", "list", "--active"]);
    assert_eq!(
        (&active[0]["kind"], &active[0]["progress"]["running"]),
        (&json!("ask"), &json!(1))
    );
    let stopping = fixture.ok(&["run", "cancel", active[0]["id"].as_str().unwrap()]);
    assert_eq!(stopping["cancel_requested"], true);
    let out = asking.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["error"]["code"],
        "cancelled"
    );
    assert_eq!(
        fixture
            .ok(&["run", "list", "--status", "cancelled"])
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Ctrl-C stops the agent, closes the run and leaves with the usual code.
    fs::remove_file(fixture.fake("started-claude")).unwrap();
    let asking = fixture
        .command()
        .args(["ask", "claude", "Again"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the agent to start", || {
        fixture.fake("started-claude").exists()
    });
    signal(&asking, "INT");
    assert_eq!(exit_of(asking), 130);
    assert_eq!(fixture.ok(&["run", "list", "--active"]), json!([]));
    assert_eq!(
        fixture
            .ok(&["run", "list", "--status", "cancelled"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

/// An MCP client: writes requests, and reads what comes back on a thread of its own.
struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
    held: Vec<Value>,
}

impl Mcp {
    fn start(fixture: &Fixture) -> Self {
        let mut child = fixture
            .command()
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (send, lines) = channel();
        thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if send
                    .send(
                        serde_json::from_str(&line)
                            .expect("the server wrote a line that is not JSON"),
                    )
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
            held: Vec::new(),
        }
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    /// The next message for which `wanted` holds; the others are kept for later.
    fn next(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        if let Some(at) = self.held.iter().position(&wanted) {
            return self.held.remove(at);
        }
        loop {
            let message = self
                .lines
                .recv_timeout(PATIENCE)
                .unwrap_or_else(|_| panic!("no {what}; held: {:?}", self.held));
            if wanted(&message) {
                return message;
            }
            self.held.push(message);
        }
    }

    fn answer(&mut self, id: impl Into<Value>) -> Value {
        let id = id.into();
        self.next(&format!("answer to {id}"), |message| {
            message["id"] == id && message.get("method").is_none()
        })
    }

    /// The next error that answers no request in particular.
    fn failure(&mut self) -> Value {
        self.next("an error", |message| {
            message["id"].is_null() && message.get("error").is_some()
        })
    }

    fn request(&mut self, id: u32, method: &str, params: Value) -> Value {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.answer(id)
    }

    fn call(&mut self, id: u32, tool: &str, args: Value) -> Value {
        let answer = self.request(id, "tools/call", json!({"name": tool, "arguments": args}));
        assert_eq!(answer["result"]["isError"], false, "{tool}: {answer}");
        serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// Close the input, as a client does when it is done, and wait for the server to leave.
    fn finish(mut self) -> i32 {
        drop(self.stdin.take());
        exit_of(self.child)
    }
}

#[test]
fn mcp_serves_every_tool_to_old_and_new_clients() {
    let fixture = Fixture::with(&KINDS);
    let cwd = fixture.project().display().to_string();
    let mut mcp = Mcp::start(&fixture);

    // A client of the handshake generations.
    let hello = mcp.request(1, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}));
    assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        hello["result"]["serverInfo"],
        json!({"name": "rainbow", "title": "rAInbow", "version": "0.3.0"})
    );
    assert!(
        hello["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("council_run")
    );
    mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    assert_eq!(
        mcp.request(2, "ping", json!({})),
        json!({"jsonrpc": "2.0", "id": 2, "result": {}})
    );
    let listed = mcp.request(3, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "ask_claude",
            "ask_codex",
            "ask_agy",
            "ask_grok",
            "ask_opencode",
            "rainbow_relay",
            "team_run",
            "team_check",
            "run_list",
            "run_status",
            "run_logs",
            "run_wait",
            "run_cancel",
            "list_ais",
            "doctor",
            "list_models",
            "discover_models",
            "set_default_model",
            "add_model",
            "remove_model",
            "council_run",
            "council_check",
            "council_roles",
            "room_create",
            "room_list",
            "room_show",
            "room_say",
            "room_invite",
            "room_dismiss",
            "room_set_member",
            "room_update",
            "room_delete",
        ]
    );
    assert_eq!(tools[1]["title"], "Ask Codex (ChatGPT, default model)");
    assert_eq!(tools[0]["inputSchema"]["required"], json!(["prompt"]));
    assert!(
        tools
            .iter()
            .all(|tool| tool["inputSchema"]["type"] == "object"
                && tool["annotations"]["readOnlyHint"].is_boolean())
    );

    // One agent, with the model chosen in the call; progress is reported on request.
    mcp.send(&json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
        "name": "ask_codex", "arguments": {"prompt": "hi", "model": "gpt-6.2-sol", "cwd": cwd}, "_meta": {"progressToken": "p"},
    }}));
    let asked = mcp.answer(4);
    assert_eq!(
        asked["result"]["structuredContent"]["text"],
        "codex reply 1"
    );
    assert_eq!(
        asked["result"]["structuredContent"]["agent"],
        "Codex (ChatGPT, GPT-6.2 Sol)"
    );
    let progress = mcp.next("progress", |message| {
        message["method"] == "notifications/progress"
    });
    assert_eq!(
        (
            &progress["params"]["progressToken"],
            &progress["params"]["message"]
        ),
        (
            &json!("p"),
            &json!("Codex (ChatGPT, GPT-6.2 Sol) is working")
        )
    );
    assert_eq!(fixture.asked("codex", 1).0, "gpt-6.2-sol");
    // The titles follow what is known about the models.
    mcp.call(
        5,
        "set_default_model",
        json!({"kind": "claude", "model": "sonnet"}),
    );
    let listed = mcp.request(6, "tools/list", json!({}));
    assert_eq!(listed["result"]["tools"][0]["title"], "Ask Claude (Sonnet)");
    // A model named for one request says nothing about what Codex runs when none is named.
    assert_eq!(
        listed["result"]["tools"][1]["title"],
        "Ask Codex (ChatGPT, default model)"
    );

    // Rooms and councils through the same tools.
    let room = mcp.call(7, "room_create", json!({"name": "lab", "agents": ["claude", {"kind": "grok", "name": "skeptic", "role": "critic"}], "cwd": cwd}));
    assert_eq!(
        (
            &room["members"][0]["agent"],
            &room["members"][1]["role_title"]
        ),
        (&json!("Claude (Sonnet)"), &json!("Critic"))
    );
    let said = mcp.call(8, "room_say", json!({"room": "lab", "text": "Thoughts?"}));
    assert_eq!(said["replies"].as_array().unwrap().len(), 2);
    assert_eq!(fixture.asked("claude", 1).0, "sonnet");
    mcp.call(
        9,
        "room_set_member",
        json!({"room": "lab", "member": "skeptic", "model": "grok-5", "brief": "Doubt everything"}),
    );
    let started = mcp.call(10, "council_run", json!({"motion": "Adopt it?", "mode": "express", "agents": ["claude", "codex"], "cwd": cwd, "wait": false}));
    assert_eq!(started["status"], "running");
    let waited = mcp.call(
        11,
        "run_wait",
        json!({"run_id": started["run_id"], "timeout": 20}),
    );
    assert_eq!(
        (&waited["run"]["status"], &waited["run"]["kind"]),
        (&json!("succeeded"), &json!("council"))
    );
    let rooms = mcp.call(12, "room_list", json!({}));
    assert_eq!(rooms.as_array().unwrap().len(), 2);
    assert_eq!(mcp.call(13, "council_roles", json!({}))["max_members"], 16);

    // A tool that fails says why in its result; a tool that does not exist is a protocol error.
    let refused = mcp.request(
        14,
        "tools/call",
        json!({"name": "room_say", "arguments": {"room": "nowhere", "text": "x"}}),
    );
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(
        refused["result"]["structuredContent"]["error"]["code"],
        "not_found"
    );
    assert_eq!(
        mcp.request(15, "tools/call", json!({"name": "ask_gemini"}))["error"]["code"],
        -32602
    );
    assert_eq!(
        mcp.request(16, "resources/list", json!({}))["error"]["code"],
        -32601
    );
    mcp.send(&json!("not a request"));
    assert_eq!(mcp.failure()["error"]["code"], -32600);
    let stdin = mcp.stdin.as_mut().unwrap();
    writeln!(stdin, "{{broken").unwrap();
    assert_eq!(mcp.failure()["error"]["code"], -32700);

    // Several messages in one array get their answers in one array.
    mcp.send(&json!([
        {"jsonrpc": "2.0", "id": 20, "method": "ping"},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 21, "method": "tools/call", "params": {"name": "list_ais", "arguments": {}}},
    ]));
    let batch = mcp.next("a batch", Value::is_array);
    assert_eq!(
        (
            batch.as_array().unwrap().len(),
            &batch[0]["id"],
            &batch[1]["id"]
        ),
        (2, &json!(20), &json!(21))
    );

    // A client of the stateless generation: every request says which revision it speaks.
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}});
    let found = mcp.request(
        30,
        "server/discover",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}),
    );
    assert_eq!(found["result"]["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(
        found["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "rainbow"
    );
    let listed = mcp.request(31, "tools/list", json!({"_meta": meta}));
    assert_eq!(
        (
            &listed["result"]["resultType"],
            listed["result"]["tools"].as_array().unwrap().len()
        ),
        (&json!("complete"), 32)
    );
    let called = mcp.request(
        32,
        "tools/call",
        json!({"name": "list_ais", "arguments": {}, "_meta": meta}),
    );
    assert_eq!(called["result"]["resultType"], "complete");
    assert_eq!(
        called["result"]["structuredContent"][0]["default_model"],
        "sonnet"
    );
    let newer = mcp.request(33, "tools/list", json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2027-01-01", "io.modelcontextprotocol/clientCapabilities": {}}}));
    assert_eq!(
        (
            &newer["error"]["code"],
            &newer["error"]["data"]["supported"]
        ),
        (&json!(-32022), &json!(["2026-07-28"]))
    );
    let bare = mcp.request(
        34,
        "tools/list",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}),
    );
    assert_eq!(bare["error"]["code"], -32602);

    // A cancelled call is stopped and never answered; the server carries on.
    fixture.mark("slow-agy", "");
    mcp.send(&json!({"jsonrpc": "2.0", "id": 40, "method": "tools/call", "params": {"name": "ask_agy", "arguments": {"prompt": "wait", "cwd": cwd}}}));
    wait_until("the agent to start", || {
        fixture.fake("started-agy").exists()
    });
    mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 40}}));
    let runs = loop {
        let runs = mcp.call(
            41,
            "run_list",
            json!({"kind": "ask", "status": "cancelled"}),
        );
        if !runs.as_array().unwrap().is_empty() {
            break runs;
        }
        thread::sleep(Duration::from_millis(30));
    };
    assert_eq!(runs[0]["goal"], "wait");
    assert_eq!(mcp.request(42, "ping", json!({}))["result"], json!({}));
    assert!(
        mcp.held.iter().all(|message| message["id"] != 40),
        "a cancelled call was answered"
    );

    // When the client goes away, what it started is stopped and the server leaves.
    fs::remove_file(fixture.fake("started-agy")).unwrap();
    mcp.send(&json!({"jsonrpc": "2.0", "id": 50, "method": "tools/call", "params": {"name": "ask_agy", "arguments": {"prompt": "wait more", "cwd": cwd, "wait": false}}}));
    assert_eq!(
        mcp.answer(50)["result"]["structuredContent"]["status"],
        "running"
    );
    wait_until("the agent to start", || {
        fixture.fake("started-agy").exists()
    });
    assert_eq!(mcp.finish(), 0);
    assert_eq!(fixture.ok(&["run", "list", "--active"]), json!([]));
    assert_eq!(
        fixture
            .ok(&["run", "list", "--kind", "ask", "--status", "cancelled"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

/// A dashboard started on a free port, and a way to send it requests.
struct Web {
    child: Option<Child>,
    port: u16,
    token: String,
}

impl Web {
    fn start(fixture: &Fixture, flags: &[&str]) -> Self {
        let mut child = fixture
            .command()
            .args(["web", "--port", "0"])
            .args(flags)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let (base, token) = address
            .trim()
            .split_once("/?token=")
            .unwrap_or_else(|| panic!("no address in {address:?}"));
        Self {
            child: Some(child),
            port: base.rsplit_once(':').unwrap().1.parse().unwrap(),
            token: token.to_owned(),
        }
    }

    fn raw(&self, request: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    fn call(&self, tool: &str, args: Value) -> (u16, Value) {
        let body = args.to_string();
        let answer = self.raw(&format!(
            "POST /api/call/{tool} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            self.port,
            self.token,
            body.len()
        ));
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (
            head[9..12].parse().unwrap(),
            serde_json::from_str(body).unwrap(),
        )
    }

    fn ok(&self, tool: &str, args: Value) -> Value {
        let (status, body) = self.call(tool, args);
        assert_eq!((status, &body["ok"]), (200, &json!(true)), "{tool}: {body}");
        body["data"].clone()
    }

    /// Ask the dashboard to stop the way Ctrl-C does and return its exit code.
    fn stop(mut self) -> i32 {
        let child = self.child.take().unwrap();
        signal(&child, "TERM");
        exit_of(child)
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn the_dashboard_looks_by_default_and_acts_only_when_allowed() {
    let fixture = Fixture::with(&["claude", "codex"]);
    fixture.ok(&[
        "room",
        "create",
        "design",
        "claude",
        "codex",
        "--topic",
        "The cache layer",
    ]);
    fixture.ok(&["room", "create", "wild", "claude", "--auto", "full"]);

    let web = Web::start(&fixture, &[]);
    let token_file = fixture.state().join("web.token");
    assert_eq!(fs::read_to_string(&token_file).unwrap(), web.token);
    assert_eq!(
        fs::metadata(&token_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let page = web.raw(&format!(
        "GET /?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        web.token, web.port
    ));
    assert!(
        page.starts_with("HTTP/1.1 200 OK\r\n")
            && page.contains("data-control=\"no\"")
            && page.contains("rAInbow")
    );
    assert!(
        web.raw(&format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            web.port
        ))
        .starts_with("HTTP/1.1 401 ")
    );

    // Looking is allowed; anything that changes or runs something is not.
    assert_eq!(web.ok("room_list", json!({})).as_array().unwrap().len(), 2);
    assert_eq!(
        web.ok("room_show", json!({"room": "design"}))["room"]["topic"],
        "The cache layer"
    );
    assert_eq!(web.ok("list_ais", json!({}))[1]["on_path"], true);
    assert_eq!(
        web.ok("council_roles", json!({}))["roles"][0]["id"],
        "chair"
    );
    for (tool, args) in [
        ("room_say", json!({"room": "design", "text": "hi"})),
        ("room_delete", json!({"room": "design"})),
        (
            "set_default_model",
            json!({"kind": "claude", "model": "sonnet"}),
        ),
        ("ask_claude", json!({"prompt": "hi"})),
        ("council_run", json!({"motion": "x"})),
        ("run_cancel", json!({"run_id": "x"})),
    ] {
        let (status, body) = web.call(tool, args);
        assert_eq!(
            (status, body["error"]["code"].as_str()),
            (403, Some("forbidden")),
            "{tool}"
        );
    }
    assert_eq!(web.call("no_such_tool", json!({})).0, 404);
    assert_eq!(
        fixture.ok(&["room", "show", "design"])["room"]["messages"],
        0
    );
    assert_eq!(web.stop(), 0);

    // With control the page speaks in rooms; what it starts runs on after the call returns.
    let web = Web::start(&fixture, &["--control"]);
    assert_eq!(
        web.token,
        fs::read_to_string(&token_file).unwrap(),
        "the token outlives a restart"
    );
    let started = web.ok(
        "room_say",
        json!({"room": "design", "text": "What do we cache?"}),
    );
    assert_eq!(started["status"], "running");
    let quiet = |name| {
        wait_for(
            "the room to answer",
            || fixture.ok(&["room", "show", name])["room"].clone(),
            |room| room["active_run"].is_null(),
        )
    };
    assert_eq!(quiet("design")["messages"], 3);
    let made = web.ok("room_create", json!({"name": "lab", "agents": [{"kind": "codex", "model": "gpt-6.2-sol", "role": "engineer"}], "cwd": fixture.project()}));
    assert_eq!(made["members"][0]["agent"], "Codex (ChatGPT, GPT-6.2 Sol)");
    assert_eq!(
        web.ok(
            "set_default_model",
            json!({"kind": "claude", "model": "sonnet"})
        )["agent"],
        "Claude (Sonnet)"
    );
    let council = web.ok(
        "council_run",
        json!({"motion": "Adopt it?", "mode": "express", "cwd": fixture.project()}),
    );
    let decided = wait_for(
        "the council to decide",
        || fixture.ok(&["run", "status", council["run_id"].as_str().unwrap()])["run"].clone(),
        |run| run["finished_at"].is_string(),
    );
    assert_eq!(decided["status"], "succeeded");
    // Agents whose permission checks are off stay out of reach until that is allowed too.
    for (tool, args) in [
        ("room_say", json!({"room": "wild", "text": "hi"})),
        (
            "room_create",
            json!({"name": "wilder", "agents": ["claude"], "auto": "full"}),
        ),
        ("ask_claude", json!({"prompt": "hi", "auto": "full"})),
    ] {
        let (status, body) = web.call(tool, args);
        assert_eq!(status, 403, "{tool}: {body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("--allow-full"),
            "{body}"
        );
    }

    // A run started from the page is stopped when the dashboard is.
    fixture.mark("slow-codex", "");
    web.ok("room_say", json!({"room": "lab", "text": "Take your time"}));
    wait_until("the agent to start", || {
        fixture.fake("started-codex").exists()
    });
    let old_token = web.token.clone();
    assert_eq!(web.stop(), 0);
    assert_eq!(fixture.ok(&["run", "list", "--active"]), json!([]));
    assert_eq!(
        fixture.ok(&["run", "list", "--room", "lab"])[0]["status"],
        "cancelled"
    );
    fs::remove_file(fixture.fake("slow-codex")).unwrap();

    // A new token shuts out every address handed out before.
    let web = Web::start(&fixture, &["--control", "--allow-full", "--new-token"]);
    assert_ne!(web.token, old_token);
    assert_eq!(web.token, fs::read_to_string(&token_file).unwrap());
    assert_eq!(
        web.ok("room_say", json!({"room": "wild", "text": "hi"}))["status"],
        "running"
    );
    assert_eq!(quiet("wild")["messages"], 2);
    assert_eq!(web.stop(), 0);

    for args in [
        &["web", "--allow-full"][..],
        &["web", "--port", "x"],
        &["web", "extra"],
        &["--json", "web"],
    ] {
        assert_eq!(fixture.run(args).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn agents_are_started_safe_unless_full_is_asked_for() {
    let fixture = Fixture::new();
    let dry = |args: &[&str]| -> Vec<String> {
        let mut all = vec!["relay", "--dry-run"];
        all.extend_from_slice(args);
        all.push("goal");
        let argv = fixture.ok(&all);
        argv["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap().to_owned())
            .collect()
    };
    let has = |argv: &[String], flag: &str| argv.iter().any(|arg| arg == flag);
    let safe = dry(&["--agents", "claude,codex"]);
    assert!(
        has(&safe, "acceptEdits") && !has(&safe, "--dangerously-skip-permissions"),
        "{safe:?}"
    );
    let full = dry(&["--agents", "claude,codex", "--auto", "full"]);
    assert!(has(&full, "--dangerously-skip-permissions"), "{full:?}");
    let codex = dry(&["--agents", "codex,claude"]);
    assert!(
        has(&codex, "workspace-write")
            && !has(&codex, "--dangerously-bypass-approvals-and-sandbox"),
        "{codex:?}"
    );
    let codex = dry(&["--agents", "codex,claude", "--auto", "full"]);
    assert!(
        has(&codex, "--dangerously-bypass-approvals-and-sandbox"),
        "{codex:?}"
    );
    assert!(Path::new(env!("CARGO_BIN_EXE_rainbow")).exists());
    assert!(
        !fixture.state().exists(),
        "a dry run created the state directory"
    );
}
