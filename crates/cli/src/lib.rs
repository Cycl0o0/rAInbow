mod cli;
mod mcp;
mod service;

use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use rainbow_types::{ClientHit, Kind};

pub fn run() -> ExitCode {
    cli::run(std::env::args_os().skip(1))
}

/// Find the nearest supported client in our process ancestry, not in its environment.
pub fn detect_open_client() -> Option<ClientHit> {
    fn ps(field: &str, pid: u32) -> Option<String> {
        let result = Command::new("/bin/ps")
            .args(["-o", field, "-p", &pid.to_string()])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !result.status.success() {
            return None;
        }
        Some(String::from_utf8(result.stdout).ok()?.trim().to_owned())
    }

    let mut pid = std::process::id();
    for _ in 0..32 {
        let parent = ps("ppid=", pid)?.parse::<u32>().ok()?;
        if parent <= 1 || parent == pid {
            break;
        }
        if let Some(exe) = ps("comm=", parent) {
            let executable = exe.strip_suffix(" (deleted)").unwrap_or(&exe);
            if let Some(base) = Path::new(executable).file_name()
                && let Some(kind) = Kind::all().into_iter().find(|k| base == k.bin())
            {
                return Some(ClientHit {
                    kind,
                    pid: parent,
                    exe,
                });
            }
        }
        pid = parent;
    }
    None
}
