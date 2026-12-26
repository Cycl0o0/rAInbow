//! Read-only local dashboard. The server is stopped by terminating its process.
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

use rainbow_store::Store;
use rainbow_types::{
    ContractError, EventRecord, RunRecord, TOKEN_FILENAME, TaskRecord, new_token, tokens_equal,
};

const HTML: &str = include_str!("index.html");
const CSS: &str = include_str!("style.css");
const JS: &str = include_str!("app.js");
const MAX_HEADER: usize = 16 * 1024;
const MAX_CLIENTS: usize = 64;

fn io_error(e: io::Error) -> ContractError {
    ContractError::Io(e.to_string())
}

// Never follow a token symlink. The directory itself is created/checked by Store.
fn token_file(dir: &Path) -> Result<(String, bool), ContractError> {
    let path = dir.join(TOKEN_FILENAME);
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).mode(0o600);
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    opts.custom_flags(0x100);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    opts.custom_flags(0x20000);
    let mut file: File = opts
        .create_new(true)
        .open(&path)
        .or_else(|e| {
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e);
            }
            opts.create_new(false).open(&path)
        })
        .map_err(io_error)?;
    file.lock().map_err(io_error)?;
    let metadata = file.metadata().map_err(io_error)?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(ContractError::Io("Invalid token file".into()));
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(io_error)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(65)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() == 64
        && bytes
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
    {
        return Ok((String::from_utf8(bytes).expect("hex is UTF-8"), false));
    }
    let token = new_token()?;
    file.seek(SeekFrom::Start(0)).map_err(io_error)?;
    file.set_len(0).map_err(io_error)?;
    file.write_all(token.as_bytes()).map_err(io_error)?;
    file.sync_all().map_err(io_error)?;
    Ok((token, true))
}

/// Open the store, bind only IPv4 loopback and serve until the process is stopped.
/// The listening address is printed to stdout. A newly generated token is printed to stderr.
pub fn serve(port: u16, state_dir: &Path) -> Result<(), ContractError> {
    let store = Arc::new(Store::open(state_dir)?);
    let (token, created) = token_file(state_dir)?;
    let listener =
        TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).map_err(io_error)?;
    let address = listener.local_addr().map_err(io_error)?;
    if created {
        eprintln!("{token}");
    }
    println!("{address}");
    io::stdout().flush().map_err(io_error)?;
    let token = Arc::new(token);
    let clients = Arc::new(AtomicUsize::new(0));
    for incoming in listener.incoming() {
        let stream = match incoming {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_error(e)),
        };
        if clients.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
            clients.fetch_sub(1, Ordering::SeqCst);
            drop(stream);
            continue;
        }
        let (store, token, clients) =
            (Arc::clone(&store), Arc::clone(&token), Arc::clone(&clients));
        thread::spawn(move || {
            struct Guard(Arc<AtomicUsize>);
            impl Drop for Guard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let _guard = Guard(clients);
            let _ = handle(stream, &store, &token, address.port());
        });
    }
    Ok(())
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn handle(mut stream: TcpStream, store: &Store, token: &str, port: u16) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 1024];
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "request timeout"));
        }
        stream.set_read_timeout(Some(remaining))?;
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() > MAX_HEADER {
            return respond(
                &mut stream,
                "431 Request Header Fields Too Large",
                "text/plain",
                "",
            );
        }
        if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let request = match std::str::from_utf8(&bytes) {
        Ok(s) => s,
        Err(_) => return respond(&mut stream, "400 Bad Request", "text/plain", ""),
    };
    let mut lines = request.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let method = first.next().unwrap_or("");
    let target = first.next().unwrap_or("");
    let version = first.next().unwrap_or("");
    if first.next().is_some()
        || version != "HTTP/1.1"
        || !target.starts_with('/')
        || target.contains('#')
    {
        return respond(&mut stream, "400 Bad Request", "text/plain", "");
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut host = None;
    let mut authorization = None;
    let mut last_id = None;
    for line in lines.take_while(|line| !line.is_empty()) {
        let Some((name, value)) = line.split_once(':') else {
            return respond(&mut stream, "400 Bad Request", "text/plain", "");
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("host") {
            if host.replace(value).is_some() {
                return respond(&mut stream, "400 Bad Request", "text/plain", "");
            }
        } else if name.eq_ignore_ascii_case("authorization") {
            if authorization.replace(value).is_some() {
                return respond(&mut stream, "400 Bad Request", "text/plain", "");
            }
        } else if name.eq_ignore_ascii_case("last-event-id") {
            last_id = Some(value);
        }
    }
    // Reject DNS rebinding and arbitrary Host values, even from local peers.
    let expected_host = format!("127.0.0.1:{port}");
    if host != Some(expected_host.as_str()) && !(port == 80 && host == Some("127.0.0.1")) {
        return respond(&mut stream, "400 Bad Request", "text/plain", "");
    }
    let mut query_token = None;
    let mut after = None;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == "token" {
            if query_token.replace(value).is_some() {
                return respond(&mut stream, "400 Bad Request", "text/plain", "");
            }
        } else if key == "after" {
            if after.replace(value).is_some() {
                return respond(&mut stream, "400 Bad Request", "text/plain", "");
            }
        }
    }
    let bearer = authorization.and_then(|s| s.strip_prefix("Bearer "));
    let valid = bearer.is_some_and(|v| tokens_equal(v.as_bytes(), token.as_bytes()))
        || query_token.is_some_and(|v| tokens_equal(v.as_bytes(), token.as_bytes()));
    if !valid {
        return respond(&mut stream, "401 Unauthorized", "text/plain", "");
    }
    if method != "GET" {
        return respond(&mut stream, "405 Method Not Allowed", "text/plain", "");
    }
    match path {
        "/" => {
            // Tokens are generated as lowercase hex; no HTML or JS metacharacters are possible.
            let page = HTML
                .replace("/*STYLES*/", CSS)
                .replace("/*SCRIPT*/", JS)
                .replace("/*TOKEN*/", token);
            respond(&mut stream, "200 OK", "text/html; charset=utf-8", &page)
        }
        "/api/runs" => match store.list_runs(500) {
            Ok(runs) => respond(
                &mut stream,
                "200 OK",
                "application/json",
                &array(runs.iter().map(run_json)),
            ),
            Err(_) => respond(&mut stream, "500 Internal Server Error", "text/plain", ""),
        },
        "/events" => {
            let cursor = last_id.or(after).unwrap_or("0");
            match cursor.parse::<i64>() {
                Ok(n) if n >= 0 => events(stream, store, n),
                _ => respond(&mut stream, "400 Bad Request", "text/plain", ""),
            }
        }
        _ if path.starts_with("/api/runs/") => {
            let id = &path[10..];
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return respond(&mut stream, "404 Not Found", "text/plain", "");
            }
            match (store.get_run(id), store.tasks(id)) {
                (Ok(run), Ok(tasks)) => respond(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &format!(
                        "{{\"run\":{},\"tasks\":{}}}",
                        run_json(&run),
                        array(tasks.iter().map(task_json))
                    ),
                ),
                (Err(ContractError::NotFound), _) | (_, Err(ContractError::NotFound)) => {
                    respond(&mut stream, "404 Not Found", "text/plain", "")
                }
                _ => respond(&mut stream, "500 Internal Server Error", "text/plain", ""),
            }
        }
        _ => respond(&mut stream, "404 Not Found", "text/plain", ""),
    }
}

fn events(mut stream: TcpStream, store: &Store, mut cursor: i64) -> io::Result<()> {
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n: connected\n\n")?;
    let mut ping = Instant::now();
    loop {
        let batch = store
            .all_events_after(cursor, 200)
            .map_err(|_| io::Error::other("state storage error"))?;
        let count = batch.len();
        for event in batch {
            write!(
                stream,
                "id: {}\nevent: rainbow\ndata: {}\n\n",
                event.id,
                event_json(&event)
            )?;
            cursor = event.id;
        }
        if ping.elapsed() >= Duration::from_secs(15) {
            stream.write_all(b": ping\n\n")?;
            ping = Instant::now();
        }
        if count < 200 {
            thread::sleep(Duration::from_millis(500));
        }
    }
}

// JSON escaping is shared by every database-derived string, including SSE payloads.
fn quote(s: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c <= '\u{1f}' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
fn optional(s: Option<&str>) -> String {
    s.map(quote).unwrap_or_else(|| "null".into())
}
fn array(values: impl Iterator<Item = String>) -> String {
    format!("[{}]", values.collect::<Vec<_>>().join(","))
}
fn run_json(r: &RunRecord) -> String {
    format!(
        "{{\"id\":{},\"kind\":{},\"status\":{},\"goal\":{},\"dir\":{},\"created_at\":{},\"updated_at\":{},\"error\":{}}}",
        quote(&r.id),
        quote(r.kind.as_str()),
        quote(r.status.as_str()),
        quote(&r.goal),
        quote(&r.dir),
        quote(&r.created_at),
        quote(&r.updated_at),
        optional(r.error.as_deref())
    )
}
fn task_json(t: &TaskRecord) -> String {
    format!(
        "{{\"id\":{},\"name\":{},\"kind\":{},\"status\":{},\"depends\":{},\"worktree\":{},\"error\":{},\"text\":{}}}",
        quote(&t.id),
        quote(&t.name),
        quote(t.kind.as_str()),
        quote(t.status.as_str()),
        array(t.depends.iter().map(|v| quote(v))),
        optional(t.worktree.as_deref()),
        optional(t.error.as_deref()),
        optional(t.text.as_deref())
    )
}
fn event_json(e: &EventRecord) -> String {
    format!(
        "{{\"id\":{},\"run_id\":{},\"task_id\":{},\"ts\":{},\"kind\":{},\"payload_json\":{}}}",
        e.id,
        quote(&e.run_id),
        optional(e.task_id.as_deref()),
        quote(&e.ts),
        quote(&e.kind),
        quote(&e.payload_json)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rainbow_types::{Auto, RunKind, RunStatus};
    use std::net::Shutdown;
    use std::path::PathBuf;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            Self(
                std::env::temp_dir()
                    .join(format!("rainbow-web-{}", rainbow_types::new_id().unwrap())),
            )
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn request(store: Arc<Store>, token: &str, request: impl FnOnce(u16) -> String) -> String {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_token = token.to_owned();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            handle(stream, &store, &server_token, port).unwrap();
        });
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.write_all(request(port).as_bytes()).unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        server.join().unwrap();
        response
    }
    #[test]
    fn token_and_authenticated_readonly_routes() {
        let dir = TestDir::new();
        let store = Arc::new(Store::open(&dir.0).unwrap());
        let (token, created) = token_file(&dir.0).unwrap();
        assert!(created);
        assert_eq!(token.len(), 64);
        assert_eq!(
            std::fs::metadata(dir.0.join(TOKEN_FILENAME))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(token_file(&dir.0).unwrap(), (token.clone(), false));
        let req = |path: &str, authorization: String| {
            let store = Arc::clone(&store);
            request(store, &token, |port| {
                format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{authorization}\r\n")
            })
        };
        for path in ["/", "/api/runs", "/events"] {
            let response = req(path, String::new());
            assert!(response.starts_with("HTTP/1.1 401 Unauthorized\r\n"));
            assert!(response.ends_with("\r\n\r\n"));
        }
        let response = req(&format!("/?token={token}"), String::new());
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.contains("<title>rAInbow</title>"));
        assert!(response.contains("<h1>rAInbow</h1>"));
        assert!(response.contains(&format!("const TOKEN = \"{token}\";")));
        let response = req("/api/runs", format!("Authorization: Bearer {token}\r\n"));
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.ends_with("\r\n\r\n[]"));
        let response = req("/app.js", format!("Authorization: Bearer {token}\r\n"));
        assert!(response.starts_with("HTTP/1.1 404 Not Found\r\n"));
        let response = request(Arc::clone(&store), &token, |_| {
            format!("GET /?token={token} HTTP/1.1\r\nHost: example.invalid\r\n\r\n")
        });
        assert!(response.starts_with("HTTP/1.1 400 Bad Request\r\n"));
    }
    #[test]
    fn json_escaping_and_run_details() {
        let dir = TestDir::new();
        let store = Arc::new(Store::open(&dir.0).unwrap());
        let run = RunRecord {
            id: "run-1".into(),
            kind: RunKind::Team,
            status: RunStatus::Running,
            goal: "<script>\"\n\\\u{0001}".into(),
            dir: "/project".into(),
            mode: None,
            auto: Auto::Safe,
            created_at: "now".into(),
            updated_at: "now".into(),
            finished_at: None,
            error: None,
            parallelism: 2,
            agree: 2,
            rounds: 1,
            timeout_sec: 10,
            parent_client: None,
            cancel_requested: false,
        };
        store.insert_run(&run).unwrap();
        let token = "a".repeat(64);
        let response = request(store, &token, |port| {
            format!(
                "GET /api/runs/run-1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            )
        });
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.contains("<script>\\\"\\n\\\\\\u0001"));
        assert!(response.contains("\"tasks\":[]"));
        assert_eq!(quote("\u{0000}\n\"\\"), "\"\\u0000\\n\\\"\\\\\"");
    }
}
