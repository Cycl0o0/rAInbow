//! Git worktrees for team tasks that ask for a checkout of their own.
use std::ffi::c_int;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::{fs::DirBuilderExt, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rainbow_agents::TurnIo;
use rainbow_types::{
    CANCEL_POLL, Error, KILL_WAIT, Result, STATE_DIR_MODE, check_work_dir, state_dir,
};

unsafe extern "C" {
    fn kill(pid: c_int, signal: c_int) -> c_int;
}

fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Add a detached worktree of the repository in `io.dir` under the state directory,
/// at `worktrees/RUN/TASK`, and return its path.
pub(crate) fn create(io: &TurnIo, run_id: &str, task_id: &str) -> Result<PathBuf> {
    if io.cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if !valid_component(run_id) || !valid_component(task_id) {
        return Err(io_error("Invalid worktree ID"));
    }
    let repo = check_work_dir(&io.dir)?;
    let root = state_dir();
    if !root.is_absolute() {
        return Err(io_error("No state directory for worktree"));
    }
    // None of the directories on the way to the worktree may be a symbolic link.
    ensure_dir(&root, true)?;
    let root = check_work_dir(&root)?;
    let trees = root.join("worktrees");
    ensure_dir(&trees, false)?;
    let parent = trees.join(run_id);
    ensure_dir(&parent, false)?;
    if check_work_dir(&parent)? != parent {
        return Err(io_error("Invalid worktree parent"));
    }
    let dest = parent.join(task_id);
    if !matches!(fs::symlink_metadata(&dest), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        return Err(io_error(
            "Worktree destination already exists or is unavailable",
        ));
    }
    if io.cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut child = Command::new("git")
        .args(["worktree", "add", "--detach"])
        .arg(&dest)
        .current_dir(repo)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|_| io_error("Could not start git worktree add"))?;
    let start = Instant::now();
    let exit = loop {
        if io.cancel.is_cancelled() {
            kill_group(child);
            return Err(Error::Cancelled);
        }
        if start.elapsed() >= io.timeout {
            kill_group(child);
            return Err(Error::Timeout);
        }
        match child.try_wait() {
            Ok(Some(exit)) => break exit,
            Ok(None) => thread::sleep(CANCEL_POLL.min(io.timeout.saturating_sub(start.elapsed()))),
            Err(_) => {
                kill_group(child);
                return Err(io_error("Could not wait for git worktree add"));
            }
        }
    };
    if !exit.success() {
        return Err(io_error(format!(
            "git worktree add failed ({exit}); is the directory a Git repository?"
        )));
    }
    let canonical = check_work_dir(&dest)?;
    if canonical != dest {
        return Err(io_error("Invalid created worktree"));
    }
    Ok(canonical)
}

fn ensure_dir(path: &Path, recursive: bool) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(io_error("Invalid worktree directory")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match DirBuilder::new()
                .recursive(recursive)
                .mode(STATE_DIR_MODE)
                .create(path)
            {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(io_error("Could not create worktree directory")),
            }
            if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
                Ok(())
            } else {
                Err(io_error("Invalid worktree directory"))
            }
        }
        Err(_) => Err(io_error("Could not inspect worktree directory")),
    }
}

fn io_error(message: impl Into<String>) -> Error {
    Error::Io(message.into())
}

fn kill_group(mut child: Child) {
    let group = -(child.id() as c_int);
    // SAFETY: the child leads its own process group and has not been reaped, so the
    // negative PID addresses that group only.
    if group >= -1 || unsafe { kill(group, 9) } != 0 {
        let _ = child.kill();
    }
    let start = Instant::now();
    while start.elapsed() < KILL_WAIT {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => thread::sleep(
                Duration::from_millis(15).min(KILL_WAIT.saturating_sub(start.elapsed())),
            ),
        }
    }
    let _ = thread::Builder::new().spawn(move || child.wait());
}
