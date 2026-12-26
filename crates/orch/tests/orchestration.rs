use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rainbow_orch::{RelayIn, TeamIn, relay, team_start};
use rainbow_store::Store;
use rainbow_types::{
    AgentSlot, Auto, CancelFlag, ContractError, DEFAULT_PARALLELISM, Kind, RelayMode, RunStatus,
    TaskStatus, new_id, parse_team, state_dir,
};

const ADAPTER: &str = include_str!("../../agents/tests/fake-agent.sh");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("rainbow-orch-test-{}", new_id().unwrap()));
        fs::create_dir(&path).unwrap();
        let fixture = Self(path.canonicalize().unwrap());
        for path in ["bin", "home", "state", "project", "tmp"] {
            fs::create_dir(fixture.0.join(path)).unwrap();
        }
        symlink("/", fixture.0.join("root-link")).unwrap();
        symlink(fixture.0.join("home"), fixture.0.join("home-link")).unwrap();
        fixture
    }

    fn agent(&self, name: &str, code: &str) {
        let path = self.0.join("bin").join(name);
        fs::write(&path, code).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }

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
fn nonzero_codex_preserves_reply_and_skips_dependents() {
    let fixture = Fixture::new();
    fixture.agent("codex", ADAPTER);
    fixture.agent("claude", ADAPTER);
    fixture.run("codex-exit2");
}

#[test]
fn sqlite_cancellation_with_two_running_and_one_ready() {
    let fixture = Fixture::new();
    fixture.agent(
        "grok",
        "#!/bin/sh\n: > \"$PWD/${3##* }\"\nexec /bin/sleep 15\n",
    );
    fixture.run("cancel");
}

#[test]
fn isolated_codex_slots_and_consecutive_signoff() {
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
fn worktree_is_detached_and_kept() {
    let fixture = Fixture::new();
    fixture.agent("grok", "#!/bin/sh\n: > agent-marker\nprintf 'grok-ok\\n'\n");
    fixture.run("worktree");
}

#[test]
fn validation_precedes_spawn() {
    let fixture = Fixture::new();
    fixture.agent("codex", ADAPTER);
    fixture.run("validation");
}

#[test]
fn isolated() {
    let Ok(case) = std::env::var("RAINBOW_ORCH_CASE") else {
        return;
    };
    let dir = std::env::current_dir().unwrap().canonicalize().unwrap();
    let relay_in = || RelayIn {
        goal: "Check local scheduling".into(),
        agents: vec![
            AgentSlot::new(Kind::Codex, "left"),
            AgentSlot::new(Kind::Codex, "right"),
        ],
        mode: RelayMode::Review,
        auto: Auto::Safe,
        dir: dir.clone(),
        rounds: 6,
        agree: 2,
        timeout_sec: 10,
        cancel: CancelFlag::new(),
        store: None,
        run_id: None,
    };
    match case.as_str() {
        "relay" => {
            let out = relay(relay_in()).unwrap();
            assert_eq!(out.transcript.lines().next(), Some("rAInbow"));
            assert_eq!(out.turns_run, 4);
            assert!(out.converged && !out.interrupted && !out.limit_hit);
        }
        "validation" => {
            let root = dir.parent().unwrap();
            for mode in [Auto::Safe, Auto::Full] {
                for path in [
                    PathBuf::from("/"),
                    root.join("home"),
                    root.join("root-link"),
                    root.join("home-link"),
                ] {
                    let input = RelayIn {
                        dir: path,
                        auto: mode,
                        ..relay_in()
                    };
                    assert!(matches!(relay(input), Err(ContractError::RiskyDir { .. })));
                }
            }
            let mut input = relay_in();
            input.agents[1].session = Some("external".into());
            assert!(matches!(
                relay(input),
                Err(ContractError::UnverifiedSession)
            ));
            let mut input = relay_in();
            input.agents[1].extra.push("-C".into());
            assert!(matches!(relay(input), Err(ContractError::BadPass(_))));
            assert!(!root.join("argv.json").exists());
        }
        "codex-exit2" => {
            let input = team(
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
            );
            let store = input.store.clone();
            let id = input.run_id.clone();
            let result = team_start(input);
            assert!(matches!(
                result,
                Err(ContractError::AgentFailed { exit: Some(2), .. })
            ));
            let tasks = store.tasks(&id).unwrap();
            assert_eq!(
                (tasks[0].status, tasks[1].status),
                (TaskStatus::Skipped, TaskStatus::Failed)
            );
            assert_eq!(tasks[1].text.as_deref(), Some("codex-ok"));
            assert_eq!(store.get_run(&id).unwrap().status, RunStatus::Failed);
            assert!(
                store
                    .has_origin(Kind::Codex, dir.to_str().unwrap(), "thr_codex")
                    .unwrap()
            );
            assert!(
                store
                    .get_session(Kind::Codex, dir.to_str().unwrap())
                    .unwrap()
                    .is_none()
            );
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
            let input = team(
                &dir,
                r#"
[[task]]
id = "isolated"
kind = "grok"
prompt = "Check cwd"
worktree = true
"#,
            );
            let id = input.run_id.clone();
            let store = input.store.clone();
            team_start(input).unwrap();
            let record = &store.tasks(&id).unwrap()[0];
            let worktree = state_dir()
                .canonicalize()
                .unwrap()
                .join("worktrees")
                .join(id)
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
            let input = team(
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
            );
            let id = input.run_id.clone();
            let store = input.store.clone();
            let join = thread::spawn(move || team_start(input));
            let start = Instant::now();
            while !(dir.join("a").exists() && dir.join("b").exists()) {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "two agents did not start"
                );
                thread::sleep(Duration::from_millis(10));
            }
            assert!(!dir.join("c").exists());
            let tasks = store.tasks(&id).unwrap();
            assert_eq!(
                [tasks[0].status, tasks[1].status, tasks[2].status],
                [TaskStatus::Running, TaskStatus::Running, TaskStatus::Ready]
            );
            // Use another SQLite connection, like `rainbow run cancel` would.
            Store::open(&state_dir())
                .unwrap()
                .request_cancel(&id)
                .unwrap();
            assert_eq!(join.join().unwrap(), Err(ContractError::Cancelled));
            assert_eq!(store.get_run(&id).unwrap().status, RunStatus::Cancelled);
            let tasks = store.tasks(&id).unwrap();
            assert_eq!(
                [tasks[0].status, tasks[1].status, tasks[2].status],
                [
                    TaskStatus::Cancelled,
                    TaskStatus::Cancelled,
                    TaskStatus::Skipped
                ]
            );
            assert!(!dir.join("c").exists());
        }
        _ => panic!("unknown fixture case"),
    }
}

fn team(dir: &Path, tasks: &str) -> TeamIn {
    TeamIn {
        file: parse_team(&format!(
            "schema = 1\ngoal = 'Test local scheduler'\ntimeout_sec = 10\n{tasks}"
        ))
        .unwrap(),
        dir: dir.to_owned(),
        cancel: CancelFlag::new(),
        store: Arc::new(Store::open(&state_dir()).unwrap()),
        run_id: new_id().unwrap(),
        parallelism: DEFAULT_PARALLELISM,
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
