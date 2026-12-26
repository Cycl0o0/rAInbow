//! Just enough HTTP/1.1 for one page, one stream and JSON calls. Every connection
//! carries one request and is closed after the answer.
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const HEAD_LIMIT: usize = 16 * 1024;
/// A prompt or a team file fits many times over.
pub const BODY_LIMIT: usize = 4 * 1024 * 1024;
const HEAD_TIME: Duration = Duration::from_secs(5);
const BODY_TIME: Duration = Duration::from_secs(20);
const WRITE_TIME: Duration = Duration::from_secs(10);

pub const BAD_REQUEST: &str = "400 Bad Request";
pub const UNAUTHORIZED: &str = "401 Unauthorized";
pub const FORBIDDEN: &str = "403 Forbidden";
pub const NOT_FOUND: &str = "404 Not Found";
pub const NOT_ALLOWED: &str = "405 Method Not Allowed";
pub const TIMED_OUT: &str = "408 Request Timeout";
pub const CONFLICT: &str = "409 Conflict";
pub const LENGTH_REQUIRED: &str = "411 Length Required";
pub const TOO_LARGE: &str = "413 Content Too Large";
pub const WRONG_TYPE: &str = "415 Unsupported Media Type";
pub const HEAD_TOO_LARGE: &str = "431 Request Header Fields Too Large";
pub const FAILED: &str = "500 Internal Server Error";
pub const OK: &str = "200 OK";

#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    query: String,
    pub host: Option<String>,
    pub authorization: Option<String>,
    pub origin: Option<String>,
    pub content_type: Option<String>,
    pub last_event_id: Option<String>,
    pub body: Vec<u8>,
}

impl Request {
    /// The value of a query parameter that is given exactly once.
    pub fn query(&self, key: &str) -> Option<&str> {
        let mut values = self
            .query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .filter(|(name, _)| *name == key)
            .map(|(_, value)| value);
        let value = values.next()?;
        values.next().is_none().then_some(value)
    }

    /// The token of an `Authorization: Bearer` header.
    pub fn bearer(&self) -> Option<&str> {
        self.authorization.as_deref()?.strip_prefix("Bearer ")
    }
}

fn read_some(
    stream: &mut TcpStream,
    deadline: Instant,
    into: &mut Vec<u8>,
) -> Result<usize, &'static str> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(TIMED_OUT);
    }
    stream
        .set_read_timeout(Some(left))
        .map_err(|_| BAD_REQUEST)?;
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(n) => {
                into.extend_from_slice(&chunk[..n]);
                return Ok(n);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(TIMED_OUT);
            }
            Err(_) => return Err(BAD_REQUEST),
        }
    }
}

/// Read one request. The error is the status to answer with; `None` means the peer
/// left without sending anything, which needs no answer.
pub fn read(stream: &mut TcpStream) -> Result<Request, Option<&'static str>> {
    let mut bytes = Vec::new();
    let deadline = Instant::now() + HEAD_TIME;
    let head_end = loop {
        let end = bytes.windows(4).position(|w| w == b"\r\n\r\n");
        if end.unwrap_or(bytes.len()) > HEAD_LIMIT {
            return Err(Some(HEAD_TOO_LARGE));
        }
        if let Some(at) = end {
            break at;
        }
        match read_some(stream, deadline, &mut bytes) {
            Ok(0) if bytes.is_empty() => return Err(None),
            Ok(0) => return Err(Some(BAD_REQUEST)),
            Ok(_) => {}
            Err(status) => return Err(Some(status)),
        }
    };
    let head = std::str::from_utf8(&bytes[..head_end]).map_err(|_| Some(BAD_REQUEST))?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, target, version) = (first.next(), first.next(), first.next());
    let (Some(method), Some(target), Some("HTTP/1.1"), None) =
        (method, target, version, first.next())
    else {
        return Err(Some(BAD_REQUEST));
    };
    if !target.starts_with('/') || target.contains('#') {
        return Err(Some(BAD_REQUEST));
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut request = Request {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        ..Request::default()
    };
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(Some(BAD_REQUEST))?;
        let value = value.trim();
        // A header that decides who is asking, or how much, is given once or not at all.
        let once = |slot: &mut Option<String>| match slot.replace(value.to_owned()) {
            None => Ok(()),
            Some(_) => Err(Some(BAD_REQUEST)),
        };
        match name.to_ascii_lowercase().as_str() {
            "host" => once(&mut request.host)?,
            "authorization" => once(&mut request.authorization)?,
            "origin" => once(&mut request.origin)?,
            "content-type" => once(&mut request.content_type)?,
            "content-length" => once(&mut length)?,
            "last-event-id" => request.last_event_id = Some(value.to_owned()),
            "transfer-encoding" => return Err(Some(LENGTH_REQUIRED)),
            _ => {}
        }
    }
    let length = match length {
        Some(length) => length.parse::<usize>().map_err(|_| Some(BAD_REQUEST))?,
        None if request.method == "POST" => return Err(Some(LENGTH_REQUIRED)),
        None => 0,
    };
    if length > BODY_LIMIT {
        return Err(Some(TOO_LARGE));
    }
    let mut body = bytes.split_off(head_end + 4);
    let deadline = Instant::now() + BODY_TIME;
    while body.len() < length {
        match read_some(stream, deadline, &mut body) {
            Ok(0) => return Err(Some(BAD_REQUEST)),
            Ok(_) => {}
            Err(status) => return Err(Some(status)),
        }
    }
    body.truncate(length);
    request.body = body;
    Ok(request)
}

/// What every answer says about itself, whatever it carries.
const COMMON: &str = "Cache-Control: no-store\r\n\
Referrer-Policy: no-referrer\r\n\
X-Content-Type-Options: nosniff\r\n\
X-Frame-Options: DENY\r\n\
Cross-Origin-Resource-Policy: same-origin\r\n\
Connection: close\r\n";

/// Nothing may load or run in an answer that is not the page.
const LOCKED: &str = "default-src 'none'; frame-ancestors 'none'";

pub fn respond(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    policy: Option<&str>,
    body: &[u8],
) -> io::Result<()> {
    stream.set_write_timeout(Some(WRITE_TIME))?;
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nContent-Security-Policy: {}\r\n{COMMON}\r\n",
        body.len(),
        policy.unwrap_or(LOCKED),
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

pub fn plain(stream: &mut TcpStream, status: &str) -> io::Result<()> {
    let text = status.split_once(' ').map_or(status, |(_, text)| text);
    respond(
        stream,
        status,
        "text/plain; charset=utf-8",
        None,
        text.as_bytes(),
    )
}

pub fn json(stream: &mut TcpStream, status: &str, value: &serde_json::Value) -> io::Result<()> {
    respond(
        stream,
        status,
        "application/json",
        None,
        value.to_string().as_bytes(),
    )
}

/// Start a stream of server-sent events. It has no length; it ends when a side leaves.
pub fn open_stream(stream: &mut TcpStream) -> io::Result<()> {
    stream.set_write_timeout(Some(WRITE_TIME))?;
    let head = format!(
        "HTTP/1.1 {OK}\r\nContent-Type: text/event-stream; charset=utf-8\r\nContent-Security-Policy: {LOCKED}\r\n{COMMON}\r\nretry: 2000\n\n"
    );
    stream.write_all(head.as_bytes())?;
    stream.flush()
}
