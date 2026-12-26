use super::*;
use std::collections::{HashMap, HashSet};

pub fn parse_team(text: &str) -> Result<TeamFile, ContractError> {
    toml::from_str(text).map_err(|e| ContractError::BadTeam(e.to_string()))
}
pub fn validate_team(file: &TeamFile) -> Result<(), ContractError> {
    if file.schema != TEAM_SCHEMA {
        return Err(ContractError::BadTeam("Unsupported schema".into()));
    }
    if file.goal.trim().is_empty() {
        return Err(ContractError::MissingGoal);
    }
    if file.task.is_empty() {
        return Err(ContractError::BadTeam("No tasks".into()));
    }
    if let Some(n) = file.parallelism {
        clamp_parallelism(n)?;
    }
    if let Some(a) = &file.auto {
        if Auto::parse(a).is_none() {
            return Err(ContractError::BadTeam("Invalid auto mode".into()));
        }
    }
    let mut tasks = HashMap::new();
    let mut agy = 0;
    for t in &file.task {
        if t.id.is_empty()
            || !t
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(ContractError::BadTeam("Invalid task id".into()));
        }
        if tasks.insert(t.id.as_str(), t).is_some() {
            return Err(ContractError::BadTeam(format!(
                "Duplicate task id: {}",
                t.id
            )));
        }
        let k = Kind::parse(&t.kind).ok_or_else(|| ContractError::UnknownKind(t.kind.clone()))?;
        if k == Kind::Agy {
            agy += 1;
            if agy > 1 {
                return Err(ContractError::TooManyAgy);
            }
        }
        if t.prompt.trim().is_empty() {
            return Err(ContractError::MissingPrompt);
        }
        validate_pass(k, &t.pass)?;
    }
    for t in &file.task {
        for dep in &t.depends {
            if !tasks.contains_key(dep.as_str()) {
                return Err(ContractError::BadTeam(format!("Unknown dependency: {dep}")));
            }
        }
    }
    fn visit<'a>(
        id: &'a str,
        tasks: &HashMap<&'a str, &'a TeamTask>,
        done: &mut HashSet<&'a str>,
        stack: &mut Vec<&'a str>,
    ) -> Result<(), ContractError> {
        if let Some(i) = stack.iter().position(|x| *x == id) {
            return Err(ContractError::Cycle(stack[i..].join(",")));
        }
        if done.contains(id) {
            return Ok(());
        }
        stack.push(id);
        for d in &tasks[id].depends {
            visit(d, tasks, done, stack)?;
        }
        stack.pop();
        done.insert(id);
        Ok(())
    }
    let mut done = HashSet::new();
    let mut stack = Vec::new();
    for t in &file.task {
        visit(&t.id, &tasks, &mut done, &mut stack)?;
    }
    Ok(())
}
