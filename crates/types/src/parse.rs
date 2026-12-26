use serde_json::Value;

use crate::{Error, Kind, validate_model};

/// What one agent turn printed, as far as rAInbow understands it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    pub text: String,
    pub session: Option<String>,
    pub stats: String,
    /// The model the CLI says it ran, when it says so.
    pub model: Option<String>,
    pub fault: Option<Fault>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The output held no reply text.
    Empty,
    /// The CLI itself said the turn failed.
    Reported(String),
    /// The output was not in the documented format.
    Malformed(String),
}

impl Fault {
    pub fn into_error(self) -> Error {
        match self {
            Self::Empty => Error::EmptyReply,
            Self::Reported(message) => Error::AgentError(message),
            Self::Malformed(message) => Error::Parse(message),
        }
    }
}

impl Reply {
    fn new(text: String, session: Option<String>, stats: String, fault: Option<Fault>) -> Self {
        let fault = fault.or_else(|| text.trim().is_empty().then_some(Fault::Empty));
        Self {
            text,
            session,
            stats,
            model: None,
            fault,
        }
    }
}

pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut escape = false;
    for c in text.chars() {
        if escape {
            escape = !c.is_ascii_alphabetic();
        } else if c == '\u{1b}' {
            escape = true;
        } else {
            out.push(c);
        }
    }
    out
}

/// The end of a diagnostic on a single line, at most `max_chars` long.
pub fn tail_one_line(text: &str, max_chars: usize) -> String {
    let clean = strip_ansi(text).replace(['\r', '\n'], " ");
    let clean = clean.trim();
    let count = clean.chars().count();
    if count <= max_chars {
        return clean.to_owned();
    }
    let tail: String = clean.chars().skip(count - max_chars).collect();
    format!("…{tail}")
}

/// The whole output as one JSON object, or else the last line that is an object with one of `keys`.
fn result_object(stdout: &str, keys: &[&str]) -> Option<Value> {
    let clean = strip_ansi(stdout);
    if let Ok(value) = serde_json::from_str::<Value>(&clean)
        && value.is_object()
    {
        return Some(value);
    }
    clean
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .rfind(|value| value.is_object() && keys.iter().any(|key| value.get(key).is_some()))
}

fn text_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

fn token_stats(usage: Option<&Value>) -> String {
    let count = |key| usage.and_then(|u| u.get(key)).and_then(Value::as_u64);
    match (count("input_tokens"), count("output_tokens")) {
        (Some(input), Some(output)) => format!("in {input} / out {output} tok"),
        (Some(input), None) => format!("in {input} tok"),
        (None, Some(output)) => format!("out {output} tok"),
        (None, None) => String::new(),
    }
}

pub fn parse_claude(stdout: &str) -> Reply {
    let Some(value) = result_object(stdout, &["result", "session_id"]) else {
        return Reply::new(String::new(), None, String::new(), None);
    };
    let text = text_field(&value, "result").unwrap_or_default();
    let mut stats = Vec::new();
    if let Some(cost) = value.get("total_cost_usd").and_then(Value::as_f64) {
        stats.push(format!("${cost:.4}"));
    }
    let usage = token_stats(value.get("usage"));
    if !usage.is_empty() {
        stats.push(usage);
    }
    let fault = (value.get("is_error").and_then(Value::as_bool) == Some(true)).then(|| {
        // A failed result carries `errors` and a subtype instead of `result`.
        let errors: Vec<&str> = value
            .get("errors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        Fault::Reported(if !text.is_empty() {
            text.clone()
        } else if !errors.is_empty() {
            errors.join("; ")
        } else {
            text_field(&value, "subtype").unwrap_or_else(|| "no detail given".into())
        })
    });
    // `modelUsage` is keyed by the full model name. A turn may also touch a small helper
    // model, so the one that wrote the most is taken as the model of the turn.
    let model = value
        .get("modelUsage")
        .and_then(Value::as_object)
        .and_then(|usage| {
            usage
                .iter()
                .max_by_key(|(_, entry)| entry.get("outputTokens").and_then(Value::as_u64))
                .map(|(name, _)| name.clone())
        })
        .filter(|name| validate_model(name).is_ok());
    Reply {
        model,
        ..Reply::new(
            text,
            text_field(&value, "session_id"),
            stats.join(" "),
            fault,
        )
    }
}

/// `last_message` is the file Codex writes with `-o`; it wins over the event stream.
pub fn parse_codex(stdout: &str, last_message: &str) -> Reply {
    let mut text = String::new();
    let mut session = None;
    let mut stats = String::new();
    let mut fault = None;
    for line in strip_ansi(stdout).lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("thread.started") => session = text_field(&event, "thread_id").or(session),
            Some("item.completed") => {
                let item = &event["item"];
                if item["type"] == "agent_message"
                    && let Some(message) = item["text"].as_str()
                {
                    text = message.to_owned();
                }
            }
            Some("turn.completed") => stats = token_stats(event.get("usage")),
            Some("turn.failed" | "error") => {
                let message = event
                    .pointer("/error/message")
                    .or_else(|| event.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or(line);
                fault = Some(Fault::Reported(message.to_owned()));
            }
            _ => {}
        }
    }
    if !last_message.trim().is_empty() {
        text = last_message.trim().to_owned();
    }
    Reply::new(text, session, stats, fault)
}

pub fn parse_agy(stdout: &str) -> Reply {
    let Some(value) = result_object(stdout, &["response", "conversation_id", "status"]) else {
        let fault = Fault::Malformed("no result object".into());
        return Reply::new(String::new(), None, String::new(), Some(fault));
    };
    let text = value["response"].as_str().unwrap_or("").trim().to_owned();
    let status = value["status"].as_str().unwrap_or("");
    let reported = text_field(&value, "error");
    let fault = if status.is_empty() {
        Some(Fault::Malformed("no status in the result".into()))
    } else if status != "SUCCESS" || reported.is_some() {
        Some(Fault::Reported(
            reported.unwrap_or_else(|| status.to_owned()),
        ))
    } else {
        None
    };
    let mut stats = token_stats(value.get("usage"));
    if let Some(seconds) = value.get("duration_seconds").and_then(Value::as_f64) {
        if !stats.is_empty() {
            stats.push(' ');
        }
        stats.push_str(&format!("{seconds}s"));
    }
    Reply::new(text, text_field(&value, "conversation_id"), stats, fault)
}

/// Grok prints plain text. The session is the ID rAInbow chose for it, if any.
pub fn parse_grok(stdout: &str, session: Option<&str>) -> Reply {
    Reply::new(
        strip_ansi(stdout).trim().to_owned(),
        session.map(str::to_owned),
        String::new(),
        None,
    )
}

pub fn parse_opencode(stdout: &str) -> Reply {
    let clean = strip_ansi(stdout);
    let mut text = String::new();
    let mut session = None;
    let mut fault = None;
    let mut saw_json = false;
    let mut saw_text_event = false;
    for line in clean.lines() {
        saw_json |= line.trim_start().starts_with('{');
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if !event.is_object() {
            continue;
        }
        session = text_field(&event, "sessionID").or(session);
        match event.get("type").and_then(Value::as_str) {
            Some("error") => {
                let message = [
                    "/message",
                    "/error/message",
                    "/error/data/message",
                    "/error/name",
                ]
                .iter()
                .find_map(|path| event.pointer(path).and_then(Value::as_str))
                .unwrap_or("no detail given");
                fault = Some(Fault::Reported(message.to_owned()));
            }
            Some("text") => {
                if let Some(part) = event.pointer("/part/text").and_then(Value::as_str) {
                    saw_text_event = true;
                    if !text.is_empty() && !part.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(part);
                }
            }
            _ => {}
        }
    }
    if !saw_json {
        text = clean.trim().to_owned();
    } else if !saw_text_event && fault.is_none() {
        fault = Some(Fault::Malformed("no text event in the output".into()));
    }
    Reply::new(text, session, String::new(), fault)
}

/// Model IDs are lowercase and carry a version or a hyphen; headings and prose do not.
fn model_shaped(word: &str) -> bool {
    !word.ends_with(':')
        && word.bytes().all(|b| !b.is_ascii_uppercase())
        && word.bytes().any(|b| b == b'-' || b.is_ascii_digit())
}

/// Read the output of a CLI's model listing into `(model, display name)` pairs.
/// Lines that do not look like a model are skipped rather than guessed at.
pub fn parse_model_list(kind: Kind, stdout: &str) -> Vec<(String, Option<String>)> {
    let clean = strip_ansi(stdout);
    let mut models: Vec<(String, Option<String>)> = Vec::new();
    let mut push = |model: &str, label: Option<&str>| {
        let label = label.map(str::trim).filter(|l| !l.is_empty());
        if validate_model(model).is_ok() && !models.iter().any(|(known, _)| known == model) {
            models.push((model.to_owned(), label.map(str::to_owned)));
        }
    };
    match kind {
        Kind::Claude => {}
        // `codex debug models` prints one JSON object with a `models` array.
        Kind::Codex => {
            let catalog: Value = serde_json::from_str(&clean).unwrap_or_default();
            for entry in catalog["models"].as_array().into_iter().flatten() {
                if entry["visibility"].as_str().is_none_or(|v| v == "list")
                    && let Some(slug) = entry["slug"].as_str()
                {
                    push(slug, entry["display_name"].as_str());
                }
            }
        }
        // `agy models` prints `slug  Display Name`.
        Kind::Agy => {
            for line in clean.lines() {
                let line = line.trim();
                let (slug, label) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                if model_shaped(slug) {
                    push(slug, Some(label));
                }
            }
        }
        // `opencode models` prints one `provider/model` per line.
        Kind::Opencode => {
            for line in clean.lines() {
                let line = line.trim();
                if line.contains('/') && !line.contains(char::is_whitespace) {
                    push(line, None);
                }
            }
        }
        // The format of `grok models` is not documented: take the first word of a line
        // when it has the shape of a model ID.
        Kind::Grok => {
            for line in clean.lines() {
                let word = line
                    .trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
                    .split(|c: char| c.is_whitespace() || c == ',')
                    .next()
                    .unwrap_or("");
                if model_shaped(word) {
                    push(word, None);
                }
            }
        }
    }
    models
}
