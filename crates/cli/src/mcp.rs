use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread::{self, Scope};

use rainbow_types::{
    ASK_TIMEOUT_SEC, Auto, CancelFlag, ContractError as E, DEFAULT_TIMEOUT_SEC, Kind, MCP_PROTOCOL,
    NAME, RELAY_AGREE_DEFAULT, RELAY_ROUNDS_MCP, RelayMode, SUPPORTED_PROTOCOLS, VERSION,
    strip_ansi,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::service::{self as svc, Result, invalid};

const MAX_WORKERS: usize = 16;
const MAX_LINE: u64 = 4 * 1024 * 1024;

struct Session {
    // Final response and cancellation are serialized by this lock. Once cancelled, an
    // entry remains reserved until its worker exits, so its ID cannot alias another call.
    pending: Mutex<HashMap<String, PendingCall>>,
    teams: Mutex<HashMap<String, CancelFlag>>,
}

struct PendingCall {
    flag: CancelFlag,
    suppress_response: bool,
}

impl PendingCall {
    fn cancel(&mut self) {
        self.suppress_response = true;
        self.flag.cancel();
    }
}

pub fn serve() -> Result<()> {
    let session = Session {
        pending: Mutex::default(),
        teams: Mutex::default(),
    };
    thread::scope(|scope| {
        let result = read_loop(scope, &session, io::stdin().lock());
        for call in session
            .pending
            .lock()
            .expect("MCP pending lock")
            .values_mut()
        {
            call.cancel();
        }
        for flag in session.teams.lock().expect("MCP teams lock").values() {
            flag.cancel();
        }
        result
    })
}

fn read_loop<'scope>(
    scope: &'scope Scope<'scope, '_>,
    session: &'scope Session,
    mut input: impl BufRead,
) -> Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = std::io::Read::take(&mut input, MAX_LINE + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| E::Io("Could not read MCP input".into()))?;
        if n == 0 {
            break;
        }
        if n as u64 > MAX_LINE {
            write_message(&rpc_error(Value::Null, -32700, "Message too large"))?;
            break;
        }
        let message = match serde_json::from_slice(&line) {
            Ok(message) => message,
            Err(_) => {
                write_message(&rpc_error(Value::Null, -32700, "Parse error"))?;
                continue;
            }
        };
        dispatch(scope, session, message)?;
    }
    Ok(())
}

fn dispatch<'scope>(
    scope: &'scope Scope<'scope, '_>,
    session: &'scope Session,
    message: Value,
) -> Result<()> {
    let Some(object) = message.as_object() else {
        return write_message(&rpc_error(Value::Null, -32600, "Invalid request"));
    };
    let id = object.get("id").cloned();
    let Some(method) = object
        .get("method")
        .and_then(Value::as_str)
        .filter(|_| object.get("jsonrpc").and_then(Value::as_str) == Some("2.0"))
    else {
        return write_message(&rpc_error(
            id.filter(valid_id).unwrap_or(Value::Null),
            -32600,
            "Invalid request",
        ));
    };
    let params = object.get("params");
    let Some(id) = id else {
        if method == "notifications/cancelled" {
            cancel_request(session, params);
        }
        // All notifications, including notifications/initialized, get no reply.
        return Ok(());
    };
    if !valid_id(&id) {
        return write_message(&rpc_error(Value::Null, -32600, "Invalid request ID"));
    }
    if session
        .pending
        .lock()
        .expect("MCP pending lock")
        .contains_key(&id.to_string())
    {
        return write_message(&rpc_error(Value::Null, -32600, "Request ID already active"));
    }
    let response = match method {
        "initialize" => {
            let protocol = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .filter(|p| SUPPORTED_PROTOCOLS.contains(p))
                .unwrap_or(MCP_PROTOCOL);
            rpc_result(
                id,
                json!({"protocolVersion":protocol,
                "capabilities":{"tools":{"listChanged":false}},
                "serverInfo":{"name":NAME,"version":VERSION}}),
            )
        }
        "ping" => rpc_result(id, json!({})),
        "tools/list" => rpc_result(id, json!({"tools":tools()})),
        "tools/call" => {
            let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
                return write_message(&rpc_error(id, -32602, "Tool name is required"));
            };
            let args = params
                .and_then(|p| p.get("arguments"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !args.is_object() {
                return write_message(&rpc_error(id, -32602, "Tool arguments must be an object"));
            }
            let kind = name
                .strip_prefix("ask_")
                .and_then(Kind::parse)
                .filter(|k| name.strip_prefix("ask_") == Some(k.as_str()));
            if name == "rainbow_relay" || kind.is_some() {
                return start_work(scope, session, id, move |flag| {
                    if let Some(kind) = kind {
                        svc::ask(kind, decode(args)?, flag)
                    } else {
                        mcp_relay(decode(args)?, flag)
                    }
                });
            }
            let result = match name {
                "list_ais" | "doctor" if !args.as_object().is_some_and(|obj| obj.is_empty()) => {
                    Err(invalid("This tool accepts no arguments"))
                }
                "list_ais" => Ok(svc::list_ais()),
                "doctor" => Ok(svc::doctor()),
                "run_status" => decode::<RunId>(args).and_then(|p| svc::run_status(&p.run_id)),
                "run_logs" => decode::<RunLogs>(args).and_then(|p| {
                    svc::run_logs(
                        &p.run_id,
                        i64::try_from(p.after).map_err(|_| invalid("Invalid event cursor"))?,
                    )
                }),
                "run_cancel" => decode::<RunId>(args).and_then(|p| svc::run_cancel(&p.run_id)),
                "team_run" => {
                    decode::<TeamSource>(args).and_then(|p| start_team(scope, session, p))
                }
                _ => Err(invalid("Unknown tool")),
            };
            tool_response(id, result)
        }
        _ => rpc_error(id, -32601, "Method not found"),
    };
    write_message(&response)
}

fn valid_id(id: &Value) -> bool {
    id.is_string() || id.is_i64() || id.is_u64()
}

fn cancel_request(session: &Session, params: Option<&Value>) {
    let Some(request) = params
        .and_then(|p| p.get("requestId"))
        .filter(|id| valid_id(id))
    else {
        return;
    };
    let mut lock = session.pending.lock().expect("MCP pending lock");
    if let Some(call) = lock
        .get_mut(&request.to_string())
        .filter(|call| !call.suppress_response)
    {
        call.cancel();
        if let Some(reason) = params.and_then(|p| p.get("reason")).and_then(Value::as_str) {
            let reason: String = strip_ansi(reason)
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect();
            if !reason.is_empty() {
                eprintln!("MCP request cancelled: {reason}");
            }
        }
    }
}

fn worker_limit() -> E {
    E::Io("Too many concurrent MCP calls".into())
}

fn start_work<'scope>(
    scope: &'scope Scope<'scope, '_>,
    session: &'scope Session,
    id: Value,
    body: impl FnOnce(CancelFlag) -> Result<Value> + Send + 'scope,
) -> Result<()> {
    let key = id.to_string();
    let flag = CancelFlag::new();
    let mut pending = session.pending.lock().expect("MCP pending lock");
    if pending.len() + session.teams.lock().expect("MCP teams lock").len() >= MAX_WORKERS {
        return write_message(&tool_response(id, Err(worker_limit())));
    }
    pending.insert(
        key.clone(),
        PendingCall {
            flag: flag.clone(),
            suppress_response: false,
        },
    );
    drop(pending);
    let failed_id = id.clone();
    let failed_key = key.clone();
    let started = thread::Builder::new()
        .name("rainbow-mcp-call".into())
        .spawn_scoped(scope, move || {
            let result = body(flag);
            let mut pending = session.pending.lock().expect("MCP pending lock");
            if pending
                .get(&key)
                .is_some_and(|call| !call.suppress_response)
            {
                // A closed output pipe cannot receive a response. EOF cancels remaining work.
                let _ = write_message(&tool_response(id, result));
            }
            pending.remove(&key);
        });
    if started.is_err() {
        session
            .pending
            .lock()
            .expect("MCP pending lock")
            .remove(&failed_key);
        return write_message(&tool_response(
            failed_id,
            Err(E::Io("Could not start MCP worker".into())),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamSource {
    path: Option<PathBuf>,
    toml: Option<String>,
}

fn start_team<'scope>(
    scope: &'scope Scope<'scope, '_>,
    session: &'scope Session,
    source: TeamSource,
) -> Result<Value> {
    if session.pending.lock().expect("MCP pending lock").len()
        + session.teams.lock().expect("MCP teams lock").len()
        >= MAX_WORKERS
    {
        return Err(worker_limit());
    }
    let source = match (source.path, source.toml) {
        (Some(path), None) => svc::file_text(&path)?,
        (None, Some(toml)) => toml,
        _ => return Err(E::BadTeam("Provide exactly one of path or toml".into())),
    };
    let flag = CancelFlag::new();
    let input = svc::make_team(&source, flag.clone())?;
    let id = input.run_id.clone();
    session
        .teams
        .lock()
        .expect("MCP teams lock")
        .insert(id.clone(), flag);
    let worker_id = id.clone();
    // On thread creation failure the input remains available so the run can be finalized.
    let cell = std::sync::Arc::new(Mutex::new(Some(input)));
    let cell_for_worker = cell.clone();
    let started = thread::Builder::new()
        .name("rainbow-mcp-team".into())
        .spawn_scoped(scope, move || {
            let input = cell_for_worker
                .lock()
                .expect("MCP team input lock")
                .take()
                .expect("MCP team input present");
            let _ = svc::execute_team(input);
            session
                .teams
                .lock()
                .expect("MCP teams lock")
                .remove(&worker_id);
        });
    if started.is_err() {
        session.teams.lock().expect("MCP teams lock").remove(&id);
        let error = E::Io("Could not start team worker".into());
        let input = cell
            .lock()
            .expect("MCP team input lock")
            .take()
            .expect("MCP team input present");
        svc::abort_team(&input, &error)?;
        return Err(error);
    }
    Ok(json!({"run_id":id,"status":"running"}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunId {
    run_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunLogs {
    run_id: String,
    #[serde(default)]
    after: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct McpRelay {
    goal: String,
    agents: Option<Vec<Kind>>,
    mode: Option<RelayMode>,
    rounds: Option<u32>,
    agree: Option<u32>,
    cwd: Option<PathBuf>,
    auto: Option<Auto>,
    timeout: Option<u64>,
}

fn mcp_relay(params: McpRelay, flag: CancelFlag) -> Result<Value> {
    let mut input = svc::relay_options(params.rounds.unwrap_or(RELAY_ROUNDS_MCP));
    input.goal = params.goal;
    input.agents = svc::roster(
        params.agents.unwrap_or_else(svc::default_agents),
        &HashMap::new(),
        &HashMap::new(),
    )?;
    input.mode = params.mode.unwrap_or(input.mode);
    input.agree = params.agree.unwrap_or(input.agree);
    input.dir = params.cwd.unwrap_or(input.dir);
    input.auto = params.auto.unwrap_or(input.auto);
    input.timeout_sec = params.timeout.unwrap_or(input.timeout_sec);
    input.cancel = flag;
    svc::execute_relay(input, false)
}

fn decode<T: DeserializeOwned>(args: Value) -> Result<T> {
    serde_json::from_value(args).map_err(|e| invalid(format!("Invalid tool arguments: {e}")))
}

fn write_message(value: &Value) -> Result<()> {
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, value)
        .map_err(|_| E::Io("Could not write MCP output".into()))?;
    output
        .write_all(b"\n")
        .and_then(|_| output.flush())
        .map_err(|_| E::Io("Could not write MCP output".into()))
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

fn tool_response(id: Value, result: Result<Value>) -> Value {
    let (text, error) = match result {
        Ok(val) => (val.to_string(), false),
        Err(e) => (rainbow_types::error_json(&e), true),
    };
    rpc_result(
        id,
        json!({"content":[{"type":"text","text":text}],"isError":error}),
    )
}

fn tools() -> Vec<Value> {
    fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
        json!({"name":name,"description":description,"inputSchema":{
            "type":"object","properties":properties,"required":required,"additionalProperties":false}})
    }
    let auto = json!({"type":"string","enum":["full","safe"],"default":"full"});
    let ask_args = json!({"prompt":{"type":"string"},"cwd":{"type":"string"},
        "session":{"type":"string"},"model":{"type":"string"},"auto":auto,
        "timeout":{"type":"integer","minimum":0,"default":ASK_TIMEOUT_SEC},
        "pass":{"type":"array","items":{"type":"string"}}});
    let mut list = Kind::all()
        .into_iter()
        .map(|kind| {
            tool(
                &format!("ask_{}", kind.as_str()),
                &format!("Ask {} for a single turn.", kind.label()),
                ask_args.clone(),
                &["prompt"],
            )
        })
        .collect::<Vec<_>>();
    list.push(tool("rainbow_relay", "Relay a goal between local agents.", json!({
        "goal":{"type":"string"},"agents":{"type":"array","items":{"enum":Kind::all()},"default":svc::default_agents()},
        "mode":{"type":"string","enum":["pair","force","review"],"default":"pair"},"cwd":{"type":"string"},"auto":auto,
        "rounds":{"type":"integer","minimum":0,"default":RELAY_ROUNDS_MCP},"agree":{"type":"integer","minimum":0,"default":RELAY_AGREE_DEFAULT},
        "timeout":{"type":"integer","minimum":0,"default":DEFAULT_TIMEOUT_SEC}}), &["goal"]));
    list.push(tool(
        "list_ais",
        "List supported agents and their availability.",
        json!({}),
        &[],
    ));
    let mut team = tool(
        "team_run",
        "Start a task DAG from a TOML file or inline TOML.",
        json!({
        "path":{"type":"string"},"toml":{"type":"string"}}),
        &[],
    );
    team["inputSchema"]["oneOf"] = json!([{"required":["path"]},{"required":["toml"]}]);
    list.push(team);
    let run_id = json!({"type":"string"});
    list.push(tool(
        "run_status",
        "Read run and task status.",
        json!({"run_id":run_id}),
        &["run_id"],
    ));
    list.push(tool(
        "run_logs",
        "Read run events after a cursor.",
        json!({"run_id":run_id,"after":{"type":"integer","minimum":0,"default":0}}),
        &["run_id"],
    ));
    list.push(tool(
        "run_cancel",
        "Request cancellation of a run.",
        json!({"run_id":run_id}),
        &["run_id"],
    ));
    list.push(tool(
        "doctor",
        "Check installed agents and the parent client.",
        json!({}),
        &[],
    ));
    list
}
