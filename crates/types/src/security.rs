use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

use crate::{
    Error, Kind, MAX_PARALLELISM, MIN_PARALLELISM, Result, RiskyReason, STATE_DIR_NAME, STOP_TOKEN,
    WEB_TOKEN_BYTES,
};

/// `O_NOFOLLOW`, which `std` does not expose. Linux gives it a different value on Arm and PowerPC.
#[cfg(any(target_os = "linux", target_os = "android"))]
const O_NOFOLLOW: i32 = if cfg!(any(
    target_arch = "arm",
    target_arch = "aarch64",
    target_arch = "powerpc",
    target_arch = "powerpc64",
    target_arch = "m68k"
)) {
    0x8000
} else {
    0x2_0000
};
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const O_NOFOLLOW: i32 = 0x100;

/// Make an open fail when the last path component is a symbolic link.
pub fn no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(O_NOFOLLOW)
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn home() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if !home.is_absolute() {
        return None;
    }
    let home = normalize(&home);
    Some(home.canonicalize().unwrap_or(home))
}

pub fn risky_dir(dir: &Path) -> Option<RiskyReason> {
    if dir == Path::new("/") {
        Some(RiskyReason::Root)
    } else if home().as_deref() == Some(dir) {
        Some(RiskyReason::Home)
    } else {
        None
    }
}

/// Resolve a working directory and refuse `/` and the home directory, by name or through a link.
pub fn check_work_dir(dir: &Path) -> Result<PathBuf> {
    let io = |e: std::io::Error| Error::Io(format!("Working directory: {}", e.kind()));
    let normalized = normalize(&std::path::absolute(dir).map_err(io)?);
    if !normalized.is_dir() {
        return Err(Error::Io(format!(
            "Working directory does not exist: {}",
            normalized.display()
        )));
    }
    let canonical = normalized.canonicalize().map_err(io)?;
    for path in [&normalized, &canonical] {
        if let Some(reason) = risky_dir(path) {
            return Err(Error::RiskyDir {
                reason,
                path: path.to_string_lossy().into_owned(),
            });
        }
    }
    Ok(canonical)
}

fn positive_decimal(value: &str) -> bool {
    value.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && value.bytes().filter(|b| *b == b'.').count() <= 1
        && value.parse::<f64>().is_ok_and(|n| n.is_finite() && n > 0.0)
}

fn plain_text(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-') && !value.contains('\0')
}

/// What the value of a flag must satisfy.
type Check = fn(&str) -> bool;

/// Extra arguments a caller may pass through to a CLI. Anything not listed is refused,
/// so a request cannot switch off a sandbox or redirect a CLI's working directory.
/// `Some(check)` means the flag takes one value, which must satisfy `check`.
fn allowed_pass(kind: Kind, flag: &str) -> Option<Option<Check>> {
    match (kind, flag) {
        (Kind::Claude, "--debug" | "--verbose") => Some(None),
        (Kind::Claude, "--max-budget-usd") => Some(Some(positive_decimal)),
        (Kind::Claude, "--append-system-prompt") => Some(Some(plain_text)),
        (Kind::Claude, "--effort") => Some(Some(|v| {
            matches!(v, "low" | "medium" | "high" | "xhigh" | "max" | "ultracode")
        })),
        (Kind::Codex, "--effort") => Some(Some(|v| {
            matches!(
                v,
                "none"
                    | "minimal"
                    | "low"
                    | "medium"
                    | "high"
                    | "xhigh"
                    | "max"
                    | "ultra"
                    | "persistent"
            )
        })),
        (Kind::Agy, "--effort") => Some(Some(|v| {
            matches!(v, "low" | "medium" | "high" | "xhigh" | "max")
        })),
        (Kind::Grok, "--disable-web-search" | "--no-plan" | "--no-subagents" | "--no-memory") => {
            Some(None)
        }
        _ => None,
    }
}

pub fn validate_pass(kind: Kind, tokens: &[String]) -> Result<()> {
    let mut tokens = tokens.iter();
    while let Some(flag) = tokens.next() {
        let refused = || Error::BadPass(flag.chars().take(80).collect());
        if let Some(check) = allowed_pass(kind, flag).ok_or_else(refused)?
            && !tokens.next().is_some_and(|value| check(value))
        {
            return Err(refused());
        }
    }
    Ok(())
}

/// Compare two secrets without stopping at the first difference.
pub fn tokens_equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A reply signs off when the stop token is the last thing in it, punctuation aside.
pub fn signals_done(text: &str) -> bool {
    text.rfind(STOP_TOKEN).is_some_and(|at| {
        !text[at + STOP_TOKEN.len()..]
            .chars()
            .any(char::is_alphanumeric)
    })
}

pub fn clamp_parallelism(n: u8) -> Result<u8> {
    if (MIN_PARALLELISM..=MAX_PARALLELISM).contains(&n) {
        Ok(n)
    } else {
        Err(Error::BadParallelism(n))
    }
}

/// `$XDG_STATE_HOME/rainbow`, or `~/.local/state/rainbow`. Empty when neither is usable.
pub fn state_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from)
        && xdg.is_absolute()
    {
        let normalized = normalize(&xdg);
        let canonical = normalized
            .canonicalize()
            .unwrap_or_else(|_| normalized.clone());
        if risky_dir(&normalized).is_none() && risky_dir(&canonical).is_none() {
            return normalized.join(STATE_DIR_NAME);
        }
    }
    match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) if home.is_absolute() => {
            normalize(&home).join(".local/state").join(STATE_DIR_NAME)
        }
        _ => PathBuf::new(),
    }
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|e| Error::Io(format!("Could not read random bytes: {}", e.kind())))?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 15) as usize] as char);
    }
    out
}

/// A random version 4 UUID.
pub fn new_id() -> Result<String> {
    let mut bytes = random::<16>()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex(&bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

pub fn new_token() -> Result<String> {
    Ok(hex(&random::<WEB_TOKEN_BYTES>()?))
}
