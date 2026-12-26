//! Direct subprocess adapters. Session provenance and roster validation belong to the caller.

mod process;

use rainbow_types::{
    AgentSlot, Auto, CancelFlag, ContractError, DEFAULT_TIMEOUT_SEC, Kind, ParseOutcome,
    build_args, check_work_dir, new_id, parse_agy, parse_claude, parse_codex, parse_grok,
    parse_opencode, tail_one_line,
};
use std::ffi::{CString, c_char, c_int};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug)]
pub struct TurnIo {
    pub dir: PathBuf,
    pub timeout: Duration,
    pub cancel: CancelFlag,
    /// Optional disposable output path for Codex, relative to `dir` if not absolute.
    /// If absent, a fresh path is chosen in the system temporary directory.
    pub codex_last: Option<PathBuf>,
}

#[derive(Debug)]
pub struct TurnResult {
    pub outcome: ParseOutcome,
    pub exit: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
}

unsafe extern "C" {
    fn access(path: *const c_char, mode: c_int) -> c_int;
}

/// Locate an executable on PATH without launching it or resolving away its basename.
pub fn which(kind: Kind) -> Option<PathBuf> {
    const X_OK: c_int = 1;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|entry| {
        let candidate = std::path::absolute(entry.join(kind.bin())).ok()?;
        let c_path = CString::new(candidate.as_os_str().as_bytes()).ok()?;
        // SAFETY: c_path is a live NUL-terminated pathname; X_OK is the POSIX access mode.
        if candidate.is_file() && unsafe { access(c_path.as_ptr(), X_OK) } == 0 {
            Some(candidate)
        } else {
            None
        }
    })
}

/// Execute the validated argv for one turn, then interpret the captured output.
pub fn run_turn(
    slot: &AgentSlot,
    prompt: &str,
    auto: Auto,
    io: &TurnIo,
) -> Result<TurnResult, ContractError> {
    let dir = check_work_dir(&io.dir)?;
    let timeout = if io.timeout.as_secs() == 0 {
        Duration::from_secs(DEFAULT_TIMEOUT_SEC)
    } else {
        io.timeout
    };
    let last_path = if slot.kind == Kind::Codex {
        Some(match &io.codex_last {
            Some(path) if path.as_os_str().is_empty() => path.clone(),
            Some(path) => dir.join(path),
            None => std::path::absolute(
                std::env::temp_dir().join(format!("rainbow-last-{}.txt", new_id()?)),
            )
            .map_err(|err| io_error("resolve Codex output path", err))?,
        })
    } else {
        None
    };
    // The shared contract keeps the Go argv only where confirmed; no legacy flags are appended here.
    let argv = build_args(
        slot,
        prompt,
        auto,
        &dir,
        last_path.as_deref(),
        timeout.as_secs(),
    )?;
    if io.cancel.is_cancelled() {
        return Ok(cancelled_before_spawn());
    }
    let bin = which(slot.kind).ok_or(ContractError::AgentMissing(argv.bin))?;
    let last = last_path.map(LastMessage::prepare).transpose()?;

    let output = process::run(&bin, &argv.args, &dir, timeout, &io.cancel)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut outcome = match slot.kind {
        Kind::Claude => parse_claude(&stdout),
        Kind::Codex => {
            let last_text = last.as_ref().map(LastMessage::read).unwrap_or_default();
            parse_codex(&stdout, &last_text)
        }
        Kind::Agy => parse_agy(&stdout),
        Kind::Grok => parse_grok(
            &stdout,
            if slot.preset || slot.has_run {
                slot.session.as_deref()
            } else {
                None
            },
        ),
        Kind::Opencode => parse_opencode(&stdout),
    };

    let timed_out = output.stop == Some(process::Stop::Timeout);
    let cancelled = output.stop == Some(process::Stop::Cancelled);
    let exit = output.status.and_then(|status| status.code());
    let process_error = match output.stop {
        Some(process::Stop::Timeout) => Some(ContractError::Timeout.to_string()),
        Some(process::Stop::Cancelled) => Some(ContractError::Cancelled.to_string()),
        None => output
            .status
            .filter(|s| !s.success())
            .map(|s| match s.code() {
                Some(n) => format!("exit {n}"),
                None => s.to_string(),
            }),
    };
    if let Some(mut message) = process_error {
        append_diagnostic(&mut message, &output.stderr, outcome.error.as_deref());
        outcome.is_error = true;
        outcome.error = Some(message);
    } else if let Some(message) = &mut outcome.error {
        append_diagnostic(message, &output.stderr, None);
    }
    Ok(TurnResult {
        outcome,
        exit,
        timed_out,
        cancelled,
    })
}

fn cancelled_before_spawn() -> TurnResult {
    TurnResult {
        outcome: ParseOutcome {
            text: String::new(),
            session: None,
            stats: String::new(),
            is_error: true,
            error: Some(ContractError::Cancelled.to_string()),
        },
        exit: None,
        timed_out: false,
        cancelled: true,
    }
}

fn append_diagnostic(message: &mut String, stderr: &[u8], fallback: Option<&str>) {
    // tail_one_line prepends an ellipsis on truncation; retain at most 800 chars total.
    let stderr = String::from_utf8_lossy(stderr);
    let detail = tail_one_line(&stderr, 799);
    let detail = detail.trim();
    if !detail.is_empty() {
        message.push_str(": ");
        message.push_str(detail);
    } else if let Some(fallback) = fallback {
        let fallback = tail_one_line(fallback, 799);
        if !fallback.trim().is_empty() && fallback != ContractError::EmptyReply.to_string() {
            message.push_str(": ");
            message.push_str(fallback.trim());
        }
    }
}

fn io_error(action: &str, err: io::Error) -> ContractError {
    ContractError::Io(format!("{action}: {err}"))
}

struct LastMessage(PathBuf);

impl LastMessage {
    fn prepare(path: PathBuf) -> Result<Self, ContractError> {
        // Codex creates this file itself. Clear a stale copy only after argv validation.
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(io_error("clear Codex output file", err)),
        }
        Ok(Self(path))
    }

    fn read(&self) -> String {
        // Only accept a regular file; stderr and the JSONL parser remain available otherwise.
        if fs::symlink_metadata(&self.0).is_ok_and(|m| m.is_file()) {
            if let Ok(bytes) = fs::read(&self.0) {
                return String::from_utf8_lossy(&bytes).into_owned();
            }
        }
        String::new()
    }
}

impl Drop for LastMessage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
