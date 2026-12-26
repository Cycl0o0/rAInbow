use super::*;
use std::io::Read;
use std::path::Component;

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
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
    let p = PathBuf::from(std::env::var_os("HOME")?);
    if !p.is_absolute() {
        return None;
    }
    let p = normalize(&p);
    Some(p.canonicalize().unwrap_or(p))
}
pub fn risky_dir(dir: &Path) -> Option<RiskyReason> {
    if dir == Path::new("/") {
        return Some(RiskyReason::Root);
    }
    if home().as_deref() == Some(dir) {
        return Some(RiskyReason::Home);
    }
    None
}
pub fn check_work_dir(dir: &Path) -> Result<PathBuf, ContractError> {
    let absolute = std::path::absolute(dir).map_err(|e| ContractError::Io(e.kind().to_string()))?;
    let normalized = normalize(&absolute);
    if !normalized.is_dir() {
        return Err(ContractError::Io(
            "Directory does not exist or is not a directory".into(),
        ));
    }
    let canonical = normalized
        .canonicalize()
        .map_err(|e| ContractError::Io(e.kind().to_string()))?;
    for p in [&normalized, &canonical] {
        if let Some(reason) = risky_dir(p) {
            return Err(ContractError::RiskyDir {
                reason,
                path: p.to_string_lossy().into_owned(),
            });
        }
    }
    Ok(canonical)
}
pub fn validate_pass(kind: Kind, tokens: &[String]) -> Result<(), ContractError> {
    let mut i = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        let simple = matches!(
            (kind, token.as_str()),
            (Kind::Claude, "--debug" | "--verbose")
                | (
                    Kind::Grok,
                    "--disable-web-search" | "--no-plan" | "--no-subagents" | "--no-memory"
                )
        );
        if simple {
            i += 1;
            continue;
        }
        let value = tokens.get(i + 1);
        let valid = match (kind, token.as_str(), value) {
            (Kind::Claude, "--max-budget-usd", Some(s)) => {
                let mut dot = 0;
                let mut digit = false;
                let chars_ok = s.chars().all(|c| {
                    if c.is_ascii_digit() {
                        digit = true;
                        true
                    } else if c == '.' {
                        dot += 1;
                        dot <= 1
                    } else {
                        false
                    }
                });
                chars_ok && digit && s.parse::<f64>().is_ok_and(|n| n.is_finite() && n > 0.0)
            }
            (Kind::Claude, "--append-system-prompt", Some(s)) => {
                !s.is_empty() && !s.starts_with('-') && !s.contains('\0')
            }
            (Kind::Agy, "--effort", Some(s)) => {
                matches!(s.as_str(), "low" | "medium" | "high" | "xhigh" | "max")
            }
            _ => false,
        };
        if !valid || token.contains('\0') {
            return Err(ContractError::BadPass(token.clone()));
        }
        i += 2;
    }
    Ok(())
}
pub fn check_bind(host: &str) -> Result<(), ContractError> {
    if host == BIND_HOST {
        Ok(())
    } else {
        Err(ContractError::BadBind(host.into()))
    }
}
pub fn tokens_equal(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
pub fn signals_done(text: &str) -> bool {
    text.rfind(STOP_TOKEN).is_some_and(|i| {
        !text[i + STOP_TOKEN.len()..]
            .chars()
            .any(char::is_alphanumeric)
    })
}
pub fn clamp_parallelism(n: u8) -> Result<u8, ContractError> {
    if (MIN_PARALLELISM..=MAX_PARALLELISM).contains(&n) {
        Ok(n)
    } else {
        Err(ContractError::BadParallelism(n))
    }
}
pub fn state_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME") {
        let p = PathBuf::from(xdg);
        if p.is_absolute() {
            let normalized = normalize(&p);
            let canonical = normalized
                .canonicalize()
                .unwrap_or_else(|_| normalized.clone());
            if risky_dir(&normalized).is_none() && risky_dir(&canonical).is_none() {
                return normalized.join(STATE_DIR_NAME);
            }
        }
    }
    let Some(h) = std::env::var_os("HOME") else {
        return PathBuf::new();
    };
    let h = PathBuf::from(h);
    if h.is_absolute() {
        normalize(&h).join(".local/state").join(STATE_DIR_NAME)
    } else {
        PathBuf::new()
    }
}
fn random<const N: usize>() -> Result<[u8; N], ContractError> {
    let mut b = [0; N];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|e| ContractError::Io(e.kind().to_string()))?;
    Ok(b)
}
fn hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 15) as usize] as char);
    }
    s
}
pub fn new_id() -> Result<String, ContractError> {
    let mut b = random::<16>()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let s = hex(&b);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &s[..8],
        &s[8..12],
        &s[12..16],
        &s[16..20],
        &s[20..]
    ))
}
pub fn new_token() -> Result<String, ContractError> {
    Ok(hex(&random::<WEB_TOKEN_BYTES>()?))
}
pub fn error_json(err: &ContractError) -> String {
    serde_json::to_string(&Envelope::<()>::failure(err)).expect("serializing strings cannot fail")
}
