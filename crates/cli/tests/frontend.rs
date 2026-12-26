use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "rainbow-frontend-{}",
            rainbow_types::new_id().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        for subdir in ["bin", "home", "project"] {
            fs::create_dir(root.join(subdir)).unwrap();
        }
        Self(root)
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rainbow"));
        cmd.current_dir(self.0.join("project"))
            .env_clear()
            .env("PATH", self.0.join("bin"))
            .env("HOME", self.0.join("home"))
            .env("XDG_STATE_HOME", self.0.join("state"));
        cmd
    }

    fn parse(&self, args: &[&str], success: bool) -> Value {
        let out = self.command().args(args).output().unwrap();
        assert_eq!(out.status.success(), success, "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn exact_version_dry_run_and_config_are_side_effect_free() {
    let fixture = Fixture::new();
    let out = fixture.command().arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"rAInbow 0.2.0\n");
    assert!(out.stderr.is_empty());
    assert_eq!(
        fixture.parse(&["version", "--json"], true),
        json!({"ok":true,"data":{"name":"rAInbow","version":"0.2.0"}})
    );
    let config = fixture.parse(&["print-mcp", "--json"], true);
    assert_eq!(
        config["data"]["mcpServers"]["rainbow"],
        json!({"command":"rainbow","args":["mcp"]})
    );
    let doctor = fixture.parse(&["doctor", "--json"], true);
    assert!(
        doctor["data"]["ais"]
            .as_array()
            .unwrap()
            .iter()
            .all(|agent| agent["on_path"] == false)
    );
    let dry = fixture.parse(
        &[
            "relay",
            "--safe",
            "--dry-run",
            "--json",
            "--",
            "A literal --json goal",
        ],
        true,
    );
    assert_eq!(dry["data"]["bin"], "claude");
    assert!(
        dry["data"]["args"][1]
            .as_str()
            .unwrap()
            .contains("A literal --json goal")
    );
    assert_eq!(
        fixture.parse(
            &["ask", "claude", "--safe", "--dir", "/", "--json", "goal"],
            false
        )["error"]["code"],
        "risky_dir"
    );
    assert!(!fixture.0.join("state").exists());
    assert_eq!(fs::read_dir(fixture.0.join("home")).unwrap().count(), 0);
}

#[test]
fn mcp_framing_negotiation_and_stable_tools() {
    let fixture = Fixture::new();
    let mut child = fixture
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":99}}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_ais"}}
{"jsonrpc":"2.0","id":4,"method":"not_a_method"}
{
"#).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        lines[0]["result"]["serverInfo"],
        json!({"name":"rAInbow","version":"0.2.0"})
    );
    let names: Vec<_> = lines[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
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
            "list_ais",
            "team_run",
            "run_status",
            "run_logs",
            "run_cancel",
            "doctor"
        ]
    );
    let ais: Value =
        serde_json::from_str(lines[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(ais.as_array().unwrap().len(), 5);
    assert_eq!(lines[3]["error"]["code"], -32601);
    assert_eq!(lines[4]["error"]["code"], -32700);
    assert!(!fixture.0.join("state").exists());
}

#[test]
fn mcp_can_cancel_a_running_ask_without_replying_to_it() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    let fixture = Fixture::new();
    let fake = fixture.0.join("bin/claude");
    fs::write(&fake, "#!/bin/sh\n: > agent-ready\nexec /bin/sleep 30\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = fixture
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
    let (responses, inbox) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in output.lines() {
            if responses
                .send(serde_json::from_str::<Value>(&line.unwrap()).unwrap())
                .is_err()
            {
                break;
            }
        }
    });
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":"sleeping","method":"tools/call",
        "params":{"name":"ask_claude","arguments":{"prompt":"Test cancellation","auto":"safe","timeout":20}}})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let ready = fixture.0.join("project/agent-ready");
    while !ready.exists() {
        assert!(Instant::now() < deadline, "fake agent did not start");
        thread::sleep(Duration::from_millis(20));
    }
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":2,"method":"ping"})).unwrap();
    let ping = inbox.recv_timeout(Duration::from_secs(4)).unwrap();
    assert_eq!(ping["id"], 2);
    assert_eq!(ping["result"], json!({}));

    writeln!(input, "{}", json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"sleeping"}})).unwrap();
    let state = fixture.0.join("state/rainbow");
    let deadline = Instant::now() + Duration::from_secs(7);
    loop {
        let store = rainbow_store::Store::open_readonly(&state).unwrap();
        let runs = store.list_runs(1).unwrap();
        assert_eq!(runs.len(), 1);
        if runs[0].status == rainbow_types::RunStatus::Cancelled {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "MCP cancellation did not reach the run"
        );
        thread::sleep(Duration::from_millis(30));
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    reader.join().unwrap();
    assert!(
        inbox.try_recv().is_err(),
        "received a response for the cancelled request"
    );
}

#[test]
fn agents_are_launched_safe_unless_full_is_asked_for() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let bin = fixture.0.join("bin");
    let project = fixture.0.join("project");
    let agent = bin.join("claude");
    fs::write(
        &agent,
        "#!/bin/sh\ncase \"$*\" in *--dangerously-skip-permissions*) r=full;; *acceptEdits*) r=safe;; *) r=none;; esac\nprintf '{\"result\":\"%s\",\"session_id\":\"s\"}' \"$r\"\n",
    )
    .unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
    let project = project.to_str().unwrap();
    let ask = |extra: &[&str]| {
        let mut args = vec!["ask", "claude", "--json", "--dir", project];
        args.extend(extra);
        args.extend(["--", "goal"]);
        let out = fixture.command().args(args).output().unwrap();
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        reply["data"]["text"].as_str().unwrap().to_owned()
    };
    assert_eq!(ask(&[]), "safe");
    assert_eq!(ask(&["--auto", "full"]), "full");

    let relay = fixture.parse(
        &["relay", "--dry-run", "--json", "--dir", project, "goal"],
        true,
    );
    let args = relay["data"]["args"].to_string();
    assert!(args.contains("acceptEdits") && !args.contains("--dangerously"));

    let mut child = fixture
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let call = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ask_claude","arguments":{"prompt":"goal","cwd":project}}});
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(input, "{call}").unwrap();
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take().unwrap()));
    lines.next().unwrap().unwrap();
    let reply: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    drop(input);
    assert!(child.wait().unwrap().success());
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap()["text"], "safe");
}
