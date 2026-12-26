use crate::io_error;
use rainbow_types::{CancelFlag, ContractError};
use std::ffi::c_int;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(10);
const WAIT_DELAY: Duration = Duration::from_secs(5);

unsafe extern "C" {
    fn kill(pid: c_int, sig: c_int) -> c_int;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    Timeout,
    Cancelled,
}

pub(crate) struct Output {
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) status: Option<ExitStatus>,
    pub(crate) stop: Option<Stop>,
}

pub(crate) fn run(
    bin: &Path,
    args: &[String],
    dir: &Path,
    timeout: Duration,
    cancel: &CancelFlag,
) -> Result<Output, ContractError> {
    let (mut stdout, child_stdout) = Capture::new().map_err(|e| io_error("open stdout", e))?;
    let (mut stderr, child_stderr) = Capture::new().map_err(|e| io_error("open stderr", e))?;
    if cancel.is_cancelled() {
        return Ok(Output {
            stdout: Vec::new(),
            stderr: Vec::new(),
            status: None,
            stop: Some(Stop::Cancelled),
        });
    }
    let start = Instant::now();
    let mut child = Command::new(bin)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(child_stdout)
        .stderr(child_stderr)
        .process_group(0)
        .spawn()
        .map_err(|e| io_error("start agent", e))?;

    let (status, stop) = match monitor(&mut child, &mut stdout, &mut stderr, start, timeout, cancel)
    {
        Ok(Ok(status)) => (Some(status), None),
        Ok(Err(stop)) => (terminate(child, &mut stdout, &mut stderr), Some(stop)),
        Err(err) => {
            terminate(child, &mut stdout, &mut stderr);
            return Err(io_error("monitor agent", err));
        }
    };
    Ok(Output {
        stdout: stdout.data,
        stderr: stderr.data,
        status,
        stop,
    })
}

fn monitor(
    child: &mut Child,
    stdout: &mut Capture,
    stderr: &mut Capture,
    start: Instant,
    timeout: Duration,
    cancel: &CancelFlag,
) -> io::Result<Result<ExitStatus, Stop>> {
    loop {
        if cancel.is_cancelled() {
            return Ok(Err(Stop::Cancelled));
        }
        if start.elapsed() >= timeout {
            return Ok(Err(Stop::Timeout));
        }
        let out_progress = stdout.drain()?;
        let err_progress = stderr.drain()?;
        // Do not reap the group leader while descendants still hold our output fds.
        // Its PID stays reserved, so a later negative-PID kill still targets this group.
        if stdout.eof
            && stderr.eof
            && let Some(status) = child.try_wait()?
        {
            return Ok(Ok(status));
        }
        if !out_progress && !err_progress {
            thread::sleep(POLL.min(timeout.saturating_sub(start.elapsed())));
        }
    }
}

fn terminate(mut child: Child, stdout: &mut Capture, stderr: &mut Capture) -> Option<ExitStatus> {
    const SIGKILL: c_int = 9;
    let group = -(child.id() as c_int);
    // SAFETY: process_group(0) makes this still-unreaped child's PID its group ID.
    // A negative ID less than -1 addresses that group, not this process's group.
    if group >= -1 || unsafe { kill(group, SIGKILL) } != 0 {
        let _ = child.kill();
    }
    let start = Instant::now();
    let mut status = None;
    loop {
        // Collect any queued diagnostics, but never block on inherited descriptors.
        let out_progress = stdout.drain().unwrap_or(false);
        let err_progress = stderr.drain().unwrap_or(false);
        if status.is_none() {
            match child.try_wait() {
                Ok(s) => status = s,
                Err(_) => return None,
            }
        }
        if status.is_some() && stdout.eof && stderr.eof {
            return status;
        }
        let remaining = WAIT_DELAY.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            if status.is_none() {
                // SIGKILL can remain pending in uninterruptible I/O. Reap eventually
                // without extending the synchronous wait beyond WAIT_DELAY.
                let _ = thread::Builder::new().spawn(move || child.wait());
            }
            return status;
        }
        if !out_progress && !err_progress {
            thread::sleep(POLL.min(remaining));
        }
    }
}

struct Capture {
    reader: UnixStream,
    data: Vec<u8>,
    eof: bool,
}

impl Capture {
    fn new() -> io::Result<(Self, Stdio)> {
        // Independent blocking child endpoints and nonblocking parent endpoints let
        // one loop drain both streams without any reader threads stuck on inherited fds.
        let (reader, writer) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        Ok((
            Self {
                reader,
                data: Vec::new(),
                eof: false,
            },
            OwnedFd::from(writer).into(),
        ))
    }

    fn drain(&mut self) -> io::Result<bool> {
        if self.eof {
            return Ok(false);
        }
        let mut buf = [0; 8192];
        let before = self.data.len();
        // Bound each pass so a continuously writing child cannot starve timeout,
        // cancellation or the other stream.
        for _ in 0..8 {
            match self.reader.read(&mut buf) {
                Ok(0) => {
                    self.eof = true;
                    break;
                }
                Ok(n) => self.data.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(self.data.len() != before)
    }
}
