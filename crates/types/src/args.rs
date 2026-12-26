use std::path::Path;

use crate::{
    AgentSlot, Argv, Auto, DEFAULT_MODEL, DEFAULT_TIMEOUT_SEC, Error, Kind, Result, validate_model,
    validate_pass,
};

/// Build the command line for one turn. Every flag here is taken from the CLI's own
/// documentation; see docs/CLIS.md for the source of each one.
pub fn build_args(
    slot: &AgentSlot,
    prompt: &str,
    auto: Auto,
    dir: &Path,
    codex_last: Option<&Path>,
    timeout_sec: u64,
) -> Result<Argv> {
    validate_pass(slot.kind, &slot.extra)?;
    let model = slot.model.as_deref().filter(|m| *m != DEFAULT_MODEL);
    if let Some(model) = model {
        validate_model(model)?;
    }
    // Codex and OpenCode take the prompt as a positional argument.
    if matches!(slot.kind, Kind::Codex | Kind::Opencode) && prompt.starts_with('-') {
        return Err(Error::BadPass("a prompt that begins with '-'".into()));
    }
    let dir = dir
        .to_str()
        .ok_or_else(|| Error::Io("Directory is not UTF-8".into()))?;
    let mut args: Vec<String> = Vec::new();
    let mut add = |items: &[&str]| args.extend(items.iter().map(|s| (*s).to_owned()));
    match slot.kind {
        Kind::Claude => {
            add(&["-p", prompt, "--output-format", "json"]);
            if let Some(session) = &slot.session {
                add(&["--resume", session]);
            }
            if let Some(model) = model {
                add(&["--model", model]);
            }
            match auto {
                Auto::Full => add(&["--dangerously-skip-permissions"]),
                Auto::Safe => add(&["--permission-mode", "acceptEdits"]),
            }
        }
        Kind::Codex => {
            let last = codex_last
                .filter(|p| !p.as_os_str().is_empty())
                .ok_or(Error::MissingSession)?
                .to_str()
                .ok_or_else(|| Error::Io("Output path is not UTF-8".into()))?;
            add(&["-C", dir]);
            match auto {
                Auto::Full => add(&["--dangerously-bypass-approvals-and-sandbox"]),
                Auto::Safe => add(&["--sandbox", "workspace-write"]),
            }
            add(&["exec", "--json", "-o", last, "--skip-git-repo-check"]);
            if let Some(model) = model {
                add(&["-m", model]);
            }
        }
        Kind::Agy => {
            let timeout = if timeout_sec == 0 {
                DEFAULT_TIMEOUT_SEC
            } else {
                timeout_sec
            };
            add(&["-p", prompt, "--output-format", "json"]);
            add(&["--print-timeout", &format!("{timeout}s")]);
            if let Some(model) = model {
                add(&["--model", model]);
            }
            match auto {
                Auto::Full => add(&["--dangerously-skip-permissions"]),
                Auto::Safe => add(&["--mode=accept-edits"]),
            }
            if let Some(session) = &slot.session {
                add(&["--conversation", session]);
            } else if slot.has_run {
                add(&["--continue"]);
            }
        }
        Kind::Grok => {
            add(&["--no-auto-update", "-p", prompt, "--cwd", dir]);
            match &slot.session {
                Some(session) if slot.has_run => add(&["--resume", session]),
                Some(session) if slot.preset => add(&["--session-id", session]),
                Some(_) => {}
                None if slot.has_run => return Err(Error::MissingSession),
                None => {}
            }
            add(&["--output-format", "plain"]);
            if let Some(model) = model {
                add(&["-m", model]);
            }
            if auto == Auto::Full {
                add(&["--always-approve"]);
            }
        }
        Kind::Opencode => {
            add(&["run", "--format", "json"]);
            if auto == Auto::Full {
                add(&["--auto"]);
            }
            match &slot.session {
                Some(session) => add(&["--session", session]),
                None => add(&["--archived"]),
            }
            if let Some(model) = model {
                add(&["--model", model]);
            }
        }
    }
    args.extend(slot.extra.iter().cloned());
    match slot.kind {
        Kind::Codex => {
            if let Some(session) = &slot.session {
                args.extend(["resume".to_owned(), session.clone()]);
            }
            args.push(prompt.to_owned());
        }
        Kind::Opencode => args.push(prompt.to_owned()),
        Kind::Claude | Kind::Agy | Kind::Grok => {}
    }
    Ok(Argv {
        bin: slot.kind.bin().to_owned(),
        args,
    })
}

/// The command that prints the models a CLI offers, for the CLIs that have one.
pub fn model_list_args(kind: Kind) -> Option<&'static [&'static str]> {
    match kind {
        Kind::Claude => None,
        Kind::Codex => Some(&["debug", "models", "--bundled"]),
        Kind::Agy | Kind::Grok | Kind::Opencode => Some(&["models"]),
    }
}
