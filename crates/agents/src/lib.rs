//! Runs the agent CLIs as child processes and reads back what they printed.

mod process;

use std::ffi::{CString, c_char, c_int};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rainbow_types::{
    AgentSlot, Auto, CancelFlag, DEFAULT_TIMEOUT_SEC, Error, Fault, Kind, Reply, Result,
    build_args, check_work_dir, model_list_args, new_id, parse_agy, parse_claude, parse_codex,
    parse_grok, parse_model_list, parse_opencode, tail_one_line,
};

const DIAGNOSTIC_CHARS: usize = 800;
const MODEL_LIST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub struct TurnIo {
    pub dir: PathBuf,
    /// Zero means the default timeout.
    pub timeout: Duration,
    pub cancel: CancelFlag,
    /// Where Codex writes its final message, relative to `dir` unless absolute.
    /// A fresh path in the temporary directory is used when this is `None`.
    pub codex_last: Option<PathBuf>,
}

/// One finished turn. When `error` is set, `text` holds whatever was printed before the failure.
#[derive(Debug)]
pub struct TurnResult {
    pub text: String,
    pub session: Option<String>,
    pub stats: String,
    /// The model the CLI reported, when it reports one.
    pub model: Option<String>,
    pub exit: Option<i32>,
    pub error: Option<Error>,
    /// The end of what the CLI wrote to standard error, on one line.
    pub diagnostic: String,
}

unsafe extern "C" {
    fn access(path: *const c_char, mode: c_int) -> c_int;
}

/// Find a CLI on PATH without running it.
pub fn which(kind: Kind) -> Option<PathBuf> {
    const X_OK: c_int = 1;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|entry| {
        let candidate = std::path::absolute(entry.join(kind.bin())).ok()?;
        let c_path = CString::new(candidate.as_os_str().as_bytes()).ok()?;
        // SAFETY: `c_path` is a NUL-terminated path that outlives the call.
        let executable = candidate.is_file() && unsafe { access(c_path.as_ptr(), X_OK) } == 0;
        executable.then_some(candidate)
    })
}

/// Run one turn of an agent and interpret its output. Errors returned directly mean
/// nothing was started; a turn that started and failed comes back in `TurnResult::error`.
pub fn run_turn(slot: &AgentSlot, prompt: &str, auto: Auto, io: &TurnIo) -> Result<TurnResult> {
    let dir = check_work_dir(&io.dir)?;
    let timeout = if io.timeout.is_zero() {
        Duration::from_secs(DEFAULT_TIMEOUT_SEC)
    } else {
        io.timeout
    };
    let last_path = match (slot.kind, &io.codex_last) {
        (Kind::Codex, Some(path)) => Some(dir.join(path)),
        (Kind::Codex, None) => Some(
            std::path::absolute(
                std::env::temp_dir().join(format!("rainbow-last-{}.txt", new_id()?)),
            )
            .map_err(|e| io_error("Could not choose a Codex output file", e))?,
        ),
        _ => None,
    };
    let argv = build_args(
        slot,
        prompt,
        auto,
        &dir,
        last_path.as_deref(),
        timeout.as_secs(),
    )?;
    if io.cancel.is_cancelled() {
        return Ok(TurnResult {
            text: String::new(),
            session: None,
            stats: String::new(),
            model: None,
            exit: None,
            error: Some(Error::Cancelled),
            diagnostic: String::new(),
        });
    }
    let bin = which(slot.kind).ok_or(Error::AgentMissing(argv.bin))?;
    let last = last_path.map(LastMessage::prepare).transpose()?;

    let output = process::run(&bin, &argv.args, &dir, timeout, &io.cancel)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let reply = match slot.kind {
        Kind::Claude => parse_claude(&stdout),
        Kind::Codex => parse_codex(
            &stdout,
            &last.as_ref().map(LastMessage::read).unwrap_or_default(),
        ),
        Kind::Agy => parse_agy(&stdout),
        // Grok prints no session ID; the one passed in is the one it used.
        Kind::Grok => parse_grok(&stdout, slot.session.as_deref()),
        Kind::Opencode => parse_opencode(&stdout),
    };
    let Reply {
        text,
        session,
        stats,
        model,
        fault,
    } = reply;
    let diagnostic = tail_one_line(&String::from_utf8_lossy(&output.stderr), DIAGNOSTIC_CHARS);
    let exit = output.status.and_then(|status| status.code());
    let error = match output.stop {
        Some(process::Stop::Timeout) => Some(Error::Timeout),
        Some(process::Stop::Cancelled) => Some(Error::Cancelled),
        None if output.status.is_some_and(|status| status.success()) => {
            fault.map(|fault| match fault {
                Fault::Malformed(message) if !diagnostic.is_empty() => {
                    Error::Parse(format!("{message}: {diagnostic}"))
                }
                other => other.into_error(),
            })
        }
        None => Some(Error::AgentFailed {
            exit,
            message: match fault {
                _ if !diagnostic.is_empty() => diagnostic.clone(),
                Some(Fault::Reported(message) | Fault::Malformed(message)) => {
                    tail_one_line(&message, DIAGNOSTIC_CHARS)
                }
                Some(Fault::Empty) | None => String::new(),
            },
        }),
    };
    Ok(TurnResult {
        text,
        session,
        stats,
        model,
        exit,
        error,
        diagnostic,
    })
}

/// The models a CLI offers, each with the display name the CLI gives it.
pub type ModelList = Vec<(String, Option<String>)>;

/// Ask a CLI which models it offers. `None` when the CLI has no command for that.
pub fn list_models(kind: Kind, dir: &Path, cancel: &CancelFlag) -> Result<Option<ModelList>> {
    let Some(args) = model_list_args(kind) else {
        return Ok(None);
    };
    let bin = which(kind).ok_or_else(|| Error::AgentMissing(kind.bin().to_owned()))?;
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let output = process::run(&bin, &args, dir, MODEL_LIST_TIMEOUT, cancel)?;
    match output.stop {
        Some(process::Stop::Timeout) => return Err(Error::Timeout),
        Some(process::Stop::Cancelled) => return Err(Error::Cancelled),
        None => {}
    }
    if !output.status.is_some_and(|status| status.success()) {
        return Err(Error::AgentFailed {
            exit: output.status.and_then(|status| status.code()),
            message: tail_one_line(&String::from_utf8_lossy(&output.stderr), DIAGNOSTIC_CHARS),
        });
    }
    Ok(Some(parse_model_list(
        kind,
        &String::from_utf8_lossy(&output.stdout),
    )))
}

fn io_error(what: &str, e: io::Error) -> Error {
    Error::Io(format!("{what}: {}", e.kind()))
}

/// The file Codex writes its final message to. Removed again when the turn is over.
struct LastMessage(PathBuf);

impl LastMessage {
    fn prepare(path: PathBuf) -> Result<Self> {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error("Could not clear the Codex output file", e)),
        }
        Ok(Self(path))
    }

    fn read(&self) -> String {
        if !fs::symlink_metadata(&self.0).is_ok_and(|meta| meta.is_file()) {
            return String::new();
        }
        fs::read(&self.0)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    }
}

impl Drop for LastMessage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
