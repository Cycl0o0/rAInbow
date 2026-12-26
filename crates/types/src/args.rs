use super::*;

pub fn build_args(
    slot: &AgentSlot,
    prompt: &str,
    auto: Auto,
    dir: &Path,
    codex_last: Option<&Path>,
    timeout_sec: u64,
) -> Result<Argv, ContractError> {
    validate_pass(slot.kind, &slot.extra)?;
    if matches!(slot.kind, Kind::Codex | Kind::Opencode) && prompt.starts_with('-') {
        return Err(ContractError::BadPass("Prompt begins with '-'".into()));
    }
    let mut a: Vec<String> = Vec::new();
    let add = |a: &mut Vec<String>, items: &[&str]| a.extend(items.iter().map(|s| (*s).to_owned()));
    let d = dir
        .to_str()
        .ok_or_else(|| ContractError::Io("Directory is not UTF-8".into()))?;
    match slot.kind {
        Kind::Claude => {
            add(&mut a, &["-p", prompt, "--output-format", "json"]);
            if let Some(s) = &slot.session {
                add(&mut a, &["--resume", s]);
            }
            if let Some(m) = &slot.model {
                add(&mut a, &["--model", m]);
            }
            match auto {
                Auto::Full => add(&mut a, &["--dangerously-skip-permissions"]),
                Auto::Safe => add(&mut a, &["--permission-mode", "acceptEdits"]),
            }
            a.extend(slot.extra.clone());
        }
        Kind::Codex => {
            let last = codex_last
                .filter(|p| !p.as_os_str().is_empty())
                .ok_or(ContractError::MissingSession)?;
            let last = last
                .to_str()
                .ok_or_else(|| ContractError::Io("Output path is not UTF-8".into()))?;
            add(&mut a, &["-C", d]);
            match auto {
                Auto::Full => add(&mut a, &["--dangerously-bypass-approvals-and-sandbox"]),
                Auto::Safe => add(&mut a, &["--sandbox", "workspace-write"]),
            }
            add(
                &mut a,
                &["exec", "--json", "-o", last, "--skip-git-repo-check"],
            );
            if let Some(m) = &slot.model {
                add(&mut a, &["-m", m]);
            }
            a.extend(slot.extra.clone());
            if let Some(s) = &slot.session {
                add(&mut a, &["resume", s]);
            }
            a.push(prompt.into());
        }
        Kind::Agy => {
            add(
                &mut a,
                &[
                    "-p",
                    prompt,
                    "--output-format",
                    "json",
                    "--print-timeout",
                    &format!(
                        "{}s",
                        if timeout_sec < 1 {
                            DEFAULT_TIMEOUT_SEC
                        } else {
                            timeout_sec
                        }
                    ),
                ],
            );
            if let Some(m) = &slot.model {
                add(&mut a, &["--model", m]);
            }
            match auto {
                Auto::Full => add(&mut a, &["--dangerously-skip-permissions"]),
                Auto::Safe => add(&mut a, &["--mode=accept-edits"]),
            }
            if let Some(s) = &slot.session {
                add(&mut a, &["--conversation", s]);
            } else if slot.has_run {
                add(&mut a, &["--continue"]);
            }
            a.extend(slot.extra.clone());
        }
        Kind::Grok => {
            add(&mut a, &["--no-auto-update", "-p", prompt, "--cwd", d]);
            if let Some(s) = &slot.session {
                if slot.has_run {
                    add(&mut a, &["--resume", s]);
                } else if slot.preset {
                    add(&mut a, &["--session-id", s]);
                }
            } else if slot.has_run {
                return Err(ContractError::MissingSession);
            }
            add(&mut a, &["--output-format", "plain"]);
            if let Some(m) = &slot.model {
                add(&mut a, &["-m", m]);
            }
            if auto == Auto::Full {
                add(&mut a, &["--always-approve"]);
            }
            a.extend(slot.extra.clone());
        }
        Kind::Opencode => {
            add(&mut a, &["run", "--format", "json"]);
            if auto == Auto::Full {
                add(&mut a, &["--auto"]);
            }
            if let Some(s) = &slot.session {
                add(&mut a, &["--session", s]);
            } else {
                add(&mut a, &["--archived"]);
            }
            if let Some(m) = &slot.model {
                add(&mut a, &["--model", m]);
            }
            a.extend(slot.extra.clone());
            a.push(prompt.into());
        }
    }
    Ok(Argv {
        bin: slot.kind.bin().into(),
        args: a,
    })
}
