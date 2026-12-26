//! The dashboard: a small HTTP server on the loopback interface and the page it serves.
//!
//! The page talks to one endpoint, `POST /api/call/TOOL`, which runs the same tools an
//! MCP client gets, and listens to one stream of events. What the tools may do when
//! the browser asks is the back end's decision, not this crate's.

mod http;
mod page;
mod token;

#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rainbow_types::{Error, Result, new_token, shutdown_requested, tokens_equal};
use serde_json::{Value, json};

/// Tabs and scripts that may be connected at once. Each open page holds one stream.
const MAX_CLIENTS: usize = 64;
const STREAM_POLL: Duration = Duration::from_millis(250);
const STREAM_PING: Duration = Duration::from_secs(15);
const STREAM_BATCH: u32 = 200;

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// `0` lets the system pick a free port.
    pub port: u16,
    /// The page may change things and run agents, not only look.
    pub control: bool,
    /// The page may also drive agents whose permission checks are off.
    pub allow_full: bool,
    /// Replace the stored access token, which locks out every address handed out before.
    pub new_token: bool,
}

/// One recorded event of a run, already encoded as a JSON object.
pub struct Event {
    pub id: i64,
    pub json: String,
}

/// What the dashboard shows and does. The server only carries requests to it.
pub trait Backend: Send + Sync + 'static {
    /// Run a tool. `None` when there is no tool of that name.
    fn call(&self, tool: &str, args: Value) -> Option<Result<Value>>;
    /// Events recorded after `cursor`, oldest first.
    fn events_after(&self, cursor: i64, limit: u32) -> Result<Vec<Event>>;
    fn last_event_id(&self) -> Result<i64>;
    /// A counter that moves when something changed that no event reports.
    fn revision(&self) -> Result<i64>;
}

/// Stops a server from another thread.
#[derive(Clone)]
pub struct Stopper(Arc<AtomicBool>);

impl Stopper {
    pub fn stop(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn stopped(&self) -> bool {
        self.0.load(Ordering::Acquire) || shutdown_requested()
    }
}

pub struct Server {
    listener: TcpListener,
    port: u16,
    token: String,
    options: Options,
    stop: Stopper,
}

struct Shared {
    backend: Arc<dyn Backend>,
    port: u16,
    token: String,
    options: Options,
    stop: Stopper,
}

impl Server {
    /// Listen on the loopback interface and load the access token from `state_dir`.
    pub fn bind(state_dir: &Path, options: &Options) -> Result<Self> {
        let token = token::load(state_dir, options.new_token)?;
        let wanted = SocketAddrV4::new(Ipv4Addr::LOCALHOST, options.port);
        let listener = TcpListener::bind(wanted).map_err(|error| {
            Error::Io(match error.kind() {
                io::ErrorKind::AddrInUse => format!(
                    "Port {} is taken. Is a dashboard running already? Pick another with --port.",
                    options.port
                ),
                kind => format!("Could not listen on {wanted}: {kind}"),
            })
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| {
                Error::Io(format!(
                    "Could not read the listening address: {}",
                    e.kind()
                ))
            })?
            .port();
        Ok(Self {
            listener,
            port,
            token,
            options: *options,
            stop: Stopper(Arc::default()),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The address to open in a browser. It carries the access token.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/?token={}", self.port, self.token)
    }

    pub fn stopper(&self) -> Stopper {
        self.stop.clone()
    }

    /// Answer requests until the process is asked to stop or the stopper is used.
    pub fn serve(self, backend: Arc<dyn Backend>) -> Result<()> {
        let shared = Arc::new(Shared {
            backend,
            port: self.port,
            token: self.token,
            options: self.options,
            stop: self.stop.clone(),
        });
        // `accept` does not return when a signal arrives, so a watcher knocks on the
        // door once it is time to stop.
        let stop = self.stop.clone();
        let port = self.port;
        let watcher = thread::Builder::new()
            .name("rainbow-web-stop".into())
            .spawn(move || {
                while !stop.stopped() {
                    thread::sleep(Duration::from_millis(200));
                }
                drop(TcpStream::connect((Ipv4Addr::LOCALHOST, port)));
            })
            .map_err(|e| Error::Io(format!("Could not start the dashboard: {}", e.kind())))?;
        let clients = Arc::new(AtomicUsize::new(0));
        for incoming in self.listener.incoming() {
            if self.stop.stopped() {
                break;
            }
            let Ok(stream) = incoming else {
                // Out of descriptors, or a peer that left already: neither ends the server.
                thread::sleep(Duration::from_millis(50));
                continue;
            };
            if clients.fetch_add(1, Ordering::AcqRel) >= MAX_CLIENTS {
                clients.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            let guard = Client(clients.clone());
            let shared = shared.clone();
            let spawned = thread::Builder::new()
                .name("rainbow-web-client".into())
                .spawn(move || {
                    let _guard = guard;
                    // A peer that hangs up mid-answer is its own business.
                    let _ = shared.handle(stream);
                });
            // Without a thread the connection is dropped, and the browser tries again.
            drop(spawned);
        }
        let _ = watcher.join();
        Ok(())
    }
}

/// Counts one connection for as long as it is being served.
struct Client(Arc<AtomicUsize>);

impl Drop for Client {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The HTTP status that matches an error from a tool.
fn status_of(error: &Error) -> &'static str {
    match error {
        Error::Forbidden(_) => http::FORBIDDEN,
        Error::NotFound(_) => http::NOT_FOUND,
        Error::Ambiguous(_)
        | Error::Exists(_)
        | Error::Busy(_)
        | Error::RoomClosed(_)
        | Error::AgentMissing(_) => http::CONFLICT,
        Error::AgentFailed { .. }
        | Error::AgentError(_)
        | Error::EmptyReply
        | Error::Parse(_)
        | Error::Cancelled
        | Error::Timeout
        | Error::Io(_) => http::FAILED,
        _ => http::BAD_REQUEST,
    }
}

fn refusal(code: &str, message: &str) -> Value {
    json!({"ok": false, "error": {"code": code, "message": message}})
}

impl Shared {
    fn names_this_server(&self, host: &str) -> bool {
        [
            format!("127.0.0.1:{}", self.port),
            format!("localhost:{}", self.port),
        ]
        .iter()
        .any(|name| name == host)
    }

    fn authorized(&self, given: Option<&str>) -> bool {
        given.is_some_and(|given| tokens_equal(given.as_bytes(), self.token.as_bytes()))
    }

    fn handle(&self, mut stream: TcpStream) -> io::Result<()> {
        let request = match http::read(&mut stream) {
            Ok(request) => request,
            Err(Some(status)) => return http::plain(&mut stream, status),
            Err(None) => return Ok(()),
        };
        // A page on another site can make a browser connect here under a name of its
        // own choosing. Only this server's own names are answered.
        if !request
            .host
            .as_deref()
            .is_some_and(|host| self.names_this_server(host))
        {
            return http::plain(&mut stream, http::BAD_REQUEST);
        }
        let api = request.path.starts_with("/api/");
        let denied = |stream: &mut TcpStream| {
            if api {
                let body = refusal("unauthorized", "The access token is missing or wrong");
                http::json(stream, http::UNAUTHORIZED, &body)
            } else {
                let nonce = new_token().map_err(io::Error::other)?;
                http::respond(
                    stream,
                    http::UNAUTHORIZED,
                    "text/html; charset=utf-8",
                    Some(&page::policy(&nonce)),
                    page::locked(&nonce).as_bytes(),
                )
            }
        };
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/") => {
                if !self.authorized(request.bearer().or(request.query("token"))) {
                    return denied(&mut stream);
                }
                let nonce = new_token().map_err(io::Error::other)?;
                http::respond(
                    &mut stream,
                    http::OK,
                    "text/html; charset=utf-8",
                    Some(&page::policy(&nonce)),
                    page::render(&nonce, &self.options).as_bytes(),
                )
            }
            ("GET", "/api/events") => {
                // A browser's EventSource cannot send a header, so the token may ride
                // in the address here.
                if !self.authorized(request.bearer().or(request.query("token"))) {
                    return denied(&mut stream);
                }
                let asked = request.last_event_id.as_deref().or(request.query("after"));
                let cursor = match asked.map(str::parse::<i64>) {
                    None => None,
                    Some(Ok(cursor)) if cursor >= 0 => Some(cursor),
                    Some(_) => return http::plain(&mut stream, http::BAD_REQUEST),
                };
                self.stream(stream, cursor)
            }
            ("POST", path) if path.starts_with("/api/call/") => {
                // Calls take the token in a header only: nothing a page on another
                // site can make a browser send on its own.
                if !self.authorized(request.bearer()) {
                    return denied(&mut stream);
                }
                if request.origin.as_deref().is_some_and(|origin| {
                    !origin
                        .strip_prefix("http://")
                        .is_some_and(|host| self.names_this_server(host))
                }) {
                    let body = refusal("forbidden", "Calls from another site are refused");
                    return http::json(&mut stream, http::FORBIDDEN, &body);
                }
                let json_body = request.content_type.as_deref().is_some_and(|kind| {
                    kind.split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .eq_ignore_ascii_case("application/json")
                });
                if !json_body {
                    let body = refusal("usage", "Send the arguments as application/json");
                    return http::json(&mut stream, http::WRONG_TYPE, &body);
                }
                let (status, body) = self.call(&path["/api/call/".len()..], &request.body);
                http::json(&mut stream, status, &body)
            }
            ("GET" | "POST", _) if self.authorized(request.bearer().or(request.query("token"))) => {
                http::plain(&mut stream, http::NOT_FOUND)
            }
            ("GET" | "POST", _) => denied(&mut stream),
            _ => http::plain(&mut stream, http::NOT_ALLOWED),
        }
    }

    fn call(&self, tool: &str, body: &[u8]) -> (&'static str, Value) {
        let args = if body.iter().all(u8::is_ascii_whitespace) {
            Ok(json!({}))
        } else {
            serde_json::from_slice::<Value>(body)
        };
        let args = match args {
            Ok(args) if args.is_object() => args,
            _ => {
                return (
                    http::BAD_REQUEST,
                    refusal("usage", "The arguments are a JSON object"),
                );
            }
        };
        match self.backend.call(tool, args) {
            None => (
                http::NOT_FOUND,
                refusal("not_found", &format!("Unknown tool: {tool}")),
            ),
            Some(Ok(data)) => (http::OK, json!({"ok": true, "data": data})),
            Some(Err(error)) => (status_of(&error), refusal(error.code(), &error.to_string())),
        }
    }

    /// Send what happens, as it happens: `rainbow` for each event of a run, `change`
    /// when rooms, members or model settings moved.
    fn stream(&self, mut stream: TcpStream, cursor: Option<i64>) -> io::Result<()> {
        let failed = |error: Error| io::Error::other(error.to_string());
        let mut cursor = match cursor {
            Some(cursor) => cursor,
            None => self.backend.last_event_id().map_err(failed)?,
        };
        let mut revision = self.backend.revision().map_err(failed)?;
        http::open_stream(&mut stream)?;
        write!(
            stream,
            "event: hello\ndata: {}\n\n",
            json!({"last_event_id": cursor, "revision": revision})
        )?;
        stream.flush()?;
        let mut said = Instant::now();
        while !self.stop.stopped() {
            let batch = self
                .backend
                .events_after(cursor, STREAM_BATCH)
                .map_err(failed)?;
            let full = batch.len() as u32 == STREAM_BATCH;
            let mut wrote = !batch.is_empty();
            for event in batch {
                write!(
                    stream,
                    "id: {}\nevent: rainbow\ndata: {}\n\n",
                    event.id, event.json
                )?;
                cursor = event.id;
            }
            let now = self.backend.revision().map_err(failed)?;
            if now != revision {
                revision = now;
                write!(
                    stream,
                    "event: change\ndata: {}\n\n",
                    json!({"revision": revision})
                )?;
                wrote = true;
            }
            if wrote {
                said = Instant::now();
            } else if said.elapsed() >= STREAM_PING {
                // Keeps the connection alive, and finds out when the page is gone.
                stream.write_all(b": ping\n\n")?;
                said = Instant::now();
            }
            stream.flush()?;
            if !full {
                thread::sleep(STREAM_POLL);
            }
        }
        Ok(())
    }
}
