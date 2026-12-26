//! Which supported client, if any, started this process.
use std::path::Path;
use std::process::{Command, Stdio};

use rainbow_types::{ClientHit, Kind};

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

/// Walk up the process tree to the nearest supported CLI. The environment is not
/// consulted: it is inherited too easily to say who the parent is.
pub fn detect() -> Option<ClientHit> {
    let mut pid = std::process::id();
    for _ in 0..32 {
        let parent = ps("ppid=", pid)?.parse::<u32>().ok()?;
        if parent <= 1 || parent == pid {
            break;
        }
        if let Some(exe) = ps("comm=", parent) {
            let executable = exe.strip_suffix(" (deleted)").unwrap_or(&exe);
            if let Some(base) = Path::new(executable).file_name()
                && let Some(kind) = Kind::ALL.iter().copied().find(|k| base == k.bin())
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
