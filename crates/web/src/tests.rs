use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rainbow_types::{Error, Result, TOKEN_FILENAME, new_id};
use serde_json::{Value, json};

use super::*;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("rainbow-web-{}", new_id().unwrap()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A back end with two tools and a log that tests append to.
#[derive(Default)]
struct Fake {
    events: Mutex<Vec<String>>,
    revision: AtomicI64,
}

impl Backend for Fake {
    fn call(&self, tool: &str, args: Value) -> Option<Result<Value>> {
        match tool {
            "echo" => Some(Ok(json!({"got": args}))),
            "locked" => Some(Err(Error::Forbidden("Not from here".into()))),
            "missing" => Some(Err(Error::not_found("Room nowhere"))),
            _ => None,
        }
    }

    fn events_after(&self, cursor: i64, limit: u32) -> Result<Vec<Event>> {
        let events = self.events.lock().unwrap();
        Ok(events
            .iter()
            .enumerate()
            .map(|(index, json)| Event {
                id: index as i64 + 1,
                json: json.clone(),
            })
            .filter(|event| event.id > cursor)
            .take(limit as usize)
            .collect())
    }

    fn last_event_id(&self) -> Result<i64> {
        Ok(self.events.lock().unwrap().len() as i64)
    }

    fn revision(&self) -> Result<i64> {
        Ok(self.revision.load(Ordering::SeqCst))
    }
}

struct Running {
    _dir: Dir,
    port: u16,
    token: String,
    backend: Arc<Fake>,
    stop: Stopper,
    thread: Option<thread::JoinHandle<()>>,
}

impl Running {
    fn start(options: Options) -> Self {
        let dir = Dir::new();
        let server = Server::bind(&dir.0, &options).unwrap();
        let backend = Arc::new(Fake::default());
        let (port, stop) = (server.port(), server.stopper());
        let token = server.url().rsplit_once('=').unwrap().1.to_owned();
        let served = backend.clone();
        let thread = thread::spawn(move || server.serve(served).unwrap());
        Self {
            _dir: dir,
            port,
            token,
            backend,
            stop,
            thread: Some(thread),
        }
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
    }

    /// Send a request as written and return the whole answer.
    fn raw(&self, request: &str) -> String {
        let mut stream = self.connect();
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    fn get(&self, target: &str, headers: &str) -> String {
        self.raw(&format!(
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{headers}\r\n",
            self.port
        ))
    }

    fn post(&self, target: &str, headers: &str, body: &str) -> String {
        self.raw(&format!(
            "POST {target} HTTP/1.1\r\nHost: localhost:{}\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            self.port,
            body.len()
        ))
    }

    fn bearer(&self) -> String {
        format!("Authorization: Bearer {}\r\n", self.token)
    }

    fn call(&self, tool: &str, body: &str) -> (String, Value) {
        let answer = self.post(
            &format!("/api/call/{tool}"),
            &format!("{}Content-Type: application/json\r\n", self.bearer()),
            body,
        );
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (
            head.lines().next().unwrap().to_owned(),
            serde_json::from_str(body).unwrap(),
        )
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn status(answer: &str) -> &str {
    answer.lines().next().unwrap_or_default()
}

#[test]
fn the_token_file_is_private_stable_and_replaceable() {
    let dir = Dir::new();
    let token = token::load(&dir.0, false).unwrap();
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    let file = dir.0.join(TOKEN_FILENAME);
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(token::load(&dir.0, false).unwrap(), token);
    let renewed = token::load(&dir.0, true).unwrap();
    assert_ne!(renewed, token);
    assert_eq!(token::load(&dir.0, false).unwrap(), renewed);

    // A damaged file is replaced, and its permissions are put right.
    fs::write(&file, "not a token").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let repaired = token::load(&dir.0, false).unwrap();
    assert_eq!(repaired.len(), 64);
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // A link in its place is not followed, and neither is a second name for the file.
    fs::remove_file(&file).unwrap();
    let elsewhere = dir.0.join("elsewhere");
    fs::write(&elsewhere, "").unwrap();
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    assert!(token::load(&dir.0, false).is_err());
    fs::remove_file(&file).unwrap();
    fs::hard_link(&elsewhere, &file).unwrap();
    assert!(token::load(&dir.0, false).is_err());
    assert_eq!(fs::read_to_string(&elsewhere).unwrap(), "");
}

#[test]
fn every_route_wants_the_token_and_this_servers_own_name() {
    let server = Running::start(Options::default());
    let token = &server.token;
    for target in [
        "/",
        "/api/events",
        "/api/call/echo",
        "/nothing",
        "/?token=wrong",
    ] {
        assert_eq!(
            status(&server.get(target, "")),
            "HTTP/1.1 401 Unauthorized",
            "{target}"
        );
    }
    let locked = server.get("/", "");
    assert!(locked.contains("rainbow web") && !locked.contains(token.as_str()));
    let refused = server.get("/api/events", "");
    assert!(refused.contains(r#""code":"unauthorized""#));

    let page = server.get(&format!("/?token={token}"), "");
    assert_eq!(status(&page), "HTTP/1.1 200 OK");
    assert!(page.contains("<title>rAInbow</title>") && page.contains("data-control=\"no\""));
    assert!(
        !page.contains(token.as_str()),
        "the page does not carry the token"
    );
    for header in [
        "Cache-Control: no-store",
        "Referrer-Policy: no-referrer",
        "X-Content-Type-Options: nosniff",
        "X-Frame-Options: DENY",
        "Connection: close",
    ] {
        assert!(page.contains(header), "{header}");
    }
    assert_eq!(
        status(&server.get("/", &server.bearer())),
        "HTTP/1.1 200 OK"
    );
    assert_eq!(
        status(&server.get("/nothing", &server.bearer())),
        "HTTP/1.1 404 Not Found"
    );

    // Another name for this address is how a page elsewhere would reach it.
    let renamed = format!("GET /?token={token} HTTP/1.1\r\nHost: example.invalid\r\n\r\n");
    assert_eq!(status(&server.raw(&renamed)), "HTTP/1.1 400 Bad Request");
    let unnamed = format!("GET /?token={token} HTTP/1.1\r\n\r\n");
    assert_eq!(status(&server.raw(&unnamed)), "HTTP/1.1 400 Bad Request");
    let twice = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{0}\r\nAuthorization: Bearer {token}\r\nAuthorization: Bearer {token}\r\n\r\n",
        server.port
    );
    assert_eq!(status(&server.raw(&twice)), "HTTP/1.1 400 Bad Request");
    let other = format!(
        "DELETE / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        server.port
    );
    assert_eq!(
        status(&server.raw(&other)),
        "HTTP/1.1 405 Method Not Allowed"
    );
    assert_eq!(
        status(&server.raw("GET / HTTP/1.0\r\n\r\n")),
        "HTTP/1.1 400 Bad Request"
    );
    let long = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(20_000));
    assert_eq!(
        status(&server.raw(&long)),
        "HTTP/1.1 431 Request Header Fields Too Large"
    );
}

#[test]
fn the_page_runs_only_what_it_carries() {
    let nonce = "0123abcd";
    let page = page::render(
        nonce,
        &Options {
            control: true,
            allow_full: true,
            ..Options::default()
        },
    );
    assert!(page.contains("data-control=\"yes\"") && page.contains("data-full=\"yes\""));
    assert!(page.contains(&format!("data-version=\"{}\"", rainbow_types::VERSION)));
    assert!(
        page.contains("<style nonce=\"0123abcd\">") && page.contains("<script nonce=\"0123abcd\">")
    );
    assert!(!page.contains("{{") && !page.contains("/*STYLES*/") && !page.contains("/*SCRIPT*/"));
    assert_eq!(page.matches("<script").count(), 1);
    assert_eq!(page.matches("</script").count(), 1);
    assert_eq!(page.matches("</style").count(), 1);
    // Nothing is loaded from anywhere else. The one address is the name of the SVG format.
    assert!(!page.contains("https://") && !page.contains("//cdn") && !page.contains("@import"));
    assert_eq!(page.matches("http://").count(), 1);
    assert!(page.contains("http://www.w3.org/2000/svg"));
    assert!(!page.contains("innerHTML") && !page.contains("eval("));

    let policy = page::policy(nonce);
    assert!(policy.starts_with(
        "default-src 'none'; script-src 'nonce-0123abcd'; style-src 'nonce-0123abcd';"
    ));
    assert!(policy.contains("connect-src 'self'") && policy.contains("frame-ancestors 'none'"));
    assert!(!policy.contains("unsafe"));
    let locked = page::locked(nonce);
    assert!(locked.contains("nonce=\"0123abcd\"") && !locked.contains("{{"));

    // Each answer gets a nonce of its own.
    let server = Running::start(Options::default());
    let nonce_of = |page: &str| page.split_once("script-src 'nonce-").unwrap().1[..64].to_owned();
    let first = server.get("/", &server.bearer());
    assert_ne!(
        nonce_of(&first),
        nonce_of(&server.get("/", &server.bearer()))
    );
    assert!(first.contains(&format!("<script nonce=\"{}\">", nonce_of(&first))));
}

#[test]
fn calls_reach_the_back_end_only_as_this_page_would_send_them() {
    let server = Running::start(Options::default());
    let (line, body) = server.call("echo", r#"{"room":"design","last":3}"#);
    assert_eq!(line, "HTTP/1.1 200 OK");
    assert_eq!(
        body,
        json!({"ok": true, "data": {"got": {"room": "design", "last": 3}}})
    );
    assert_eq!(server.call("echo", "").1["data"]["got"], json!({}));

    let (line, body) = server.call("locked", "{}");
    assert_eq!(line, "HTTP/1.1 403 Forbidden");
    assert_eq!(
        body,
        json!({"ok": false, "error": {"code": "forbidden", "message": "Not from here"}})
    );
    assert_eq!(server.call("missing", "{}").0, "HTTP/1.1 404 Not Found");
    let (line, body) = server.call("no_such_tool", "{}");
    assert_eq!(line, "HTTP/1.1 404 Not Found");
    assert_eq!(body["error"]["message"], "Unknown tool: no_such_tool");
    for bad in ["[1]", "\"text\"", "{not json"] {
        assert_eq!(
            server.call("echo", bad).0,
            "HTTP/1.1 400 Bad Request",
            "{bad}"
        );
    }

    let json_type = "Content-Type: application/json\r\n";
    // The token in the address opens the page, never a call.
    let by_address = server.post(
        &format!("/api/call/echo?token={}", server.token),
        json_type,
        "{}",
    );
    assert_eq!(status(&by_address), "HTTP/1.1 401 Unauthorized");
    let as_form = server.post(
        "/api/call/echo",
        &format!("{}Content-Type: text/plain\r\n", server.bearer()),
        "{}",
    );
    assert_eq!(status(&as_form), "HTTP/1.1 415 Unsupported Media Type");
    let foreign = server.post(
        "/api/call/echo",
        &format!(
            "{}{json_type}Origin: https://example.invalid\r\n",
            server.bearer()
        ),
        "{}",
    );
    assert_eq!(status(&foreign), "HTTP/1.1 403 Forbidden");
    let own = server.post(
        "/api/call/echo",
        &format!(
            "{}{json_type}Origin: http://127.0.0.1:{}\r\n",
            server.bearer(),
            server.port
        ),
        "{}",
    );
    assert_eq!(status(&own), "HTTP/1.1 200 OK");
    assert!(!own.contains("Access-Control-Allow-Origin"));

    let no_length = format!(
        "POST /api/call/echo HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}{json_type}\r\n",
        server.port,
        server.bearer()
    );
    assert_eq!(
        status(&server.raw(&no_length)),
        "HTTP/1.1 411 Length Required"
    );
    let huge = format!(
        "POST /api/call/echo HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}{json_type}Content-Length: {}\r\n\r\n",
        server.port,
        server.bearer(),
        http::BODY_LIMIT + 1
    );
    assert_eq!(status(&server.raw(&huge)), "HTTP/1.1 413 Content Too Large");
    let get = server.get("/api/call/echo", &server.bearer());
    assert_eq!(status(&get), "HTTP/1.1 404 Not Found");
}

#[test]
fn the_stream_reports_events_and_changes_as_they_happen() {
    let server = Running::start(Options::default());
    server
        .backend
        .events
        .lock()
        .unwrap()
        .push(r#"{"id":1,"kind":"old"}"#.into());

    let mut stream = server.connect();
    let request = format!(
        "GET /api/events?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        server.token, server.port
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut seen = String::new();
    let read_until = |stream: &mut TcpStream, seen: &mut String, wanted: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut chunk = [0u8; 4096];
        while !seen.contains(wanted) {
            assert!(Instant::now() < deadline, "no {wanted:?} in {seen:?}");
            let read = stream.read(&mut chunk).unwrap();
            assert_ne!(read, 0, "the stream ended early: {seen:?}");
            seen.push_str(&String::from_utf8_lossy(&chunk[..read]));
        }
    };
    // A new listener starts at the present: what is on record already is not replayed.
    read_until(
        &mut stream,
        &mut seen,
        "event: hello\ndata: {\"last_event_id\":1,\"revision\":0}\n\n",
    );
    assert!(seen.contains("Content-Type: text/event-stream") && seen.contains("retry: 2000"));
    server
        .backend
        .events
        .lock()
        .unwrap()
        .push(r#"{"id":2,"kind":"reply"}"#.into());
    read_until(
        &mut stream,
        &mut seen,
        "id: 2\nevent: rainbow\ndata: {\"id\":2,\"kind\":\"reply\"}\n\n",
    );
    server.backend.revision.store(7, Ordering::SeqCst);
    read_until(
        &mut stream,
        &mut seen,
        "event: change\ndata: {\"revision\":7}\n\n",
    );
    assert!(!seen.contains("\"kind\":\"old\""));

    // One that says where it stopped is caught up from there.
    let resumed = format!(
        "GET /api/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}Last-Event-ID: 0\r\n\r\n",
        server.port,
        server.bearer()
    );
    let mut again = server.connect();
    again.write_all(resumed.as_bytes()).unwrap();
    let mut replay = String::new();
    read_until(&mut again, &mut replay, "id: 2\nevent: rainbow");
    assert!(replay.contains("id: 1\nevent: rainbow\ndata: {\"id\":1,\"kind\":\"old\"}"));
    let bad = server.get("/api/events?after=soon", &server.bearer());
    assert_eq!(status(&bad), "HTTP/1.1 400 Bad Request");

    // Stopping the server ends the streams with it.
    server.stop.stop();
    let mut rest = String::new();
    let _ = stream.read_to_string(&mut rest);
}

#[test]
fn a_taken_port_is_reported_plainly() {
    let server = Running::start(Options::default());
    let dir = Dir::new();
    let taken = Server::bind(
        &dir.0,
        &Options {
            port: server.port,
            ..Options::default()
        },
    );
    let Err(Error::Io(message)) = taken else {
        panic!("the port was bound twice");
    };
    assert!(
        message.contains(&format!("Port {} is taken", server.port)),
        "{message}"
    );
}
