use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rainbow_orch::{
    AskIn, CouncilIn, CouncilRules, RelayIn, Resume, RoomNew, SayIn, Seat, TeamIn, ask, council,
    council_plan, relay, relay_preview, room_create, room_dismiss, room_invite, room_set_role, say,
    team, team_plan, team_prepare,
};
use rainbow_store::{RunFilter, Store};
use rainbow_types::{
    AgentSpec, Auto, CancelFlag, CouncilMode, Decided, Error, Kind, MessageRole, RelayMode,
    RunKind, RunStatus, SayMode, Tag, TaskStatus, new_id, parse_council, parse_team, state_dir,
};

/// Answers in the format of whichever CLI it is installed as. See the script.
const SCRIPTED: &str = include_str!("scripted-agent.sh");
const ADAPTER: &str = include_str!("../../agents/tests/fake-agent.sh");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("rainbow-orch-test-{}", new_id().unwrap()));
        fs::create_dir(&path).unwrap();
        let fixture = Self(path.canonicalize().unwrap());
        for path in ["bin", "home", "state", "project", "tmp", "fake"] {
            fs::create_dir(fixture.0.join(path)).unwrap();
        }
        symlink("/", fixture.0.join("root-link")).unwrap();
        symlink(fixture.0.join("home"), fixture.0.join("home-link")).unwrap();
        fixture
    }

    fn agent(&self, name: &str, code: &str) -> &Self {
        let path = self.0.join("bin").join(name);
        fs::write(&path, code).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        self
    }

    fn scripted(&self, kinds: &[Kind]) -> &Self {
        for kind in kinds {
            self.agent(kind.bin(), SCRIPTED);
        }
        self
    }

    /// Run one case of `isolated` in a child process with its own PATH, HOME and state.
    fn run(&self, case: &str) {
        let mut path = vec![self.0.join("bin")];
        if case == "worktree" {
            path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        }
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "isolated", "--nocapture"])
            .current_dir(self.0.join("project"))
            .env_clear()
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("HOME", self.0.join("home"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("TMPDIR", self.0.join("tmp"))
            .env("RAINBOW_ORCH_CASE", case)
            .env("RAINBOW_FAKE_CASE", case)
            .env("RAINBOW_FAKE_ROOT", self.0.join("fake"))
            .env("RAINBOW_FAKE_ARGV", self.0.join("argv.json"))
            .env("RAINBOW_FAKE_CHILD", self.0.join("child.pid"))
            .env("RAINBOW_FAKE_CWD", self.0.join("project"))
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "case {case}:\n{}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ask_records_the_run_the_session_and_the_model() {
    Fixture::new()
        .scripted(&[Kind::Claude, Kind::Codex])
        .run("ask");
}

#[test]
fn relay_alternates_until_consecutive_sign_offs() {
    let fixture = Fixture::new();
    fixture.agent(
        "codex",
        r#"#!/bin/sh
set -eu
n=0
if [ -f turn ]; then read -r n < turn; fi
n=$((n+1))
printf '%s\n' "$n" > turn
session=''
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) last=$2; shift ;;
        resume) session=$2; shift ;;
    esac
    shift
done
case "$n:$session" in
    1:) id=thr_left; text='ok <<RAINBOW_DONE>>' ;;
    2:) id=thr_right; text='<<RAINBOW_DONE>> is not emitted' ;;
    3:thr_left) id=$session; text='ok <<RAINBOW_DONE>>.' ;;
    4:thr_right) id=$session; text='ok **<<RAINBOW_DONE>>**' ;;
    *) exit 2 ;;
esac
(umask 077; printf '%s\n' "$text" > "$last")
printf '{"type":"thread.started","thread_id":"%s"}\n' "$id"
printf '{"type":"item.completed","item":{"type":"agent_message","text":"%s"}}\n' "$text"
"#,
    );
    fixture.run("relay");
}

#[test]
fn nothing_is_stored_or_started_for_a_request_that_cannot_run() {
    Fixture::new().agent("codex", ADAPTER).run("validation");
}

#[test]
fn a_failed_task_keeps_its_reply_and_skips_its_dependents() {
    Fixture::new()
        .agent("codex", ADAPTER)
        .agent("claude", ADAPTER)
        .run("codex-exit2");
}

#[test]
fn a_cancel_request_from_another_process_stops_a_team() {
    Fixture::new()
        .agent(
            "grok",
            "#!/bin/sh\n: > \"$PWD/${3##* }\"\nexec /bin/sleep 15\n",
        )
        .run("cancel");
}

#[test]
fn a_worktree_is_detached_and_kept() {
    Fixture::new()
        .agent("grok", "#!/bin/sh\n: > agent-marker\nprintf 'grok-ok\\n'\n")
        .run("worktree");
}

#[test]
fn a_team_hands_results_on_and_picks_models_and_timeouts() {
    Fixture::new()
        .scripted(&[Kind::Claude, Kind::Codex, Kind::Opencode])
        .run("handoff");
}

#[test]
fn a_room_keeps_each_member_up_to_date() {
    Fixture::new().scripted(Kind::ALL).run("room");
}

#[test]
fn a_room_goes_on_without_a_member_who_fails() {
    Fixture::new()
        .scripted(&[Kind::Claude, Kind::Codex, Kind::Grok])
        .run("room-failure");
}

#[test]
fn a_room_is_busy_while_its_members_work_and_can_be_stopped() {
    Fixture::new()
        .scripted(&[Kind::Claude, Kind::Grok])
        .run("room-busy");
}

#[test]
fn a_council_votes_revises_and_has_its_decision_carried_out() {
    Fixture::new().scripted(Kind::ALL).run("council");
}

#[test]
fn an_adaptive_council_is_seated_by_its_chair() {
    Fixture::new().scripted(Kind::ALL).run("council-adaptive");
}

#[test]
fn a_council_decides_without_a_member_who_fails_but_not_without_its_chair() {
    Fixture::new().scripted(Kind::ALL).run("council-failure");
}

#[test]
fn a_council_that_cannot_sit_leaves_no_room() {
    Fixture::new()
        .scripted(&[Kind::Claude])
        .run("council-missing");
}

#[test]
fn a_room_relay_ends_when_the_members_sign_off() {
    Fixture::new()
        .scripted(&[Kind::Claude, Kind::Codex])
        .run("room-relay");
}

fn specs(list: &[&str]) -> Vec<AgentSpec> {
    list.iter().map(|s| AgentSpec::parse(s).unwrap()).collect()
}

fn fake(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("RAINBOW_FAKE_ROOT").unwrap()).join(name)
}

fn fake_text(name: &str) -> String {
    fs::read_to_string(fake(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn wait_for(path: &Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{} did not appear",
            path.display()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn team_in(dir: &Path, body: &str) -> TeamIn {
    TeamIn {
        file: parse_team(&format!(
            "schema = 1\ngoal = 'Test local scheduler'\ntimeout_sec = 10\n{body}"
        ))
        .unwrap(),
        dir: dir.to_owned(),
        parallelism: None,
        cancel: CancelFlag::new(),
        parent_client: None,
    }
}

fn say_in(room: &str, text: &str) -> SayIn {
    SayIn {
        room: room.into(),
        text: text.into(),
        to: Vec::new(),
        mode: SayMode::Round,
        rounds: 0,
        agree: 0,
        council: CouncilRules::default(),
        cancel: CancelFlag::new(),
        parent_client: None,
    }
}

fn council_in(dir: &Path, name: &str, agents: &[&str]) -> CouncilIn {
    CouncilIn {
        motion: "Should the parser move to a table?".into(),
        file: None,
        name: Some(name.into()),
        mode: None,
        agents: specs(agents),
        rounds: None,
        threshold: None,
        parallelism: None,
        execute: None,
        dir: None,
        current_dir: dir.to_owned(),
        auto: None,
        timeout_sec: Some(10),
        cancel: CancelFlag::new(),
        parent_client: None,
    }
}

fn git(dir: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn isolated() {
    let Ok(case) = std::env::var("RAINBOW_ORCH_CASE") else {
        return;
    };
    let dir = std::env::current_dir().unwrap().canonicalize().unwrap();
    let dir_text = dir.to_str().unwrap();
    let store = Arc::new(Store::open(&state_dir()).unwrap());
    let relay_in = || RelayIn {
        goal: "Check local scheduling".into(),
        agents: specs(&["left:codex", "right:codex=gpt-6.2-sol"]),
        pass: HashMap::new(),
        mode: RelayMode::Review,
        auto: Auto::Safe,
        dir: dir.clone(),
        rounds: 6,
        agree: 2,
        timeout_sec: 10,
        cancel: CancelFlag::new(),
        parent_client: Some(Kind::Claude),
    };
    let ask_in = |kind: Kind, prompt: &str| AskIn {
        kind,
        prompt: prompt.into(),
        dir: dir.clone(),
        auto: Auto::Safe,
        model: None,
        resume: Resume::New,
        pass: Vec::new(),
        timeout_sec: 10,
        cancel: CancelFlag::new(),
        parent_client: None,
    };
    let room_new = |name: &str, members: &[&str]| RoomNew {
        name: name.into(),
        topic: "the parser".into(),
        dir: dir.clone(),
        auto: Auto::Safe,
        timeout_sec: 10,
        members: specs(members).into_iter().map(Seat::from).collect(),
    };
    match case.as_str() {
        "ask" => {
            assert_eq!(
                store.catalog().unwrap().title(Kind::Claude, None),
                "Claude (default model)"
            );
            let first = ask(&store, ask_in(Kind::Claude, "hello")).unwrap();
            assert_eq!(first.text, "claude reply 1");
            assert_eq!(first.agent, "Claude (Opus 5.5)");
            assert_eq!(
                (first.model.as_deref(), first.model_used.as_deref()),
                (None, Some("claude-opus-5-5"))
            );
            assert_eq!(first.stats, "in 7 / out 5 tok");
            assert_eq!(first.session.as_deref(), Some("ses_claude"));
            assert!(fake_text("prompt-claude-1").ends_with("\n\nhello"));
            // What the CLI reported is now known as its default model.
            assert_eq!(
                store.catalog().unwrap().title(Kind::Claude, None),
                "Claude (Opus 5.5)"
            );
            let run = store.get_run(&first.run_id).unwrap();
            assert_eq!((run.kind, run.status), (RunKind::Ask, RunStatus::Succeeded));
            let tasks = store.tasks(&run.id).unwrap();
            assert_eq!(tasks.len(), 1);
            assert_eq!(
                (
                    tasks[0].id.as_str(),
                    tasks[0].name.as_str(),
                    tasks[0].status
                ),
                ("turn-1", "Claude", TaskStatus::Succeeded)
            );
            assert_eq!(tasks[0].model_used.as_deref(), Some("claude-opus-5-5"));
            let kinds: Vec<String> = store
                .events_after(&run.id, 0, 50)
                .unwrap()
                .into_iter()
                .map(|e| e.kind)
                .collect();
            assert_eq!(
                kinds,
                [
                    "run_status",
                    "task_start",
                    "reply",
                    "task_end",
                    "run_status",
                    "done"
                ]
            );

            // `--continue` picks the conversation up, with the prompt as written.
            let mut again = ask_in(Kind::Claude, "and then?");
            again.resume = Resume::Latest;
            again.model = Some("sonnet".into());
            let second = ask(&store, again).unwrap();
            assert_eq!(fake_text("session-claude-2").trim(), "ses_claude");
            assert_eq!(fake_text("prompt-claude-2"), "and then?");
            assert_eq!(fake_text("model-claude-2").trim(), "sonnet");
            assert_eq!(second.model.as_deref(), Some("sonnet"));

            // A default chosen for a CLI applies when a request names no model,
            // and `default` goes back to the CLI's own choice.
            store
                .set_default_model(Kind::Codex, Some("gpt-6.2-sol"))
                .unwrap();
            let codex = ask(&store, ask_in(Kind::Codex, "hi")).unwrap();
            assert_eq!(fake_text("model-codex-1").trim(), "gpt-6.2-sol");
            assert_eq!(codex.agent, "Codex (ChatGPT, GPT-6.2 Sol)");
            let mut plain = ask_in(Kind::Codex, "hi");
            plain.model = Some("default".into());
            assert_eq!(
                ask(&store, plain).unwrap().agent,
                "Codex (ChatGPT, default model)"
            );
            assert_eq!(fake_text("model-codex-2").trim(), "");

            let mut foreign = ask_in(Kind::Codex, "hi");
            foreign.resume = Resume::Session("not-ours".into());
            assert!(matches!(
                ask(&store, foreign),
                Err(Error::UnverifiedSession)
            ));
            let mut none = ask_in(Kind::Opencode, "hi");
            none.resume = Resume::Latest;
            assert!(matches!(ask(&store, none), Err(Error::MissingSession)));
            assert!(matches!(
                ask(&store, ask_in(Kind::Grok, "hi")),
                Err(Error::AgentMissing(_))
            ));
            assert!(matches!(
                ask(&store, ask_in(Kind::Claude, "  ")),
                Err(Error::MissingPrompt)
            ));
            // None of the refused requests left a run behind.
            assert_eq!(store.list_runs(&RunFilter::default()).unwrap().len(), 4);

            fs::write(fake("fail-claude"), "").unwrap();
            let failed = ask(&store, ask_in(Kind::Claude, "fail")).unwrap_err();
            assert_eq!(
                failed,
                Error::AgentFailed {
                    exit: Some(3),
                    message: "boom from claude".into()
                }
            );
            let last = &store.list_runs(&RunFilter::default()).unwrap()[0];
            assert_eq!(last.status, RunStatus::Failed);
            assert_eq!(
                last.error.as_deref(),
                Some("Agent exited with status 3: boom from claude")
            );
        }
        "relay" => {
            let preview = relay_preview(&store.catalog().unwrap(), &relay_in()).unwrap();
            assert_eq!(preview.bin, "codex");
            assert!(preview.args.last().unwrap().starts_with("You are left."));
            assert!(store.list_runs(&RunFilter::default()).unwrap().is_empty());

            let out = relay(&store, relay_in()).unwrap();
            assert_eq!(out.transcript.lines().next(), Some("rAInbow"));
            assert_eq!(out.turns_run, 4);
            assert!(out.converged && !out.limit_hit);
            let speakers: Vec<&str> = out.turns.iter().map(|t| t.agent.as_str()).collect();
            assert_eq!(speakers, ["left", "right", "left", "right"]);
            let run = store.get_run(&out.run_id).unwrap();
            assert_eq!(
                (run.status, run.mode, run.parent_client),
                (
                    RunStatus::Succeeded,
                    Some(RelayMode::Review),
                    Some(Kind::Claude)
                )
            );
            let tasks = store.tasks(&out.run_id).unwrap();
            let rows: Vec<(&str, &str, Option<&str>)> = tasks
                .iter()
                .map(|t| (t.id.as_str(), t.name.as_str(), t.model.as_deref()))
                .collect();
            assert_eq!(
                rows,
                [
                    ("turn-1", "left", None),
                    ("turn-2", "right", Some("gpt-6.2-sol")),
                    ("turn-3", "left", None),
                    ("turn-4", "right", Some("gpt-6.2-sol")),
                ]
            );
            assert!(tasks.iter().all(|t| t.status == TaskStatus::Succeeded));
            assert!(
                store
                    .has_origin(Kind::Codex, dir_text, "thr_right")
                    .unwrap()
            );
        }
        "validation" => {
            let root = dir.parent().unwrap();
            for auto in [Auto::Safe, Auto::Full] {
                for path in [
                    PathBuf::from("/"),
                    root.join("home"),
                    root.join("root-link"),
                    root.join("home-link"),
                ] {
                    let input = RelayIn {
                        dir: path,
                        auto,
                        ..relay_in()
                    };
                    assert!(matches!(relay(&store, input), Err(Error::RiskyDir { .. })));
                }
            }
            let mut input = relay_in();
            input.pass.insert(Kind::Codex, vec!["-C".into()]);
            assert!(matches!(relay(&store, input), Err(Error::BadPass(_))));
            let mut input = relay_in();
            input.agents = specs(&["codex"]);
            assert!(matches!(relay(&store, input), Err(Error::NeedAgents)));
            let mut input = relay_in();
            input.agents = specs(&["agy", "agy"]);
            assert!(matches!(relay(&store, input), Err(Error::TooManyAgy)));
            let mut input = relay_in();
            input.agents = specs(&["same:codex", "Same:codex"]);
            assert!(matches!(relay(&store, input), Err(Error::Exists(_))));
            let mut input = relay_in();
            input.agents = specs(&["codex", "claude"]);
            assert!(matches!(relay(&store, input), Err(Error::AgentMissing(_))));
            let mut input = relay_in();
            input.goal = " ".into();
            assert!(matches!(relay(&store, input), Err(Error::MissingGoal)));
            let dashed = team_in(&dir, "[[task]]\nid = 'a'\nkind = 'codex'\nprompt = 'x'\n");
            let mut dashed = dashed;
            dashed.file.task[0].prompt = "-rf".into();
            // The first turn of a team task is introduced, so the dash is not first.
            assert!(team_prepare(&store, dashed).is_ok());
            assert!(matches!(
                room_create(&store, room_new("you", &["codex"])),
                Err(Error::BadName(_))
            ));
            assert!(!root.join("argv.json").exists());
            // Only the team that was prepared, and then dropped, is on record.
            let runs = store.list_runs(&RunFilter::default()).unwrap();
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].status, RunStatus::Failed);
            assert!(runs[0].error.as_deref().unwrap().starts_with("Interrupted"));
        }
        "codex-exit2" => {
            let prepared = team_prepare(
                &store,
                team_in(
                    &dir,
                    r#"
[[task]]
id = "downstream"
kind = "claude"
prompt = "not launched"
depends = ["broken"]

[[task]]
id = "broken"
kind = "codex"
prompt = "retain this reply"
"#,
                ),
            )
            .unwrap();
            let id = prepared.id().to_owned();
            assert!(matches!(
                prepared.execute(),
                Err(Error::AgentFailed { exit: Some(2), .. })
            ));
            let tasks = store.tasks(&id).unwrap();
            assert_eq!(
                (tasks[0].status, tasks[1].status),
                (TaskStatus::Skipped, TaskStatus::Failed)
            );
            assert_eq!(
                tasks[0].error.as_deref(),
                Some("Dependency broken did not succeed")
            );
            assert_eq!(tasks[1].text.as_deref(), Some("codex-ok"));
            assert_eq!(tasks[1].stats.as_deref(), Some("in 5 / out 6 tok"));
            assert_eq!(store.get_run(&id).unwrap().status, RunStatus::Failed);
            assert!(
                store
                    .has_origin(Kind::Codex, dir_text, "thr_codex")
                    .unwrap()
            );
            // Only `ask` moves the conversation that `ask --continue` resumes.
            assert_eq!(store.get_session(Kind::Codex, dir_text).unwrap(), None);
        }
        "worktree" => {
            git(&dir, &["init", "--quiet"]);
            git(
                &dir,
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--quiet",
                    "--allow-empty",
                    "-m",
                    "fixture",
                ],
            );
            let head = git(&dir, &["rev-parse", "HEAD"]);
            let prepared = team_prepare(
                &store,
                team_in(
                    &dir,
                    "[[task]]\nid = 'isolated'\nkind = 'grok'\nprompt = 'Check cwd'\nworktree = true\n",
                ),
            )
            .unwrap();
            let id = prepared.id().to_owned();
            prepared.execute().unwrap();
            let record = &store.tasks(&id).unwrap()[0];
            let worktree = state_dir()
                .canonicalize()
                .unwrap()
                .join("worktrees")
                .join(&id)
                .join("isolated");
            assert_eq!(
                record.worktree.as_deref().map(Path::new),
                Some(worktree.as_path())
            );
            assert!(worktree.join("agent-marker").is_file());
            assert!(!dir.join("agent-marker").exists());
            assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
            assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), head);
            let detached = Command::new("git")
                .args(["symbolic-ref", "--quiet", "HEAD"])
                .current_dir(&worktree)
                .output()
                .unwrap();
            assert_eq!(detached.status.code(), Some(1));
            let session = record.session_id.as_deref().unwrap();
            assert_eq!(session.len(), 36);
            assert!(
                store
                    .has_origin(Kind::Grok, worktree.to_str().unwrap(), session)
                    .unwrap()
            );
        }
        "cancel" => {
            let prepared = team_prepare(
                &store,
                team_in(
                    &dir,
                    r#"
[[task]]
id = "a"
kind = "grok"
prompt = "start a"

[[task]]
id = "b"
kind = "grok"
prompt = "start b"

[[task]]
id = "c"
kind = "grok"
prompt = "never c"
"#,
                ),
            )
            .unwrap();
            let id = prepared.id().to_owned();
            let join = thread::spawn(move || prepared.execute());
            wait_for(&dir.join("a"));
            wait_for(&dir.join("b"));
            assert!(!dir.join("c").exists());
            let statuses = || -> Vec<TaskStatus> {
                store.tasks(&id).unwrap().iter().map(|t| t.status).collect()
            };
            assert_eq!(
                statuses(),
                [TaskStatus::Running, TaskStatus::Running, TaskStatus::Ready]
            );
            // Through a connection of its own, as `rainbow run cancel` does it.
            Store::open(&state_dir())
                .unwrap()
                .request_cancel(&id)
                .unwrap();
            assert_eq!(join.join().unwrap(), Err(Error::Cancelled));
            let run = store.get_run(&id).unwrap();
            assert_eq!(
                (run.status, run.cancel_requested),
                (RunStatus::Cancelled, true)
            );
            assert_eq!(
                statuses(),
                [
                    TaskStatus::Cancelled,
                    TaskStatus::Cancelled,
                    TaskStatus::Skipped
                ]
            );
            assert!(!dir.join("c").exists());
        }
        "handoff" => {
            store
                .set_default_model(Kind::Opencode, Some("openai/gpt-6.2-sol"))
                .unwrap();
            let input = team_in(
                &dir,
                r#"handoff = true
parallelism = 2

[models]
claude = "opus"

[[task]]
id = "plan"
kind = "claude"
prompt = "Plan it"

[[task]]
id = "build"
kind = "codex"
model = "gpt-6.2-sol"
prompt = "Build it"
depends = ["plan"]

[[task]]
id = "docs"
kind = "opencode"
prompt = "Document it"
depends = ["plan", "build"]
"#,
            );
            let plan = team_plan(&store.catalog().unwrap(), &input.file);
            let stages: Vec<Vec<(&str, &str)>> = plan
                .stages
                .iter()
                .map(|stage| {
                    stage
                        .iter()
                        .map(|t| (t.id.as_str(), t.agent.as_str()))
                        .collect()
                })
                .collect();
            assert_eq!(
                stages,
                [
                    vec![("plan", "Claude (Opus)")],
                    vec![("build", "Codex (ChatGPT, GPT-6.2 Sol)")],
                    vec![("docs", "OpenCode (openai/gpt-6.2-sol)")],
                ]
            );
            assert!(plan.handoff && plan.stages[0][0].installed);

            team(&store, input).unwrap();
            assert_eq!(fake_text("model-claude-1").trim(), "opus");
            assert_eq!(fake_text("model-codex-1").trim(), "gpt-6.2-sol");
            assert_eq!(fake_text("model-opencode-1").trim(), "openai/gpt-6.2-sol");
            let build = fake_text("prompt-codex-1");
            assert!(
                build.contains("[plan]\n\"\"\"\nclaude reply 1\n\"\"\""),
                "{build}"
            );
            assert!(build.ends_with("Your task:\nBuild it"));
            let docs = fake_text("prompt-opencode-1");
            assert!(docs.contains("[plan]") && docs.contains("[build]\n\"\"\"\ncodex reply 1"));

            // A task with its own, shorter timeout times out alone.
            fs::write(fake("slow-codex"), "").unwrap();
            let prepared = team_prepare(
                &store,
                team_in(
                    &dir,
                    "[[task]]\nid = 'quick'\nkind = 'claude'\nprompt = 'x'\n\n[[task]]\nid = 'stuck'\nkind = 'codex'\nprompt = 'x'\ntimeout_sec = 1\n",
                ),
            )
            .unwrap();
            let id = prepared.id().to_owned();
            assert_eq!(prepared.execute(), Err(Error::Timeout));
            let statuses: Vec<TaskStatus> =
                store.tasks(&id).unwrap().iter().map(|t| t.status).collect();
            assert_eq!(statuses, [TaskStatus::Succeeded, TaskStatus::TimedOut]);
            assert_eq!(store.get_run(&id).unwrap().status, RunStatus::TimedOut);
        }
        "room" => {
            let room = room_create(
                &store,
                room_new(
                    "lab",
                    &[
                        "claude",
                        "codex=gpt-6.2-sol",
                        "agy",
                        "grok",
                        "opencode=anthropic/claude-sonnet-5-5",
                    ],
                ),
            )
            .unwrap();
            assert!(matches!(
                room_create(&store, room_new("LAB", &["claude"])),
                Err(Error::Exists(_))
            ));
            let out = say(&store, say_in("lab", "hello room")).unwrap();
            let authors: Vec<&str> = out.replies.iter().map(|m| m.author.as_str()).collect();
            assert_eq!(
                authors,
                ["Claude", "Codex", "Antigravity", "Grok", "OpenCode"]
            );
            assert!(out.failures.is_empty());
            assert_eq!(out.replies[0].text, "claude reply 1");
            assert_eq!(out.replies[0].model.as_deref(), Some("claude-opus-5-5"));
            assert_eq!(out.replies[1].model.as_deref(), Some("gpt-6.2-sol"));
            assert_eq!(out.replies[2].model, None);
            assert_eq!(out.replies[0].stats.as_deref(), Some("in 7 / out 5 tok"));

            // Everyone is introduced to the room and reads what was said before their turn.
            let first = fake_text("prompt-claude-1");
            assert!(
                first.starts_with(
                    "You are Claude, in the room \"lab\" with Codex, Antigravity, Grok, OpenCode and the operator."
                ),
                "{first}"
            );
            assert!(first.contains("Topic of the room: the parser"));
            assert!(
                first.contains("The room so far:\n\n[operator]\nhello room\n\nYour turn, Claude.")
            );
            let last = fake_text("prompt-opencode-1");
            for line in [
                "[Claude]\nclaude reply 1",
                "[Codex]\ncodex reply 1",
                "[Grok]\ngrok reply 1",
            ] {
                assert!(last.contains(line), "{last}");
            }
            assert_eq!(fake_text("model-codex-1").trim(), "gpt-6.2-sol");
            assert_eq!(
                fake_text("model-opencode-1").trim(),
                "anthropic/claude-sonnet-5-5"
            );
            assert_eq!(fake_text("model-claude-1").trim(), "");

            let run = store.get_run(&out.run_id).unwrap();
            assert_eq!(
                (run.kind, run.status, run.room_id.as_deref()),
                (RunKind::Room, RunStatus::Succeeded, Some(room.id.as_str()))
            );
            assert_eq!(store.tasks(&run.id).unwrap().len(), 5);
            let members = store.members(&room.id, false).unwrap();
            let sessions: Vec<Option<&str>> =
                members.iter().map(|m| m.session_id.as_deref()).collect();
            assert_eq!(
                sessions[..3],
                [Some("ses_claude"), Some("thr_codex"), Some("conv_agy")]
            );
            assert_eq!(sessions[4], Some("ses_oc"));
            assert_eq!(
                sessions[3].map(str::len),
                Some(36),
                "Grok gets an ID from rAInbow"
            );
            assert!(
                members
                    .iter()
                    .zip(&out.replies)
                    .all(|(m, r)| m.seen_message == r.id)
            );

            // A mention addresses one member. They continue their session and are told
            // only what they have not seen yet.
            let out = say(&store, say_in("lab", "@codex what about the tests?")).unwrap();
            assert_eq!(out.replies.len(), 1);
            assert_eq!(out.replies[0].text, "codex reply 2");
            let second = fake_text("prompt-codex-2");
            assert!(
                second
                    .starts_with("Since your last turn in the room:\n\n[Antigravity]\nagy reply 1"),
                "{second}"
            );
            assert!(!second.contains("claude reply 1") && !second.contains("codex reply 1"));
            assert!(
                second.ends_with("[operator]\n@codex what about the tests?\n\nYour turn, Codex.")
            );
            assert_eq!(fake_text("session-codex-2").trim(), "thr_codex");

            // `to` works without a mention and says so in the transcript.
            let mut input = say_in("lab", "and you?");
            input.to = vec!["GROK".into(), "claude".into()];
            let out = say(&store, input).unwrap();
            let authors: Vec<&str> = out.replies.iter().map(|m| m.author.as_str()).collect();
            assert_eq!(authors, ["Grok", "Claude"]);
            let opening = store
                .messages_after(&room.id, 0, 100)
                .unwrap()
                .into_iter()
                .rfind(|m| m.role == MessageRole::Operator)
                .unwrap();
            assert_eq!(opening.text, "@Grok @Claude and you?");
            assert_eq!(fake_text("session-grok-2").trim(), sessions[3].unwrap());
            let mut input = say_in("lab", "x");
            input.to = vec!["nobody".into()];
            assert!(matches!(say(&store, input), Err(Error::NotFound(_))));

            // Someone who joins later reads the whole room; the others learn of it.
            let reviewer = room_invite(
                &store,
                &room,
                &Seat {
                    spec: AgentSpec::parse("reviewer:claude=sonnet").unwrap(),
                    brief: "Review only, change nothing.".into(),
                },
            )
            .unwrap();
            assert_eq!((reviewer.seat, reviewer.name.as_str()), (5, "reviewer"));
            assert_eq!(
                room_invite(&store, &room, &AgentSpec::of(Kind::Codex).into())
                    .unwrap()
                    .name,
                "Codex-2"
            );
            room_dismiss(&store, &room, "codex-2").unwrap();
            let out = say(&store, say_in("lab", "@reviewer your view?")).unwrap();
            assert_eq!(out.replies[0].author, "reviewer");
            let joined = fake_text("prompt-claude-3");
            assert!(
                joined.starts_with("You are reviewer, in the room \"lab\" with Claude, Codex,")
            );
            assert!(joined.contains("Your brief: Review only, change nothing."));
            assert!(
                joined.contains("[operator]\nhello room")
                    && joined.contains("[room]\nreviewer joined the room.")
            );
            assert!(joined.contains("[room]\nCodex-2 left the room."));
            assert_eq!(fake_text("model-claude-3").trim(), "sonnet");
            assert_eq!(fake_text("session-claude-3").trim(), "");

            // Models can change between messages, and a default chosen for the CLI
            // applies to members who name none.
            store
                .set_member_model(&room.id, "Codex", Some("gpt-5.5"))
                .unwrap();
            store.set_default_model(Kind::Claude, Some("opus")).unwrap();
            let mut input = say_in("lab", "once more");
            input.to = vec!["codex".into(), "claude".into()];
            say(&store, input).unwrap();
            assert_eq!(fake_text("model-codex-3").trim(), "gpt-5.5");
            assert_eq!(fake_text("model-claude-4").trim(), "opus");

            store.set_room_closed(&room.id, true).unwrap();
            assert!(matches!(
                say(&store, say_in("lab", "anyone?")),
                Err(Error::RoomClosed(_))
            ));
        }
        "room-failure" => {
            let room = room_create(&store, room_new("lab", &["claude", "codex", "grok"])).unwrap();
            say(&store, say_in("lab", "first")).unwrap();
            let before = store.members(&room.id, false).unwrap();
            fs::write(fake("fail-codex"), "").unwrap();
            let out = say(&store, say_in("lab", "second")).unwrap();
            let authors: Vec<&str> = out.replies.iter().map(|m| m.author.as_str()).collect();
            assert_eq!(authors, ["Claude", "Grok"]);
            assert_eq!(out.failures.len(), 1);
            assert_eq!(
                (out.failures[0].agent.as_str(), out.failures[0].code),
                ("Codex", "agent_failed")
            );
            let run = store.get_run(&out.run_id).unwrap();
            assert_eq!(run.status, RunStatus::Failed);
            assert_eq!(
                run.error.as_deref(),
                Some("Codex did not reply: Agent exited with status 3: boom from codex")
            );
            let statuses: Vec<TaskStatus> = store
                .tasks(&run.id)
                .unwrap()
                .iter()
                .map(|t| t.status)
                .collect();
            assert_eq!(
                statuses,
                [
                    TaskStatus::Succeeded,
                    TaskStatus::Failed,
                    TaskStatus::Succeeded
                ]
            );
            // The others are told, and Codex has still not seen the second message.
            assert!(
                fake_text("prompt-grok-2").contains("[room]\nCodex did not reply: Agent exited")
            );
            let after = store.members(&room.id, false).unwrap();
            assert_eq!(after[1].seen_message, before[1].seen_message);
            assert_eq!(after[1].session_id, before[1].session_id);
            fs::remove_file(fake("fail-codex")).unwrap();
            let mut input = say_in("lab", "third");
            input.to = vec!["codex".into()];
            say(&store, input).unwrap();
            let caught_up = fake_text("prompt-codex-3");
            assert!(
                caught_up.contains("[operator]\nsecond")
                    && caught_up.contains("[operator]\n@Codex third")
            );

            // When nobody answers, the message fails as a whole.
            for name in ["claude", "codex", "grok"] {
                fs::write(fake(&format!("fail-{name}")), "").unwrap();
            }
            assert!(matches!(
                say(&store, say_in("lab", "anyone?")),
                Err(Error::AgentFailed { exit: Some(3), .. })
            ));
            let last = &store.list_runs(&RunFilter::default()).unwrap()[0];
            assert_eq!(last.error.as_deref(), Some("3 of 3 agents did not reply"));
        }
        "room-busy" => {
            let room = room_create(&store, room_new("lab", &["claude", "grok"])).unwrap();
            fs::write(fake("slow-grok"), "").unwrap();
            let background = store.clone();
            let join = thread::spawn(move || say(&background, say_in("lab", "take your time")));
            wait_for(&fake("started-grok"));
            let active = store.room_active_run(&room.id).unwrap().unwrap();
            let statuses: Vec<TaskStatus> = store
                .tasks(&active.id)
                .unwrap()
                .iter()
                .map(|t| t.status)
                .collect();
            assert_eq!(statuses, [TaskStatus::Succeeded, TaskStatus::Running]);
            assert!(matches!(
                say(&store, say_in("lab", "me too")),
                Err(Error::Busy(_))
            ));
            assert!(matches!(store.delete_room(&room.id), Err(Error::Busy(_))));
            Store::open(&state_dir())
                .unwrap()
                .request_cancel(&active.id)
                .unwrap();
            assert_eq!(join.join().unwrap().unwrap_err(), Error::Cancelled);
            assert_eq!(
                store.get_run(&active.id).unwrap().status,
                RunStatus::Cancelled
            );
            assert_eq!(store.room_active_run(&room.id).unwrap(), None);
            // What Claude said before the stop is kept, and the room can be used again.
            assert_eq!(store.message_count(&room.id).unwrap(), 2);
            fs::remove_file(fake("slow-grok")).unwrap();
            let out = say(&store, say_in("lab", "again")).unwrap();
            assert_eq!(out.replies.len(), 2);
            // Grok never answered the first message, so it is told about both.
            let caught_up = fake_text("prompt-grok-2");
            assert!(caught_up.starts_with("You are Grok, in the room"));
            assert!(caught_up.contains("take your time") && caught_up.contains("again"));
            store.delete_room(&room.id).unwrap();
        }
        "room-relay" => {
            room_create(&store, room_new("lab", &["claude", "codex"])).unwrap();
            let mut alone = say_in("lab", "@claude settle it");
            alone.mode = SayMode::Relay;
            assert!(matches!(say(&store, alone), Err(Error::NeedAgents)));

            let mut input = say_in("lab", "settle it");
            input.mode = SayMode::Relay;
            input.rounds = 3;
            let out = say(&store, input).unwrap();
            assert_eq!(out.converged, Some(false));
            let authors: Vec<&str> = out.replies.iter().map(|m| m.author.as_str()).collect();
            assert_eq!(authors, ["Claude", "Codex", "Claude"]);
            assert!(fake_text("prompt-claude-1").contains("End with <<RAINBOW_DONE>>"));
            assert_eq!(store.tasks(&out.run_id).unwrap().len(), 3);

            fs::write(fake("done-claude"), "").unwrap();
            fs::write(fake("done-codex"), "").unwrap();
            let mut input = say_in("lab", "are we done?");
            input.mode = SayMode::Relay;
            let out = say(&store, input).unwrap();
            assert_eq!(out.converged, Some(true));
            assert_eq!(out.replies.len(), 2);
            assert!(out.replies[1].text.ends_with("<<RAINBOW_DONE>>"));
            let run = store.get_run(&out.run_id).unwrap();
            assert_eq!(
                (run.rounds, run.agree, run.status),
                (8, 2, RunStatus::Succeeded)
            );
        }
        "council" => {
            let catalog = store.catalog().unwrap();
            let seats = [
                "chair:claude",
                "architect:codex",
                "critic:grok",
                "engineer:opencode",
            ];
            let mut input = council_in(&dir, "senate", &seats);
            input.threshold = Some(100);
            let plan = council_plan(&catalog, &input).unwrap();
            assert_eq!(
                (
                    plan.rounds,
                    plan.threshold,
                    plan.parallelism,
                    plan.execute,
                    plan.adaptive
                ),
                (2, 100, 3, false, false)
            );
            assert_eq!(plan.chair, "chair");
            let seat = &plan.seats[1];
            assert_eq!(
                (
                    seat.name.as_str(),
                    seat.title.as_str(),
                    seat.kind,
                    seat.installed
                ),
                ("architect", "Architect", Kind::Codex, true)
            );
            assert_eq!(seat.agent, catalog.default_title(Kind::Codex));

            // The critic holds out once, so the proposal is revised and carries in round two.
            fs::write(fake("reject-grok"), "1").unwrap();
            let out = council(&store, input).unwrap();
            let verdict = out.council.as_ref().unwrap();
            assert_eq!(
                (verdict.outcome, verdict.chair.as_str()),
                (Decided::Carried, "chair")
            );
            assert_eq!(verdict.rounds.len(), 2);
            let first = &verdict.rounds[0];
            assert_eq!((first.needed, first.carried), (3, false));
            assert_eq!(first.approve, ["architect", "engineer"]);
            assert_eq!(first.reject, ["critic"]);
            let second = &verdict.rounds[1];
            assert_eq!((second.approve.len(), second.carried), (3, true));
            assert!(second.reject.is_empty() && second.abstain.is_empty());
            assert_eq!(verdict.decision, second.proposal);
            assert!(verdict.dissent.is_empty() && verdict.work.is_none());
            assert!(out.failures.is_empty());

            let room = store.find_room("senate").unwrap();
            assert_eq!(room.topic, "Should the parser move to a table?");
            let messages = store.messages_after(&room.id, 0, 100).unwrap();
            let tagged = |tag: Tag| -> Vec<&str> {
                messages
                    .iter()
                    .filter(|m| m.tag == Some(tag))
                    .map(|m| m.author.as_str())
                    .collect()
            };
            let mut positions = tagged(Tag::Position);
            positions.sort_unstable();
            assert_eq!(positions, ["architect", "critic", "engineer"]);
            assert_eq!(tagged(Tag::Proposal), ["chair", "chair"]);
            assert_eq!(tagged(Tag::Reject), ["critic"]);
            assert_eq!(tagged(Tag::Approve).len(), 5);
            let decision = messages.iter().find(|m| m.id == verdict.decision).unwrap();
            assert_eq!(decision.text, "claude reply 2");
            let notices: Vec<&str> = messages
                .iter()
                .filter(|m| m.role == MessageRole::Notice)
                .map(|m| m.text.as_str())
                .collect();
            assert_eq!(
                notices,
                [
                    "Round 1: 2 of 3 approve, 3 needed. The chair revises the proposal.",
                    "Round 2: 3 of 3 approve. The proposal carries.",
                ]
            );

            // Positions are given blind; the chair reads them all; a vote sees the
            // proposal and the other positions but not the other votes of its round.
            let position = fake_text("prompt-codex-1");
            assert!(position.starts_with("You are architect, in the room \"senate\" with chair, critic, engineer and the operator."));
            assert!(position.contains("Your role here: Architect. You care about structure"));
            assert!(position.contains("\n[operator]\nShould the parser move to a table?\n"));
            assert!(
                position.contains("Give your position, architect") && !position.contains("reply")
            );
            let proposing = fake_text("prompt-claude-1");
            assert!(proposing.contains("Your role here: Chair."));
            for said in [
                "[architect]\ncodex reply 1",
                "[critic]\ngrok reply 1",
                "[engineer]\nopencode reply 1",
            ] {
                assert!(proposing.contains(said), "{said}");
            }
            assert!(
                proposing.ends_with("Do not change any files in this step.")
                    && proposing.contains("Write one proposal")
            );
            let voting = fake_text("prompt-codex-2");
            assert!(voting.starts_with("Since your last turn in the room:"));
            assert!(
                voting.contains("[chair]\nclaude reply 1")
                    && voting.contains("[critic]\ngrok reply 1")
            );
            assert!(!voting.contains("codex reply 1") && !voting.contains("reply 2"));
            assert!(voting.contains("Vote on the chair's proposal above, architect."));
            let revising = fake_text("prompt-claude-2");
            assert!(revising.contains("[critic]\ngrok reply 2\nVOTE: REJECT"));
            assert!(revising.contains("[room]\nRound 1: 2 of 3 approve, 3 needed."));
            assert!(revising.contains("The proposal did not get the votes it needs, chair."));
            let again = fake_text("prompt-codex-3");
            assert!(again.contains("VOTE: REJECT") && again.contains("[chair]\nclaude reply 2"));
            assert!(!again.contains("reply 3"));

            let run = store.get_run(&out.run_id).unwrap();
            assert_eq!(
                (run.kind, run.status, run.rounds, run.agree, run.parallelism),
                (RunKind::Council, RunStatus::Succeeded, 2, 100, 3)
            );
            assert_eq!(run.room_id.as_deref(), Some(room.id.as_str()));
            let tasks = store.tasks(&run.id).unwrap();
            let mut ids: Vec<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
            ids.sort_unstable();
            assert_eq!(
                ids,
                [
                    "position-architect",
                    "position-critic",
                    "position-engineer",
                    "proposal-1",
                    "proposal-2",
                    "vote-1-architect",
                    "vote-1-critic",
                    "vote-1-engineer",
                    "vote-2-architect",
                    "vote-2-critic",
                    "vote-2-engineer",
                ]
            );
            assert!(tasks.iter().all(|t| t.status == TaskStatus::Succeeded));
            assert_eq!(store.events_of(&run.id, "tally").unwrap().len(), 2);
            let decided = store.events_of(&run.id, "decision").unwrap();
            assert!(decided[0].payload_json.contains("\"outcome\":\"carried\""));
            let vote = store
                .events_after(&run.id, 0, 500)
                .unwrap()
                .into_iter()
                .find(|e| e.kind == "reply" && e.task_id.as_deref() == Some("vote-1-critic"))
                .unwrap();
            assert!(
                vote.payload_json.contains("\"phase\":\"vote\"")
                    && vote.payload_json.contains("\"round\":1")
            );

            // A second motion in the same room: one round, two against, so the chair
            // rules. The engineer carries the ruling out and the critic reviews it,
            // failing the first hand-in.
            assert!(matches!(
                council(&store, council_in(&dir, "senate", &seats)),
                Err(Error::Exists(_))
            ));
            fs::write(fake("reject-grok"), "9").unwrap();
            fs::write(fake("reject-codex"), "9").unwrap();
            fs::write(fake("failreview-grok"), "1").unwrap();
            let mut motion = say_in("senate", "And should it ship this week?");
            motion.mode = SayMode::Council;
            motion.rounds = 1;
            motion.council.execute = true;
            let out = say(&store, motion).unwrap();
            let verdict = out.council.as_ref().unwrap();
            assert_eq!(verdict.outcome, Decided::Ruled);
            assert_eq!(verdict.rounds.len(), 1);
            assert_eq!(verdict.dissent, ["architect", "critic"]);
            let work = verdict.work.as_ref().unwrap();
            assert_eq!(
                (
                    work.executor.as_str(),
                    work.reviewer.as_str(),
                    work.attempts,
                    work.passed
                ),
                ("engineer", "critic", 2, Some(true))
            );
            let messages = store
                .messages_after(&room.id, verdict.rounds[0].proposal, 100)
                .unwrap();
            let ruling = messages
                .iter()
                .find(|m| m.tag == Some(Tag::Ruling))
                .unwrap();
            assert_eq!(
                (ruling.id, ruling.author.as_str()),
                (verdict.decision, "chair")
            );
            let filed: Vec<Tag> = messages
                .iter()
                .filter_map(|m| m.tag)
                .skip_while(|t| *t != Tag::Work)
                .collect();
            assert_eq!(filed, [Tag::Work, Tag::Fail, Tag::Work, Tag::Pass]);
            let last = messages.last().unwrap();
            assert_eq!(
                (last.role, last.text.as_str()),
                (MessageRole::Notice, "The review passed.")
            );
            assert!(messages.iter().any(
                |m| m.text == "engineer carries out the decision and critic reviews the work."
            ));
            let ruling_prompt = fake_text("prompt-claude-4");
            assert!(ruling_prompt.contains("did not reach the votes it needs in 1 round, chair"));
            let working: Vec<String> = (1..=9)
                .map(|n| format!("prompt-opencode-{n}"))
                .filter(|f| fake(f).exists())
                .map(|f| fake_text(&f))
                .collect();
            assert!(working.iter().any(|p| {
                p.ends_with("report what you changed and how you checked it.")
                    && p.contains("Carry it out now")
            }));
            assert!(
                working
                    .last()
                    .unwrap()
                    .contains("The review did not pass, engineer.")
            );
            assert_eq!(
                store.get_run(&out.run_id).unwrap().status,
                RunStatus::Succeeded
            );

            // Work that never passes review fails the run, with the decision still made.
            fs::write(fake("failreview-grok"), "9").unwrap();
            fs::write(fake("reject-grok"), "0").unwrap();
            fs::write(fake("reject-codex"), "0").unwrap();
            let mut motion = say_in("senate", "Once more.");
            motion.mode = SayMode::Council;
            motion.council.execute = true;
            let out = say(&store, motion).unwrap();
            let verdict = out.council.unwrap();
            assert_eq!(verdict.outcome, Decided::Carried);
            assert_eq!(
                verdict.work.unwrap(),
                rainbow_orch::Work {
                    executor: "engineer".into(),
                    reviewer: "critic".into(),
                    attempts: 3,
                    passed: Some(false),
                }
            );
            let run = store.get_run(&out.run_id).unwrap();
            assert_eq!(
                (run.status, run.error.as_deref()),
                (RunStatus::Failed, Some("The work did not pass review"))
            );

            // Rules that make no sense are refused before anything is stored.
            let runs = store.list_runs(&RunFilter::default()).unwrap().len();
            let mut motion = say_in("senate", "x");
            motion.mode = SayMode::Council;
            motion.council.threshold = 30;
            assert!(matches!(say(&store, motion), Err(Error::Usage(_))));
            let mut motion = say_in("senate", "@chair x");
            motion.mode = SayMode::Council;
            assert!(matches!(say(&store, motion), Err(Error::NeedAgents)));
            assert_eq!(store.list_runs(&RunFilter::default()).unwrap().len(), runs);

            // A member without a role still votes; a role can be given and taken away.
            room_set_role(&store, &room, "architect", "").unwrap();
            room_set_role(&store, &room, "architect", "Devil's Advocate").unwrap();
            assert!(matches!(
                room_set_role(&store, &room, "architect", "plumber"),
                Err(Error::BadRole(_))
            ));
            let members = store.members(&room.id, false).unwrap();
            assert_eq!(members[1].role.as_deref(), Some("devils_advocate"));
            let said = store.last_messages(&room.id, 0, 2).unwrap();
            assert_eq!(said[0].text, "architect no longer has a role.");
            assert!(
                said[1]
                    .text
                    .starts_with("architect now speaks as Devil's Advocate. You argue against")
            );
        }
        "council-adaptive" => {
            let catalog = store.catalog().unwrap();
            let mut input = council_in(&dir, "adhoc", &["claude", "codex=gpt-6.2-sol", "grok"]);
            input.mode = Some(CouncilMode::Adaptive);
            let plan = council_plan(&catalog, &input).unwrap();
            assert!(plan.adaptive && plan.seats.len() == 1 && plan.rounds == 2);
            assert_eq!(
                (plan.seats[0].name.as_str(), plan.seats[0].kind),
                ("chair", Kind::Claude)
            );

            fs::write(
                fake("roles-claude"),
                "- Architect: owns the structure\n- security_auditor\n",
            )
            .unwrap();
            let out = council(&store, input).unwrap();
            let room = store.find_room("adhoc").unwrap();
            let seated: Vec<(String, Kind, Option<String>)> = store
                .members(&room.id, false)
                .unwrap()
                .into_iter()
                .map(|m| (m.name, m.kind, m.model))
                .collect();
            assert_eq!(
                seated,
                [
                    ("chair".to_owned(), Kind::Claude, None),
                    (
                        "architect".to_owned(),
                        Kind::Codex,
                        Some("gpt-6.2-sol".to_owned())
                    ),
                    ("security_auditor".to_owned(), Kind::Grok, None),
                ]
            );
            let verdict = out.council.unwrap();
            assert_eq!(verdict.outcome, Decided::Carried);
            assert_eq!(verdict.rounds[0].approve, ["architect", "security_auditor"]);
            assert_eq!(out.replies[0].tag, Some(Tag::Roster));
            let convening = fake_text("prompt-claude-1");
            assert!(convening.contains("between 2 and 6 of these roles"));
            assert!(
                convening.contains("\narchitect: Structure, interfaces and the cost of change\n")
            );
            assert!(!convening.contains("\nchair: "));
            assert_eq!(fake_text("model-codex-1").trim(), "gpt-6.2-sol");
            let position = fake_text("prompt-grok-1");
            assert!(position.contains("Your role here: Security Auditor."));
            assert!(!position.contains("claude reply") && !position.contains("joined the room"));

            // A chair that names no roles gets the standard council.
            fs::remove_file(fake("roles-claude")).unwrap();
            let mut input = council_in(&dir, "fallback", &["claude", "codex"]);
            input.mode = Some(CouncilMode::Adaptive);
            input.parallelism = Some(1);
            let out = council(&store, input).unwrap();
            let room = store.find_room("fallback").unwrap();
            let seated: Vec<(String, Kind)> = store
                .members(&room.id, false)
                .unwrap()
                .into_iter()
                .map(|m| (m.name, m.kind))
                .collect();
            assert_eq!(
                seated,
                [
                    ("chair".to_owned(), Kind::Claude),
                    ("architect".to_owned(), Kind::Codex),
                    ("engineer".to_owned(), Kind::Claude),
                    ("researcher".to_owned(), Kind::Codex),
                    ("critic".to_owned(), Kind::Claude),
                ]
            );
            assert_eq!(out.council.unwrap().rounds[0].approve.len(), 4);

            // Stock line-ups go round the agents they are given; files list their own.
            let mut input = council_in(&dir, "big", &["claude=opus", "grok"]);
            input.mode = Some(CouncilMode::Grand);
            let plan = council_plan(&catalog, &input).unwrap();
            assert_eq!((plan.seats.len(), plan.rounds), (14, 5));
            assert_eq!(plan.seats[2].kind, Kind::Claude);
            assert_eq!(plan.seats[2].model.as_deref(), Some("opus"));
            assert_eq!(plan.seats[13].name, "ethics_advisor");
            let mut input = council_in(&dir, "x", &["critic:grok", "codex"]);
            assert!(matches!(
                council_plan(&catalog, &input),
                Err(Error::Usage(_))
            ));
            input.agents = specs(&["plumber:grok", "chair:codex"]);
            assert!(matches!(
                council_plan(&catalog, &input),
                Err(Error::BadRole(_))
            ));
            input.agents = specs(&["critic:grok"]);
            assert!(matches!(
                council_plan(&catalog, &input),
                Err(Error::NeedAgents)
            ));

            let mut input = council_in(&dir, "x", &[]);
            input.name = None;
            input.motion = String::new();
            input.file = Some(
                parse_council(
                    "schema = 1\ngoal = 'From the file'\nname = 'filed'\nexecute = true\nrounds = 4\ndir = '/srv/work'\nauto = 'full'\n[consensus]\nthreshold = 0.75\n[models]\ngrok = 'grok-4.7'\n[[member]]\nkind = 'grok'\nrole = 'critic'\n[[member]]\nid = 'boss'\nkind = 'claude'\nrole = 'chair'\nmodel = 'opus'\n[[member]]\nkind = 'grok'\nrole = 'release manager'\nbrief = 'Owns the checklist.'\n",
                )
                .unwrap(),
            );
            let plan = council_plan(&catalog, &input).unwrap();
            assert_eq!(
                (
                    plan.name.as_str(),
                    plan.motion.as_str(),
                    plan.rounds,
                    plan.threshold,
                    plan.execute,
                    plan.auto
                ),
                ("filed", "From the file", 4, 75, true, Auto::Full)
            );
            assert_eq!(plan.dir, Path::new("/srv/work"));
            assert_eq!(plan.chair, "boss");
            let names: Vec<&str> = plan.seats.iter().map(|s| s.name.as_str()).collect();
            assert_eq!(names, ["critic", "boss", "release_manager"]);
            assert_eq!(plan.seats[0].model.as_deref(), Some("grok-4.7"));
            assert_eq!(
                (plan.seats[2].title.as_str(), plan.seats[2].brief.as_str()),
                ("release manager", "Owns the checklist.")
            );
            input.agents = specs(&["claude"]);
            assert!(matches!(
                council_plan(&catalog, &input),
                Err(Error::Usage(_))
            ));
            input.agents.clear();
            input.rounds = Some(3);
            input.dir = Some(dir.clone());
            input.motion = "Asked on the spot".into();
            let plan = council_plan(&catalog, &input).unwrap();
            assert_eq!(
                (plan.rounds, plan.motion.as_str(), plan.dir.as_path()),
                (3, "Asked on the spot", dir.as_path())
            );
            input.file = None;
            input.motion = String::new();
            assert!(matches!(
                council_plan(&catalog, &input),
                Err(Error::MissingGoal)
            ));
        }
        "council-failure" => {
            let seats = [
                "chair:claude",
                "architect:codex",
                "critic:grok",
                "engineer:opencode",
            ];
            fs::write(fake("fail-grok"), "").unwrap();
            fs::write(fake("novote-opencode"), "").unwrap();
            let out = council(&store, council_in(&dir, "senate", &seats)).unwrap();
            let verdict = out.council.as_ref().unwrap();
            // One of three approves, two are needed, and two rounds do not change that.
            assert_eq!(verdict.outcome, Decided::Ruled);
            assert_eq!(verdict.rounds.len(), 2);
            let first = &verdict.rounds[0];
            assert_eq!(
                (first.approve.as_slice(), first.needed),
                (&["architect".to_owned()][..], 2)
            );
            assert_eq!(first.abstain, ["critic", "engineer"]);
            assert!(first.reject.is_empty() && verdict.dissent.is_empty());
            assert_eq!(out.failures.len(), 1);
            assert_eq!(
                (out.failures[0].agent.as_str(), out.failures[0].code),
                ("critic", "agent_failed")
            );
            let room = store.find_room("senate").unwrap();
            let messages = store.messages_after(&room.id, 0, 100).unwrap();
            assert_eq!(
                messages
                    .iter()
                    .filter(|m| m.tag == Some(Tag::Abstain))
                    .count(),
                2
            );
            assert_eq!(
                messages
                    .iter()
                    .filter(|m| m.text.starts_with("critic did not reply"))
                    .count(),
                1
            );
            // The member that failed is not asked again.
            assert_eq!(fake_text("count-grok").trim(), "1");
            let run = store.get_run(&out.run_id).unwrap();
            assert_eq!((run.status, run.error), (RunStatus::Succeeded, None));

            fs::remove_file(fake("fail-grok")).unwrap();
            fs::write(fake("fail-claude"), "").unwrap();
            let mut motion = say_in("senate", "Again?");
            motion.mode = SayMode::Council;
            let error = say(&store, motion).unwrap_err();
            assert!(
                matches!(error, Error::AgentFailed { exit: Some(3), .. }),
                "{error:?}"
            );
            let failed = &store.list_runs(&RunFilter::default()).unwrap()[0];
            assert_eq!(
                (failed.kind, failed.status),
                (RunKind::Council, RunStatus::Failed)
            );
            assert!(store.room_active_run(&room.id).unwrap().is_none());

            fs::remove_file(fake("fail-claude")).unwrap();
            for kind in ["codex", "grok", "opencode"] {
                fs::write(fake(&format!("fail-{kind}")), "").unwrap();
            }
            let mut motion = say_in("senate", "And now?");
            motion.mode = SayMode::Council;
            assert!(matches!(
                say(&store, motion),
                Err(Error::AgentFailed { .. })
            ));
            // The chair was never asked for a proposal nobody could vote on.
            assert!(!fake("prompt-claude-6").exists());
        }
        "council-missing" => {
            let error = council(
                &store,
                council_in(&dir, "ghosts", &["chair:codex", "critic:grok"]),
            )
            .unwrap_err();
            assert!(matches!(error, Error::AgentMissing(_)), "{error:?}");
            assert!(matches!(store.find_room("ghosts"), Err(Error::NotFound(_))));
            assert!(store.list_runs(&RunFilter::default()).unwrap().is_empty());
            // Nothing is seated on its own when no agent is named and none is installed.
            fs::remove_file(
                std::env::var_os("PATH")
                    .map(PathBuf::from)
                    .unwrap()
                    .join("claude"),
            )
            .unwrap();
            let error = council(&store, council_in(&dir, "ghosts", &[])).unwrap_err();
            assert!(matches!(error, Error::Usage(_)), "{error:?}");
        }
        other => panic!("unknown case: {other}"),
    }
}
