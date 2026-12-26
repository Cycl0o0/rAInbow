use super::*;
use serde_json::Value;

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::new();
    let mut escape = false;
    for c in s.chars() {
        if escape {
            if c.is_ascii_alphabetic() {
                escape = false;
            }
        } else if c == '\u{1b}' {
            escape = true;
        } else {
            out.push(c);
        }
    }
    out
}
pub fn tail_one_line(s: &str, max_chars: usize) -> String {
    let clean = strip_ansi(s).replace(['\r', '\n'], " ");
    let chars: Vec<char> = clean.chars().collect();
    if chars.len() <= max_chars {
        clean
    } else {
        format!(
            "…{}",
            chars[chars.len().saturating_sub(max_chars)..]
                .iter()
                .collect::<String>()
        )
    }
}
fn object(stdout: &str, keys: &[&str]) -> Option<Value> {
    let clean = strip_ansi(stdout);
    if let Ok(v) = serde_json::from_str::<Value>(&clean) {
        if v.is_object() {
            return Some(v);
        }
    }
    clean
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v.is_object() && keys.iter().any(|k| v.get(k).is_some()))
        .last()
}
fn string(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}
fn stats(usage: Option<&Value>) -> String {
    let Some(u) = usage else {
        return String::new();
    };
    let input = u.get("input_tokens").and_then(Value::as_u64);
    let output = u.get("output_tokens").and_then(Value::as_u64);
    match (input, output) {
        (Some(i), Some(o)) => format!("in {i} / out {o} tok"),
        (Some(i), None) => format!("in {i} tok"),
        (None, Some(o)) => format!("out {o} tok"),
        _ => String::new(),
    }
}
fn outcome(
    text: String,
    session: Option<String>,
    stats: String,
    error: Option<String>,
) -> ParseOutcome {
    let error = error.or_else(|| {
        if text.trim().is_empty() {
            Some(ContractError::EmptyReply.to_string())
        } else {
            None
        }
    });
    ParseOutcome {
        text,
        session,
        stats,
        is_error: error.is_some(),
        error,
    }
}
pub fn parse_claude(stdout: &str) -> ParseOutcome {
    let Some(v) = object(stdout, &["result", "session_id"]) else {
        return outcome(String::new(), None, String::new(), None);
    };
    let text = string(&v, "result").unwrap_or_default();
    let mut parts = Vec::new();
    if let Some(cost) = v.get("total_cost_usd").and_then(Value::as_f64) {
        parts.push(format!("${cost:.4}"));
    }
    let usage = stats(v.get("usage"));
    if !usage.is_empty() {
        parts.push(usage);
    }
    let error = if v.get("is_error").and_then(Value::as_bool) == Some(true) {
        Some(if text.is_empty() {
            "Agent reported an error".into()
        } else {
            text.clone()
        })
    } else {
        None
    };
    outcome(text, string(&v, "session_id"), parts.join(" "), error)
}
pub fn parse_codex(stdout: &str, last_message: &str) -> ParseOutcome {
    let mut text = String::new();
    let mut session = None;
    let mut st = String::new();
    let mut error = None;
    for line in strip_ansi(stdout).lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("thread.started") => session = string(&v, "thread_id").or(session),
            Some("item.completed") => {
                if let Some(item) = v.get("item") {
                    if item.get("type").and_then(Value::as_str) == Some("agent_message") {
                        if let Some(s) = item.get("text").and_then(Value::as_str) {
                            text = s.into();
                        }
                    }
                }
            }
            Some("turn.completed") => st = stats(v.get("usage")),
            Some("turn.failed" | "error") => {
                error = Some(
                    v.pointer("/error/message")
                        .and_then(Value::as_str)
                        .or_else(|| v.get("message").and_then(Value::as_str))
                        .unwrap_or(line)
                        .to_owned(),
                )
            }
            _ => {}
        }
    }
    if !last_message.trim().is_empty() {
        text = last_message.trim().into();
    }
    outcome(text, session, st, error)
}
pub fn parse_agy(stdout: &str) -> ParseOutcome {
    let Some(v) = object(stdout, &["response", "conversation_id", "status"]) else {
        return outcome(
            String::new(),
            None,
            String::new(),
            Some("Missing status".into()),
        );
    };
    let text = v
        .get("response")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let status = v.get("status").and_then(Value::as_str).unwrap_or("");
    let error_field = string(&v, "error");
    let error = if status != "SUCCESS" || error_field.is_some() {
        Some(error_field.unwrap_or_else(|| {
            if status.is_empty() {
                "Missing status".into()
            } else {
                status.into()
            }
        }))
    } else {
        None
    };
    let mut st = stats(v.get("usage"));
    if let Some(d) = v.get("duration_seconds").and_then(Value::as_f64) {
        if !st.is_empty() {
            st.push(' ');
        }
        st.push_str(&format!("{d}s"));
    }
    outcome(text, string(&v, "conversation_id"), st, error)
}
pub fn parse_grok(stdout: &str, preset_session: Option<&str>) -> ParseOutcome {
    outcome(
        strip_ansi(stdout).trim().to_owned(),
        preset_session.map(str::to_owned),
        String::new(),
        None,
    )
}
pub fn parse_opencode(stdout: &str) -> ParseOutcome {
    let clean = strip_ansi(stdout);
    let mut text = String::new();
    let mut session = None;
    let mut error = None;
    let mut json = false;
    let mut saw_object_line = false;
    let mut text_field = false;
    for line in clean.lines() {
        if line.trim_start().starts_with('{') {
            saw_object_line = true;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        json = true;
        session = string(&v, "sessionID").or(session);
        if v.get("type").and_then(Value::as_str) == Some("error") {
            error = Some(string(&v, "message").unwrap_or_else(|| "Agent reported an error".into()));
        }
        if v.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(s) = v.pointer("/part/text").and_then(Value::as_str) {
                text_field = true;
                if !text.is_empty() && !s.is_empty() {
                    text.push('\n');
                }
                text.push_str(s);
            }
        }
    }
    if saw_object_line && !text_field && error.is_none() {
        error = Some("Unrecognized opencode schema".into());
    }
    if !json && !saw_object_line {
        text = clean.trim().to_owned();
    }
    outcome(text, session, String::new(), error)
}
