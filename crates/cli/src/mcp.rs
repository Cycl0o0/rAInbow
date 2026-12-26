//! The MCP server on standard input and output.
//!
//! Two generations of the protocol are served side by side, as the 2026-07-28 revision
//! allows. A client that opens with `initialize` gets the handshake of the revisions up
//! to 2025-11-25. A request that carries its protocol version in `_meta` is answered
//! statelessly, the way 2026-07-28 works. The tools are the same either way.
use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rainbow_types::{CancelFlag, Result, VERSION, request_shutdown, shutdown_requested};
use serde_json::{Value, json};

use crate::app::{App, Call, Caller};
use crate::cli::error_value;
use crate::follow::{Follower, headline};
use crate::signals::INTERRUPTED;
use crate::tools;

/// Revisions served statelessly, newest first.
const MODERN: &[&str] = &["2026-07-28"];
/// Revisions served after an `initialize` handshake, newest first.
const LEGACY: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const UNSUPPORTED_VERSION: i64 = -32022;

/// The longest message read from a client.
const MESSAGE_LIMIT: u64 = 16 * 1024 * 1024;
/// How long a client may keep the tool list before asking again, in milliseconds.
/// Titles change when a default model does.
const TOOLS_TTL_MS: u64 = 60_000;
const DISCOVER_TTL_MS: u64 = 3_600_000;
/// How long calls get to wind down after a signal before the process leaves anyway.
const WIND_DOWN: Duration = Duration::from_secs(10);

const INSTRUCTIONS: &str = "rAInbow runs the coding agents installed on this machine: Claude Code, Codex, \
Antigravity, Grok and OpenCode. ask_claude, ask_codex, ask_agy, ask_grok and ask_opencode put one \
question to one agent; each tool's title names the model it runs and `model` picks another. \
rainbow_relay lets agents take turns on a goal until they sign off. team_run runs a team file of \
tasks that depend on each other. council_run puts a motion to agents that each speak for a role \
and vote on the chair's proposal. The room_* tools keep a standing group of agents around one \
transcript. Long work returns a run_id at once when called with wait=false; follow it with \
run_status, run_logs and run_wait, and stop it with run_cancel. Agents work in `cwd`, never in \
the home directory or the file system root. auto=safe starts each agent in its own edit-only \
mode, which is not a sandbox; auto=full turns its permission checks off.";

/// Every protocol revision this server speaks, newest first.
pub fn protocols() -> impl Iterator<Item = &'static str> {
    MODERN.iter().chain(LEGACY).copied()
}

fn success(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn failure(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut error = json!({"code": code, "message": message});
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

/// What a tool returned, as `tools/call` reports it. A tool that fails is a result with
/// `isError`, so that the model on the other side can read why and try again.
fn tool_result(outcome: Result<Value>, modern: bool) -> Value {
    let (value, failed) = match outcome {
        Ok(value) => (value, false),
        Err(error) => (json!({"ok": false, "error": error_value(&error)}), true),
    };
    let mut result = json!({
        "content": [{"type": "text", "text": value.to_string()}],
        "isError": failed,
    });
    // Before 2026-07-28 structured content had to be an object.
    if modern || value.is_object() {
        result["structuredContent"] = value;
    }
    if modern {
        result["resultType"] = json!("complete");
    }
    result
}

/// What to do with one message from the client.
enum Routed {
    /// Nothing to answer: a notification, or a reply to a request this server never made.
    Silent,
    Answer(Value),
    /// A tool call, which can take as long as an agent does.
    Call(ToolCall),
}

struct ToolCall {
    id: Value,
    modern: bool,
    name: String,
    args: Value,
    /// The client's token for progress reports, when it wants them.
    progress: Option<Value>,
}

struct Server {
    app: Arc<App>,
    out: Mutex<io::Stdout>,
    /// How to stop each call that is still running, by request ID.
    pending: Mutex<HashMap<String, CancelFlag>>,
    workers: Mutex<Vec<JoinHandle<()>>>,
    /// The client closed its end, as opposed to a signal asking this process to stop.
    closed: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    fn send(&self, message: &Value) {
        let mut out = lock(&self.out);
        let written = writeln!(out, "{message}").and_then(|()| out.flush());
        if written.is_err() {
            // Nobody is listening any more.
            request_shutdown();
        }
    }

    fn discover() -> Value {
        json!({
            "resultType": "complete",
            "supportedVersions": MODERN,
            "capabilities": {"tools": {}},
            "instructions": INSTRUCTIONS,
            "_meta": {SERVER_INFO_KEY: {"name": "rainbow", "title": "rAInbow", "version": VERSION}},
            "ttlMs": DISCOVER_TTL_MS,
            "cacheScope": "public",
        })
    }

    fn initialize(params: &Value) -> Value {
        // The client's revision if this server speaks it, else the newest it does;
        // the client then decides whether it can go on.
        let requested = params["protocolVersion"].as_str().unwrap_or_default();
        let version = LEGACY
            .iter()
            .find(|version| **version == requested)
            .unwrap_or(&LEGACY[0]);
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "rainbow", "title": "rAInbow", "version": VERSION},
            "instructions": INSTRUCTIONS,
        })
    }

    fn tool_list(&self, modern: bool) -> Result<Value> {
        let tools: Vec<Value> = tools::all(&self.app.catalog()?)
            .iter()
            .map(tools::Tool::definition)
            .collect();
        Ok(if modern {
            // Private: the titles carry the model defaults of this machine's user.
            json!({
                "tools": tools,
                "resultType": "complete",
                "ttlMs": TOOLS_TTL_MS,
                "cacheScope": "private",
            })
        } else {
            json!({"tools": tools})
        })
    }

    fn route(&self, message: &Value) -> Routed {
        let invalid = |why: &str| Routed::Answer(failure(Value::Null, INVALID_REQUEST, why, None));
        let Some(object) = message.as_object() else {
            return invalid("A message must be a JSON object");
        };
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            return if object.contains_key("result") || object.contains_key("error") {
                Routed::Silent
            } else {
                invalid("A request needs a method")
            };
        };
        let params = object.get("params").unwrap_or(&Value::Null);
        let id = match object.get("id") {
            None => {
                self.notified(method, params);
                return Routed::Silent;
            }
            Some(id) if id.is_string() || id.is_number() => id.clone(),
            Some(_) => return invalid("A request ID is a string or a number"),
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Routed::Answer(failure(
                id,
                INVALID_REQUEST,
                "Not a JSON-RPC 2.0 request",
                None,
            ));
        }

        let meta = &params["_meta"];
        let version = meta.get(VERSION_KEY);
        let modern = version.is_some() || method == "server/discover";
        if let Some(version) = version {
            if !version.as_str().is_some_and(|v| MODERN.contains(&v)) {
                return Routed::Answer(failure(
                    id,
                    UNSUPPORTED_VERSION,
                    "Unsupported protocol version",
                    Some(json!({"supported": MODERN, "requested": version})),
                ));
            }
            if method != "server/discover" && !meta[CAPABILITIES_KEY].is_object() {
                return Routed::Answer(failure(
                    id,
                    INVALID_PARAMS,
                    &format!(
                        "The request names no client capabilities in _meta.\"{CAPABILITIES_KEY}\""
                    ),
                    None,
                ));
            }
        }
        match (method, modern) {
            ("server/discover", _) => Routed::Answer(success(id, Self::discover())),
            ("initialize", false) => Routed::Answer(success(id, Self::initialize(params))),
            ("ping", false) => Routed::Answer(success(id, json!({}))),
            ("tools/list", _) => Routed::Answer(match self.tool_list(modern) {
                Ok(list) => success(id, list),
                Err(error) => failure(id, INTERNAL_ERROR, &error.to_string(), None),
            }),
            ("tools/call", _) => {
                let bad =
                    |why: &str| Routed::Answer(failure(id.clone(), INVALID_PARAMS, why, None));
                let Some(name) = params["name"].as_str() else {
                    return bad("tools/call needs the name of a tool");
                };
                if !tools::exists(name) {
                    return bad(&format!("Unknown tool: {name}"));
                }
                let args = match &params["arguments"] {
                    Value::Null => json!({}),
                    args @ Value::Object(_) => args.clone(),
                    _ => return bad("The arguments of a tool are a JSON object"),
                };
                Routed::Call(ToolCall {
                    id,
                    modern,
                    name: name.to_owned(),
                    args,
                    progress: Some(meta["progressToken"].clone())
                        .filter(|token| token.is_string() || token.is_number()),
                })
            }
            _ => Routed::Answer(failure(
                id,
                METHOD_NOT_FOUND,
                &format!("Method not found: {method}"),
                None,
            )),
        }
    }

    fn notified(&self, method: &str, params: &Value) {
        if method == "notifications/cancelled"
            && let Some(cancel) = lock(&self.pending).remove(&params["requestId"].to_string())
        {
            // Out of the table, so the call that winds down now is not answered.
            cancel.cancel();
        }
    }

    /// Run a tool and say how it went. With a progress token, the client hears what
    /// the run is doing while it waits.
    fn run_tool(self: &Arc<Self>, call: &ToolCall, cancel: CancelFlag) -> Value {
        let follower = Follower::default();
        let started = |run_id: &str| {
            let Some(token) = call.progress.clone() else {
                return;
            };
            if let Ok(store) = self.app.store()
                && let Ok(catalog) = store.catalog()
            {
                let server = self.clone();
                let mut step = 0u64;
                follower.start(store, run_id, move |event| {
                    if let Some(message) = headline(&catalog, event) {
                        step += 1;
                        server.send(&json!({
                            "jsonrpc": "2.0",
                            "method": "notifications/progress",
                            "params": {"progressToken": token, "progress": step, "message": message},
                        }));
                    }
                });
            }
        };
        let outcome = tools::call(
            &Call {
                app: &self.app,
                caller: Caller::Mcp,
                cancel,
                started: &started,
            },
            &call.name,
            call.args.clone(),
        );
        // Progress belongs to a request that is still open, so it ends before the answer.
        follower.finish();
        tool_result(outcome, call.modern)
    }

    /// Run a tool call on a thread of its own, so that the client can cancel it and
    /// make other calls meanwhile.
    fn spawn(self: &Arc<Self>, call: ToolCall) {
        let key = call.id.to_string();
        let cancel = CancelFlag::new();
        lock(&self.pending).insert(key.clone(), cancel.clone());
        let server = self.clone();
        let id = call.id.clone();
        let worker = thread::Builder::new()
            .name("rainbow-mcp-call".into())
            .spawn(move || {
                let result = server.run_tool(&call, cancel);
                if lock(&server.pending).remove(&key).is_some() {
                    server.send(&success(call.id, result));
                }
            });
        match worker {
            Ok(worker) => {
                let mut workers = lock(&self.workers);
                workers.retain(|worker| !worker.is_finished());
                workers.push(worker);
            }
            Err(error) => {
                lock(&self.pending).remove(&id.to_string());
                self.send(&failure(
                    id,
                    INTERNAL_ERROR,
                    &format!("Could not start the call: {}", error.kind()),
                    None,
                ));
            }
        }
    }

    fn receive(self: &Arc<Self>, message: Value) {
        match message {
            Value::Array(batch) if batch.is_empty() => {
                self.send(&failure(
                    Value::Null,
                    INVALID_REQUEST,
                    "An empty batch",
                    None,
                ));
            }
            // Revision 2025-03-26 let a client send several messages as one array and
            // expects the answers as one array. They are worked through in order.
            Value::Array(batch) => {
                let answers: Vec<Value> = batch
                    .iter()
                    .filter_map(|message| match self.route(message) {
                        Routed::Silent => None,
                        Routed::Answer(answer) => Some(answer),
                        Routed::Call(call) => {
                            let result = self.run_tool(&call, CancelFlag::new());
                            Some(success(call.id, result))
                        }
                    })
                    .collect();
                if !answers.is_empty() {
                    self.send(&Value::Array(answers));
                }
            }
            message => match self.route(&message) {
                Routed::Silent => {}
                Routed::Answer(answer) => self.send(&answer),
                Routed::Call(call) => self.spawn(call),
            },
        }
    }

    fn working(&self) -> bool {
        lock(&self.workers)
            .iter()
            .any(|worker| !worker.is_finished())
    }

    /// A read from standard input is not interrupted by a signal, so someone else has
    /// to notice the request to stop: let the calls wind down, then leave.
    fn watch_for_signals(self: &Arc<Self>) {
        let server = self.clone();
        let watcher = thread::Builder::new()
            .name("rainbow-mcp-signals".into())
            .spawn(move || {
                while !shutdown_requested() {
                    thread::sleep(Duration::from_millis(200));
                }
                if server.closed.load(Ordering::Acquire) {
                    return;
                }
                let deadline = Instant::now() + WIND_DOWN;
                while server.working() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(50));
                }
                std::process::exit(i32::from(INTERRUPTED));
            });
        // Without the watcher a signal still stops the agents; the process then leaves
        // when the client closes its end.
        drop(watcher);
    }
}

/// Read one line of at most `MESSAGE_LIMIT` bytes. `None` at the end of the input;
/// an empty line for one that was too long, which is skipped to its end.
fn read_message(input: &mut impl BufRead, line: &mut Vec<u8>) -> Option<bool> {
    line.clear();
    loop {
        match input
            .by_ref()
            .take(MESSAGE_LIMIT + 1)
            .read_until(b'\n', line)
        {
            Ok(0) => return None,
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    if line.len() as u64 <= MESSAGE_LIMIT || line.ends_with(b"\n") {
        return Some(true);
    }
    // Too long: drop the rest of the line without keeping it.
    loop {
        line.clear();
        match input.by_ref().take(MESSAGE_LIMIT).read_until(b'\n', line) {
            Ok(0) | Err(_) => break,
            Ok(_) if line.ends_with(b"\n") => break,
            Ok(_) => {}
        }
    }
    Some(false)
}

/// Serve MCP until the client closes standard input.
pub fn serve(app: &Arc<App>) -> Result<()> {
    let server = Arc::new(Server {
        app: app.clone(),
        out: Mutex::new(io::stdout()),
        pending: Mutex::default(),
        workers: Mutex::default(),
        closed: AtomicBool::new(false),
    });
    server.watch_for_signals();
    let mut input = io::stdin().lock();
    let mut line = Vec::new();
    while let Some(fits) = read_message(&mut input, &mut line) {
        if !fits {
            server.send(&failure(
                Value::Null,
                PARSE_ERROR,
                "The message is too long",
                None,
            ));
            continue;
        }
        let text = String::from_utf8_lossy(&line);
        if text.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(text.trim()) {
            Ok(message) => server.receive(message),
            Err(error) => server.send(&failure(
                Value::Null,
                PARSE_ERROR,
                &format!("Not JSON: {error}"),
                None,
            )),
        }
    }
    // The client is gone: stop what it started, and let every run record how it ended.
    server.closed.store(true, Ordering::Release);
    request_shutdown();
    let workers = std::mem::take(&mut *lock(&server.workers));
    for worker in workers {
        let _ = worker.join();
    }
    app.jobs().wait();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Arc<Server> {
        Arc::new(Server {
            app: App::at(std::env::temp_dir().join("rainbow-test-without-state")),
            out: Mutex::new(io::stdout()),
            pending: Mutex::default(),
            workers: Mutex::default(),
            closed: AtomicBool::new(false),
        })
    }

    fn answer(server: &Server, message: Value) -> Value {
        match server.route(&message) {
            Routed::Answer(answer) => answer,
            Routed::Silent => panic!("no answer to {message}"),
            Routed::Call(_) => panic!("{message} became a tool call"),
        }
    }

    fn modern(id: u32, method: &str, version: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {"_meta": {
            VERSION_KEY: version,
            CAPABILITIES_KEY: {},
        }}})
    }

    #[test]
    fn the_handshake_settles_on_a_revision_this_server_speaks() {
        let server = server();
        for (asked, given) in [
            ("2025-06-18", "2025-06-18"),
            ("2024-11-05", "2024-11-05"),
            ("2026-07-28", "2025-11-25"),
            ("1999-01-01", "2025-11-25"),
        ] {
            let reply = answer(
                &server,
                json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": asked}}),
            );
            assert_eq!(reply["result"]["protocolVersion"], given, "{asked}");
            assert_eq!(reply["result"]["serverInfo"]["name"], "rainbow");
        }
        let pong = answer(
            &server,
            json!({"jsonrpc": "2.0", "id": "a", "method": "ping"}),
        );
        assert_eq!(pong, json!({"jsonrpc": "2.0", "id": "a", "result": {}}));
        let list = answer(
            &server,
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        );
        assert_eq!(list["result"]["tools"][0]["name"], "ask_claude");
        assert!(list["result"].get("resultType").is_none());
    }

    #[test]
    fn stateless_requests_are_answered_by_their_own_revision() {
        let server = server();
        let found = answer(&server, modern(1, "server/discover", "2026-07-28"));
        let result = &found["result"];
        assert_eq!(result["supportedVersions"], json!(["2026-07-28"]));
        assert_eq!(result["resultType"], "complete");
        assert_eq!(result["_meta"][SERVER_INFO_KEY]["version"], VERSION);
        assert!(result["capabilities"]["tools"].is_object() && result["ttlMs"].is_u64());

        let list = answer(&server, modern(2, "tools/list", "2026-07-28"));
        assert_eq!(list["result"]["resultType"], "complete");
        assert_eq!(list["result"]["cacheScope"], "private");
        assert!(list["result"]["tools"].as_array().unwrap().len() > 20);

        let future = answer(&server, modern(3, "tools/list", "2027-01-01"));
        assert_eq!(future["error"]["code"], UNSUPPORTED_VERSION);
        assert_eq!(future["error"]["data"]["supported"], json!(["2026-07-28"]));
        assert_eq!(future["error"]["data"]["requested"], "2027-01-01");

        let bare = json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list", "params": {"_meta": {VERSION_KEY: "2026-07-28"}}});
        assert_eq!(answer(&server, bare)["error"]["code"], INVALID_PARAMS);
        // The handshake and ping are not part of the stateless revision.
        assert_eq!(
            answer(&server, modern(5, "ping", "2026-07-28"))["error"]["code"],
            METHOD_NOT_FOUND
        );
        assert_eq!(
            answer(&server, modern(6, "initialize", "2026-07-28"))["error"]["code"],
            METHOD_NOT_FOUND
        );
    }

    #[test]
    fn malformed_messages_get_the_matching_error() {
        let server = server();
        let code = |message: Value| answer(&server, message)["error"]["code"].as_i64().unwrap();
        assert_eq!(code(json!("hello")), INVALID_REQUEST);
        assert_eq!(code(json!({"jsonrpc": "2.0", "id": 1})), INVALID_REQUEST);
        assert_eq!(
            code(json!({"jsonrpc": "1.0", "id": 1, "method": "ping"})),
            INVALID_REQUEST
        );
        assert_eq!(
            code(json!({"jsonrpc": "2.0", "id": [1], "method": "ping"})),
            INVALID_REQUEST
        );
        assert_eq!(
            code(json!({"jsonrpc": "2.0", "id": 1, "method": "resources/list"})),
            METHOD_NOT_FOUND
        );
        let call = |params: Value| json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
        assert_eq!(code(call(json!({}))), INVALID_PARAMS);
        assert_eq!(code(call(json!({"name": "ask_gemini"}))), INVALID_PARAMS);
        assert_eq!(
            code(call(json!({"name": "doctor", "arguments": [1]}))),
            INVALID_PARAMS
        );
        // Notifications and replies to requests this server never made go unanswered.
        for quiet in [
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 9}}),
            json!({"jsonrpc": "2.0", "id": 3, "result": {}}),
        ] {
            assert!(matches!(server.route(&quiet), Routed::Silent), "{quiet}");
        }
    }

    #[test]
    fn tool_calls_carry_their_arguments_and_progress_token() {
        let server = server();
        let message = json!({"jsonrpc": "2.0", "id": "x", "method": "tools/call", "params": {
            "name": "list_ais",
            "_meta": {"progressToken": 7},
        }});
        let Routed::Call(call) = server.route(&message) else {
            panic!("not a call");
        };
        assert_eq!((call.name.as_str(), call.modern), ("list_ais", false));
        assert_eq!(
            (call.args.clone(), call.progress.clone()),
            (json!({}), Some(json!(7)))
        );

        let listed = server.run_tool(&call, CancelFlag::new());
        assert_eq!(listed["isError"], false);
        // An array is not structured content before 2026-07-28.
        assert!(listed.get("structuredContent").is_none());
        let text = listed["content"][0]["text"].as_str().unwrap();
        assert!(serde_json::from_str::<Value>(text).unwrap().is_array());

        let failed = tool_result(Err(rainbow_types::Error::MissingPrompt), true);
        assert_eq!(failed["isError"], true);
        assert_eq!(failed["resultType"], "complete");
        assert_eq!(
            failed["structuredContent"]["error"]["code"],
            "missing_prompt"
        );

        // A cancelled call is out of the table, so its worker stays quiet.
        let flag = CancelFlag::new();
        lock(&server.pending).insert("\"x\"".into(), flag.clone());
        server.notified("notifications/cancelled", &json!({"requestId": "x"}));
        assert!(flag.is_cancelled() && lock(&server.pending).is_empty());
    }

    #[test]
    fn long_lines_are_skipped_without_being_kept() {
        let mut input = io::Cursor::new(b"{}\n\n{\"a\":1}".to_vec());
        let mut line = Vec::new();
        assert_eq!(read_message(&mut input, &mut line), Some(true));
        assert_eq!(line, b"{}\n");
        assert_eq!(read_message(&mut input, &mut line), Some(true));
        assert_eq!(read_message(&mut input, &mut line), Some(true));
        assert_eq!(line, b"{\"a\":1}");
        assert_eq!(read_message(&mut input, &mut line), None);
    }
}
