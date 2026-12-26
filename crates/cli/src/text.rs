//! Plain text for the terminal: tables, ages, and output that survives a closed pipe.
use std::io::{IsTerminal, Write};

use rainbow_types::{parse_utc, request_shutdown, strip_ansi, unix_now};

/// Styling for one output stream. Off when the stream is not a terminal or `NO_COLOR` is set.
#[derive(Clone, Copy, Debug)]
pub struct Paint(bool);

impl Paint {
    fn new(terminal: bool) -> Self {
        let plain = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
            || std::env::var_os("TERM").is_some_and(|term| term == "dumb");
        Self(terminal && !plain)
    }

    pub fn stdout() -> Self {
        Self::new(std::io::stdout().is_terminal())
    }

    pub fn stderr() -> Self {
        Self::new(std::io::stderr().is_terminal())
    }

    fn wrap(self, code: &str, text: &str) -> String {
        if self.0 {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    pub fn bold(self, text: &str) -> String {
        self.wrap("1", text)
    }

    pub fn dim(self, text: &str) -> String {
        self.wrap("2", text)
    }

    pub fn bad(self, text: &str) -> String {
        self.wrap("31", text)
    }

    /// A status word, coloured by how things went.
    pub fn status(self, word: &str) -> String {
        match word {
            "succeeded" | "replied" => self.wrap("32", word),
            "failed" | "timed out" | "timed_out" | "not installed" => self.wrap("31", word),
            "running" | "working" => self.wrap("36", word),
            "cancelled" | "skipped" => self.wrap("33", word),
            _ => word.to_owned(),
        }
    }
}

/// Text from an agent or a file, made safe to print: no escape sequences, no stray controls.
pub fn clean(text: &str) -> String {
    strip_ansi(text)
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// The first line of `text`, shortened to `max` characters.
pub fn clip(text: &str, max: usize) -> String {
    let line = clean(text.trim().lines().next().unwrap_or_default());
    if line.chars().count() <= max {
        line
    } else {
        let mut short: String = line.chars().take(max.saturating_sub(1)).collect();
        short.push('…');
        short
    }
}

/// A length of time: `42s`, `3m 05s`, `2h 10m`, `4d 6h`.
pub fn span(seconds: i64) -> String {
    let s = seconds.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        3600..86_400 => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
        _ => format!("{}d {}h", s / 86_400, s % 86_400 / 3600),
    }
}

/// How long ago a stored timestamp was: `just now`, `12m ago`, `3d ago`.
pub fn age(timestamp: &str) -> String {
    let Some(then) = parse_utc(timestamp) else {
        return timestamp.to_owned();
    };
    let s = (unix_now() - then).max(0);
    match s {
        0..10 => "just now".to_owned(),
        10..60 => format!("{s}s ago"),
        60..3600 => format!("{}m ago", s / 60),
        3600..86_400 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86_400),
    }
}

/// Seconds between two stored timestamps, the second defaulting to now.
pub fn between(start: &str, end: Option<&str>) -> Option<i64> {
    let start = parse_utc(start)?;
    let end = match end {
        Some(end) => parse_utc(end)?,
        None => unix_now(),
    };
    Some(end - start)
}

/// Rows as aligned columns under a header. Cells are printed as given.
pub fn table(paint: Paint, header: &[&str], rows: &[Vec<String>]) -> String {
    let width = |text: &str| strip_ansi(text).chars().count();
    let mut widths: Vec<usize> = header.iter().map(|cell| width(cell)).collect();
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(width(cell));
        }
    }
    let line = |cells: Vec<String>| {
        let last = cells.len() - 1;
        let mut text = String::new();
        for (index, cell) in cells.iter().enumerate() {
            text.push_str(cell);
            if index < last {
                text.push_str(&" ".repeat(widths[index] - width(cell) + 2));
            }
        }
        text.trim_end().to_owned()
    };
    let mut out = paint.dim(&line(
        header.iter().map(|cell| (*cell).to_owned()).collect(),
    ));
    for row in rows {
        out.push('\n');
        out.push_str(&line(row.clone()));
    }
    out
}

fn emit(mut to: impl Write, text: &str) -> bool {
    writeln!(to, "{text}").and_then(|()| to.flush()).is_ok()
}

/// Print a line to standard output. When the reader has gone away, say so by asking
/// the process to stop: there is nobody left to do the work for.
pub fn out(text: &str) {
    if !emit(std::io::stdout().lock(), text) {
        request_shutdown();
    }
}

/// Print a line to standard error. A closed standard error is not worth stopping for.
pub fn err(text: &str) {
    emit(std::io::stderr().lock(), text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_tables_and_cleaning() {
        assert_eq!(span(0), "0s");
        assert_eq!(span(59), "59s");
        assert_eq!(span(185), "3m 05s");
        assert_eq!(span(7_800), "2h 10m");
        assert_eq!(span(367_200), "4d 6h");
        assert_eq!(
            between("2026-12-26T08:00:00Z", Some("2026-12-26T08:01:30Z")),
            Some(90)
        );
        assert_eq!(between("yesterday", None), None);
        assert_eq!(clean("a\x1b[31mb\x1b[0m\r\x07\tc\n"), "ab\tc\n");
        assert_eq!(clip("  first line\nsecond", 40), "first line");
        assert_eq!(clip("abcdefghij", 5), "abcd…");
        let plain = Paint(false);
        assert_eq!(
            table(
                plain,
                &["ID", "STATUS", "GOAL"],
                &[
                    vec!["1".into(), "running".into(), "one".into()],
                    vec!["22".into(), "ok".into(), String::new()],
                ],
            ),
            "ID  STATUS   GOAL\n1   running  one\n22  ok"
        );
        assert_eq!(Paint(true).bold("x"), "\x1b[1mx\x1b[0m");
        assert_eq!(plain.status("failed"), "failed");
    }
}
