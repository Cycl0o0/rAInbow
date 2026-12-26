use rainbow_agents::{TurnIo, run_turn, which};
use rainbow_types::{
    AgentSlot, Auto, CancelFlag, ContractError, Kind, RiskyReason, build_args, new_id,
};
use std::fs::{self, File};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("rainbow-agent-test-{}", new_id().unwrap()));
        fs::create_dir(&dir).unwrap();
        let fixture = Self(dir.canonicalize().unwrap());
        for name in ["bin", "shadow", "home", "tmp"] {
            fs::create_dir(fixture.0.join(name)).unwrap();
        }
        fs::create_dir(fixture.0.join("home/project")).unwrap();
        symlink(
            fixture.0.join("home/project"),
            fixture.0.join("project-link"),
        )
        .unwrap();
        symlink("/", fixture.0.join("root-link")).unwrap();
        symlink(fixture.0.join("home"), fixture.0.join("home-link")).unwrap();
        fs::create_dir(fixture.0.join("shadow/agy")).unwrap();
        let shadow = fixture.0.join("shadow/claude");
        fs::write(&shadow, "not executable").unwrap();
        fs::set_permissions(&shadow, fs::Permissions::from_mode(0o600)).unwrap();
        for kind in [
            Kind::Claude,
            Kind::Codex,
            Kind::Agy,
            Kind::Grok,
            Kind::Opencode,
        ] {
            let bin = fixture.0.join("bin").join(kind.bin());
            fs::write(&bin, include_str!("fake-agent.sh")).unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(fixture.0.join("stdin"), "must not reach the fake agent\n").unwrap();
        fixture
    }

    fn run(&self, case: &str) {
        // Each scenario gets a fresh process environment; no mutation of Rust's
        // process-global environment during parallel test execution.
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "isolated_scenario", "--nocapture"])
            .current_dir(&self.0)
            .env_clear()
            .env("PATH", "shadow:bin")
            .env("HOME", self.0.join("home"))
            .env("TMPDIR", self.0.join("tmp"))
            .env("RAINBOW_FIXTURE_ROOT", &self.0)
            .env("RAINBOW_FAKE_CASE", case)
            .env("RAINBOW_FAKE_CWD", self.0.join("home/project"))
            .env("RAINBOW_FAKE_ARGV", self.0.join("argv.json"))
            .env("RAINBOW_FAKE_CHILD", self.0.join("child.pid"))
            .stdin(File::open(self.0.join("stdin")).unwrap())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "case {case}:\n{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn five_clis_start_and_resume() {
    Fixture::new().run("success");
}

#[test]
fn exit_and_parse_failures_remain_failures() {
    for case in ["exit2", "codex-exit2", "empty-opencode"] {
        Fixture::new().run(case);
    }
}

#[test]
fn codex_file_takes_precedence_and_is_removed() {
    Fixture::new().run("codex-last-wins");
}

#[test]
fn invalid_arguments_and_unsafe_directories_never_spawn() {
    Fixture::new().run("no-spawn");
}

#[test]
fn timeout_and_cancellation_kill_descendants() {
    Fixture::new().run("wait");
    // Here the leader exits early, but its descendant retains the capture fds.
    Fixture::new().run("orphan");
}

#[test]
fn isolated_scenario() {
    let Some(root) = std::env::var_os("RAINBOW_FIXTURE_ROOT").map(PathBuf::from) else {
        return;
    };
    let case = std::env::var("RAINBOW_FAKE_CASE").unwrap();
    let mut io = TurnIo {
        dir: root.join("project-link"),
        timeout: Duration::from_secs(10),
        cancel: CancelFlag::new(),
        codex_last: None,
    };
    let cwd = root.join("home/project");
    let argv_log = root.join("argv.json");
    match case.as_str() {
        "success" => {
            let cases = [
                (Kind::Claude, "claude-ok", "ses_claude"),
                (Kind::Codex, "codex-ok", "thr_codex"),
                (Kind::Agy, "agy-ok", "conv_agy"),
                (
                    Kind::Grok,
                    "grok-ok",
                    "92db35e0-996e-44a4-9129-be1210eb1bd8",
                ),
                (Kind::Opencode, "opencode-ok", "ses_oc"),
            ];
            for (kind, text, session) in cases {
                assert_eq!(which(kind), Some(root.join("bin").join(kind.bin())));
                assert!(!argv_log.exists(), "which must not execute a binary");
                let mut slot = AgentSlot::new(kind, kind.bin());
                slot.model = Some("test-model".into());
                slot.extra = match kind {
                    Kind::Claude => vec![
                        "--debug".into(),
                        "--append-system-prompt".into(),
                        "keep spaces".into(),
                    ],
                    Kind::Agy => vec!["--effort".into(), "low".into()],
                    Kind::Grok => vec!["--no-memory".into()],
                    _ => Vec::new(),
                };
                if kind == Kind::Grok {
                    slot.session = Some(session.into());
                    slot.preset = true;
                }
                let last = cwd.join("last.txt");
                if kind == Kind::Codex {
                    io.codex_last = Some(PathBuf::from("last.txt"));
                    fs::write(&last, "stale").unwrap();
                }
                for auto in [Auto::Safe, Auto::Full] {
                    let prompt = "Literal text: $(printf never) \"quoted\" \\ slash\nline\tend";
                    let expected = build_args(
                        &slot,
                        prompt,
                        auto,
                        &cwd,
                        (kind == Kind::Codex).then_some(last.as_path()),
                        10,
                    )
                    .unwrap();
                    let turn = run_turn(&slot, prompt, auto, &io).unwrap();
                    assert_eq!(turn.exit, Some(0), "{kind:?}: {turn:?}");
                    assert!(!turn.outcome.is_error, "{turn:?}");
                    assert_eq!(turn.outcome.text, text);
                    assert_eq!(turn.outcome.session.as_deref(), Some(session));
                    assert!(!last.exists(), "Codex output left behind");
                    assert_args(&argv_log, &expected.args);
                    fs::remove_file(&argv_log).unwrap();
                    slot.has_run = true;
                    slot.session = turn.outcome.session;
                }
                io.codex_last = None;
            }
        }
        "exit2" => {
            let slot = AgentSlot::new(Kind::Claude, "claude");
            let turn = run_turn(&slot, "test stderr", Auto::Safe, &io).unwrap();
            assert_eq!(turn.exit, Some(2));
            assert!(turn.outcome.is_error);
            assert_eq!(turn.outcome.error.as_deref(), Some("exit 2: boom"));
        }
        "codex-exit2" | "codex-last-wins" => {
            let slot = AgentSlot::new(Kind::Codex, "codex");
            let turn = run_turn(&slot, "test last message", Auto::Safe, &io).unwrap();
            let exit2 = case == "codex-exit2";
            assert_eq!(turn.exit, Some(if exit2 { 2 } else { 0 }));
            assert_eq!(turn.outcome.is_error, exit2);
            if exit2 {
                assert!(turn.outcome.error.as_deref().unwrap().starts_with("exit 2"));
            }
            assert_eq!(
                turn.outcome.text,
                if exit2 { "codex-ok" } else { "file wins" }
            );
            assert!(fs::read_dir(root.join("tmp")).unwrap().next().is_none());
        }
        "empty-opencode" => {
            let slot = AgentSlot::new(Kind::Opencode, "opencode");
            let turn = run_turn(&slot, "empty reply", Auto::Safe, &io).unwrap();
            assert_eq!(turn.exit, Some(0));
            assert!(turn.outcome.is_error);
            assert_eq!(
                turn.outcome.error,
                Some(ContractError::EmptyReply.to_string())
            );
        }
        "no-spawn" => {
            for (kind, extra) in [
                (Kind::Codex, "-C"),
                (Kind::Claude, "--dangerously-skip-permissions"),
            ] {
                let mut slot = AgentSlot::new(kind, kind.bin());
                slot.extra.push(extra.to_owned());
                assert!(matches!(
                    run_turn(&slot, "prompt", Auto::Safe, &io),
                    Err(ContractError::BadPass(_))
                ));
                slot.extra.clear();
                if kind == Kind::Codex {
                    slot.has_run = true;
                    slot.session = Some("thr_codex".into());
                    let last = cwd.join("last.txt");
                    io.codex_last = Some(last.clone());
                    fs::write(&last, "untouched").unwrap();
                    assert!(matches!(
                        run_turn(&slot, "-not-a-flag", Auto::Safe, &io),
                        Err(ContractError::BadPass(_))
                    ));
                    assert_eq!(fs::read_to_string(last).unwrap(), "untouched");
                }
                assert!(!argv_log.exists());
            }
            let slot = AgentSlot::new(Kind::Grok, "grok");
            for auto in [Auto::Safe, Auto::Full] {
                for (dir, expected) in [
                    (PathBuf::from("/"), RiskyReason::Root),
                    (root.join("root-link"), RiskyReason::Root),
                    (root.join("home"), RiskyReason::Home),
                    (root.join("home-link"), RiskyReason::Home),
                ] {
                    io.dir = dir;
                    assert!(
                        matches!(run_turn(&slot, "prompt", auto, &io), Err(ContractError::RiskyDir { reason, .. }) if reason == expected)
                    );
                }
            }
            io.dir = cwd;
            fs::remove_file(root.join("bin/grok")).unwrap();
            assert!(matches!(
                run_turn(&slot, "prompt", Auto::Safe, &io),
                Err(ContractError::AgentMissing(_))
            ));
            io.cancel.cancel();
            assert!(
                run_turn(&slot, "prompt", Auto::Safe, &io)
                    .unwrap()
                    .cancelled
            );
            assert!(!argv_log.exists());
        }
        "wait" | "orphan" => {
            let pid_file = root.join("child.pid");
            let cancel = case == "wait";
            let sender = if cancel {
                let flag = io.cancel.clone();
                let pid_file = pid_file.clone();
                Some(thread::spawn(move || {
                    let start = Instant::now();
                    while !pid_file.exists() && start.elapsed() < Duration::from_secs(3) {
                        thread::sleep(Duration::from_millis(10));
                    }
                    flag.cancel();
                }))
            } else {
                io.timeout = Duration::from_secs(1);
                None
            };
            let slot = AgentSlot::new(Kind::Grok, "grok");
            let start = Instant::now();
            let turn = run_turn(&slot, "keep running", Auto::Safe, &io).unwrap();
            if let Some(sender) = sender {
                sender.join().unwrap();
            }
            assert_eq!(turn.cancelled, cancel);
            assert_eq!(turn.timed_out, !cancel);
            assert!(turn.outcome.is_error);
            assert_eq!(turn.outcome.text, "grok-partial");
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "termination stalled"
            );
            let pid = fs::read_to_string(pid_file).unwrap();
            let wait_start = Instant::now();
            loop {
                let ps = Command::new("/bin/ps")
                    .args(["-o", "stat=", "-p", pid.trim()])
                    .output()
                    .unwrap();
                let state = String::from_utf8_lossy(&ps.stdout);
                if state.trim().is_empty() || state.trim_start().starts_with('Z') {
                    break;
                }
                assert!(
                    wait_start.elapsed() < Duration::from_secs(1),
                    "descendant still running: {state}"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
        other => panic!("unknown scenario: {other}"),
    }
}

fn assert_args(path: &Path, expected: &[String]) {
    // The fixture inputs use the quoting shared by Rust Debug and JSON: quotes,
    // slash escaping, tabs and newlines. Compare the entire serialized argv.
    let json = expected
        .iter()
        .map(|s| format!("{s:?}"))
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(fs::read_to_string(path).unwrap(), format!("[{json}]\n"));
}
